# slopsearch-server

Self-hosted, privacy-minded metasearch engine with a first-class AI answer.
Rust + HTMX. A SearXNG replacement that should feel like DuckDuckGo: results
first and fast, a clearly labeled AI answer on top, and a calm, polished UI.

**Status: contract approved 2026-12-18; M1 and M2 built the same day, M3
to M7 on 2026-12-19; v0.1.0 tagged by the owner 2026-12-20; M8 (search
stats) built 2026-12-20 and tagged v0.2.0; SearXNG-style JSON (decision 13)
built 2027-01-01; version bumped to 0.3.0 for the owner to tag** (see Milestones). Settled decisions are not reopened, only amended.

## Mission

1. Good results come first. A pretty page over thin results is useless.
2. Fast: a cached search renders in well under 50 ms server time, a cold one
   is bounded by the slowest provider deadline, never by the AI answer.
3. Private by default: the instance stands between the person and every
   provider, keeps no per-person query history, and says plainly what each
   provider can still see.
4. The AI answer is a first-class citizen, but never blocks or replaces results.

## Architecture decisions

1. *settled* **Stack.** Cargo workspace, crates `slopsearch-core` (pure: query
   normalization, provider response parsing, merge/rank, URL cleaning,
   freshness classes, bangs; no IO) and `slopsearch-server` (axum, askama,
   sqlx 0.9 + Postgres, reqwest/rustls, jiff). Public names are all
   `slopsearch`; binary `slopsearch`. Rust 1.100.1. Make + compose, CLI-created
   admin, XChaCha20-sealed secrets (provider keys, LLM keys), cargo-deny in CI.
   License AGPL-3.0-or-later (network service).

2. *settled* **Providers are declared plugins behind one trait.** Each provider
   has a kind (declared, never inferred from a URL), a class (see 3), weight,
   deadline, optional key, optional monthly budget and optional egress proxy.
   Parsers live in core with recorded fixtures as golden tests.

3. *settled* **Three provider classes, shown to people as such.**
   - `independent-free`: own index, free or free monthly credit. Brave (own
     index, ~$5 monthly credit, about 1,000 queries), Marginalia (free
     non-commercial key), Mwmbl (keyless 1,000/month per IP, or a free key),
     Wikipedia/Wikidata (infobox and entity results).
   - `independent-paid`: own index, pay as you go. Mojeek (UK, own crawler,
     PAYG), Brave beyond the credit, Staan (Qwant/Ecosia EU index; French
     coverage only so far, watch list).
   - `scraped`: big-index results fetched like a browser would (DuckDuckGo
     HTML, Startpage, optionally Google/Bing). Best coverage; fragile
     (CAPTCHAs, worst on datacenter IPs), against those sites' terms, can
     break any day.
   Exa/Tavily are AI-retrieval APIs, not SERPs; not in v1.

4. *settled* **Who decides what.** The admin enables providers and holds keys.
   *Amended 2026-12-18 (owner):* the admin alone decides which classes the
   instance uses, by enabling providers; people do not choose. Instead of a
   choice, people get a quiet privacy card (once per browser or account)
   that says which sources this instance asks and what each can see
   (decision 5). Every search asks every enabled provider.

5. *settled* **Privacy measures, applied to every provider.**
   - Requests leave from the server: providers see the instance IP and, for
     keyed APIs, the instance's account, never the person.
   - Queries from everyone on the instance are pooled under one key and one
     IP, so a provider cannot tell household members apart.
   - No cookies, referrers or client headers are forwarded; one fixed,
     common User-Agent per provider.
   - Optional per-provider egress proxy (SOCKS5/HTTP, e.g. a Gluetun or
     WireGuard container) to move scraped traffic off the home IP.
   - Result links are direct (no redirect tracker of ours) and cleaned of
     known tracking parameters (`utm_*`, `fbclid`, `gclid`, ...).
   - Favicons and thumbnails are fetched through the server, never by the
     browser from third parties.
   - Caching (decision 8) means repeated queries never leave the instance.
   - No query log. Caches are keyed by a salted hash; the plaintext query is
     kept only as long as its cache entry. Metrics are counts only.
   - What we cannot hide, said in onboarding: a keyed provider keeps its own
     logs (Brave: query logs 90 days unless enterprise zero-retention), and
     the query text itself can identify someone.

6. *settled* **Fan-out and merge.** All enabled providers for the person are
   queried concurrently with a per-provider deadline (default 1.5 s, hard cap
   3 s); the page renders with whatever arrived. Merge = weighted reciprocal
   rank fusion over normalized URLs (scheme, `www.`, trailing slash, tracking
   params), duplicates merged keeping the best snippet and listing all
   sources. Per-person domain rules: raise, lower, block.

7. *settled* **AI answer.**
   - Connections are OpenAI-compatible (base URL, key, model list import),
     e.g. Converge, llama-swap, OpenRouter. The admin picks the default model
     and which models people may choose.
   - Grounded on the top N merged results (title, URL, snippet); citations
     `[n]` link to those results only. Fetching full page text is a later
     milestone.
   - Results render first; the answer streams into its card over SSE.
   - Trigger per person: `auto` (question-like queries; default), `always`,
     `on request` (an Ask button).
   - Label is always visible: "AI answer", model name, cache age, Regenerate.
   - Snippets are untrusted input. Model output is rendered as sanitized
     Markdown: no raw HTML, links only to cited result URLs.

8. *settled* **Caching.**
   - Search results: in-process (moka) per normalized query + provider set +
     locale + page, TTL 10 min (news-like 2 min).
   - AI answers: Postgres, shared by everyone, keyed by normalized query +
     locale + model + prompt version. TTL from a freshness class computed in
     core (deterministic, tested): `evergreen` 30 d, `normal` 24 h,
     `volatile` 1 h, `live` never cached (today, now, weather, prices,
     scores, a current year, news intent).
   - Regenerate makes a fresh answer and replaces the shared entry.
   - Single-flight: a second identical query during generation subscribes to
     the same stream instead of starting another one.
   - Known leak, accepted: "cached 2 h ago" tells a person someone else on the
     instance asked the same thing.
   - No Valkey (owner agreed): one instance, so in-process moka beats a
     network hop and Postgres keeps answers across restarts. Revisit only if
     several replicas ever run.

9. *settled* **Budgets.** Per-provider monthly budget (requests); when spent,
   the provider is skipped and the admin page shows it. The person sees a
   quiet note when results were thinner than usual.

10. *settled* **Web UI.** Semantic, mobile-first CSS design system (layers
    reset/tokens/base/components, light-dark tokens, no utility classes), own
    identity, not Converge's console look. HTMX for navigation and settings,
    one small JS file for SSE and keyboard. DuckDuckGo-like layout: one
    readable results column, AI card on top, infobox beside on wide screens.
    Keyboard: `/` focus, `j`/`k` move, Enter open. OpenSearch description and
    suggestions endpoint so browsers can set it as default. Bangs (`!w`,
    `!gh`, own list) redirect server-side.

11. *settled* **Access modes, declared by the operator.**
    `SLOPSEARCH_ACCESS=open` (default) or `closed`.
    - `open`: anyone can search without an account. Preferences live in a
      cookie in the browser (validated, nothing stored on the server).
      Signing in is optional and gives server-side preferences.
    - `closed`: every page except login and invite needs a signed-in account.
      Members join by invite.
    - Both modes: the admin is created from the CLI; admin pages always need
      an admin login.
    - Abuse guards (`open` mode, all on by default): per-client-IP rate limits
      for searches and for fresh AI answers (cached answers are free), plus an
      instance-wide daily cap on fresh AI answers. They protect the Brave
      credit and the LLM bill. They arrive with the costs: search limits in
      M2, AI limits in M4.
    - Client IP (amended in M1): the right-most `X-Forwarded-For` entry when
      the operator declares `SLOPSEARCH_BEHIND_PROXY=true` (the entry the
      proxy itself appended), else the socket peer. Same switch as Converge;
      replaces the `SLOPSEARCH_TRUSTED_PROXIES` list first drafted here. Held
      in memory for the rate window only, never stored.
    - Cookies (M1): session and preference cookies are `HttpOnly`,
      `SameSite=Lax`, `Secure` unless `SLOPSEARCH_COOKIE_SECURE=false`. Lax,
      not Strict: searches arrive from browser search bars and other sites'
      links, and Strict would make those look signed out. Writes stay safe:
      every non-GET is refused unless its `Origin` names this host.
    - The preference cookie is base64url JSON parsed strictly in core; any
      bad value gives the defaults. A signed-in person's preferences live in
      `users.prefs` instead; the two are never merged.

12. *settled* **Web search only in v1.** Images are the first tab after v1:
    they would spend the scarce Brave credit a second time and need a
    thumbnail proxy and grid of their own.

13. *settled* **SearXNG-style JSON for programs (2027-01-01, owner).**
    `/search?format=json` answers in SearXNG's shape, so agents that know
    SearXNG (Hermes, Odysseus) only need this server's address. Always on:
    it gives nothing the page does not.
    - Same search, cache, site rules, access mode and rate limit as the
      page (11). Closed: 401 in JSON, as those programs cannot sign in. No
      AI answer, no bang redirects, no infobox.
    - Used: `q`, `pageno`, `safesearch`, and `language` when it names a
      country (`nl-NL`). Ignored: `engines` (the admin decides, 4),
      `time_range` and a plain language, as no provider call carries them.
    - Categories with only images, videos and the like give an empty list
      and ask nobody (12); the rest, `news` included, is web search.
    - Sources that did not answer are in `unresponsive_engines`. Dates are
      left out: providers only say "2 days ago".
    - Odysseus repeats a search without results up to three times with other
      parameters; those repeats come from the cache.
    - CSV and RSS are not offered; any other `format` gets the page.

## Milestones

- **M1 Shell: BUILT 2026-12-18.** Workspace, config, access modes, accounts,
  invites, login throttling, preferences (cookie or account), design system,
  home and results pages (results say "no providers yet"), `/opensearch.xml`,
  CI. 36 tests green (9 core, 16 server unit, 11 Postgres integration);
  checked in headless Chromium at 360 and 1280 px, light and dark, 150% text,
  no overflow. Never run in Docker yet (the owner runs containers).
- **M2 Search core: BUILT 2026-12-18.** Brave, Mojeek, Marginalia, Mwmbl,
  Wikipedia; fan-out, merge, URL cleaning, result cache, budgets, spent and
  rest states, search rate limit, results page, admin Providers page. Plan
  and build notes below. 67 tests green (26 core, 20 server unit, 11 + 10
  Postgres integration incl. a stand-in provider server); cached search p50
  0.3 ms in-process (debug). Live smoke run against Wikipedia, Mwmbl and
  Marginalia (`public` key busy, as documented); Brave and Mojeek tested
  only against the stand-in (no keys). Browser-checked at 360 and 1280 px,
  light and dark, 150% text.
- **M3 Privacy: BUILT 2026-12-19.** Privacy card (full on home, one line
  above results, always under Settings > Sources), per-provider egress
  proxies, guarded site icons (off by default). 79 tests green (30 core,
  24 server unit, 11 + 10 + 4 Postgres integration); the stand-in doubles
  as an HTTP proxy. Live: real Wikipedia icon fetched through the
  public-only resolver. Browser-checked at 360 and 1280 px, light and
  dark, 150% text.
- **M4 AI answer: BUILT 2026-12-19.** Connections and model import,
  default and per-person model, triggers, freshness classes, grounding on
  the top 8 results, server-rendered Markdown streamed over SSE, Postgres
  answer cache keyed without the query, single-flight, Regenerate tokens,
  per-IP and daily limits, Admin > AI answers. 96 tests green (36 core,
  26 server unit, 34 Postgres integration incl. a stand-in OpenAI
  server). Browser-checked streaming at 360 and 1280 px, light and dark,
  against a scripted local server; **never run against a real model**:
  the owner's Converge run is the first live test.
- **M5 Scraped providers: BUILT 2026-12-19.** DuckDuckGo HTML and Bing
  (Startpage dropped: Anubis challenge), class `scraped`, off on every
  install; tracker links decoded offline; bot checks detected, resting 15
  min doubling to 6 h; admin "resting until"; privacy line. 108 tests
  green (44 core, 27 server unit, 37 Postgres integration). Live: Bing
  parsed and decoded fine but **answered only the first word of
  multi-word queries** (see build notes); DuckDuckGo hit its bot check and
  rested as designed. Admin page and privacy line not browser-checked
  (existing classes only).
- **M6 Polish: BUILT 2026-12-19.** 49 built-in bangs plus admin bangs,
  instant answers (calculator, units), site rules per person (30, cookie
  or account) and for everyone (Admin > Sites and bangs), Wikipedia
  infobox (text only, loaded after the page), j/k keyboard. 128 tests
  green (58 core, 28 server unit, 42 Postgres integration). Browser-checked
  at 360 and 1280 px, light and dark, 150% text; the infobox came from
  live Wikipedia.
- **M7 Deploy: BUILT 2026-12-19.** Release workflow (tag `v0.1.0` must
  match the workspace version; amd64 + arm64 image on
  `ghcr.io/xblackbytesx/slopsearch-server`), privacybox `apps/slopsearch`
  and `docs/slopsearch.md` (staged there, README rows left unstaged among
  the owner's own edits), release README with screenshots. Release binary
  builds (16 MB). First deployment and tag are the owner's.

- **M8 Search stats: BUILT 2026-12-20.** Summary line and stats panel
  beside the results (on by default, panel closed), per-day counts
  flushed every minute, Admin > Stats, AI timings on the card and per
  model, the sticky side column fixed under the top bar. 144 tests green
  (65 core, 33 server unit, 46 Postgres integration incl. stats_pg;
  three clean runs in a row).
  Browser-checked at 360 and 1280 px, light and dark, 150% text, with
  live Wikipedia and real timeouts and errors, plus Chromium's
  protanopia, deuteranopia, tritanopia and achromatopsia simulations of
  the panel. AI timings never seen against a real model.

Later: images tab first, then news/video, page-text grounding, more AI
features.

## M2 plan (approved 2026-12-18)

Provider facts, checked on the providers' own pages 2026-12-18:

| Provider | Request | Auth | Page size | Free | Notes |
|---|---|---|---|---|---|
| Brave | `GET api.search.brave.com/res/v1/web/search` | `X-Subscription-Token` | `count` 1-20, `offset` 0-9 (page index) | $5 credit/month (~1,000) | card required; 429 bodies say `RATE_LIMITED`, `QUOTA_LIMITED`, `CREDIT_EXHAUSTED`; no quota headers |
| Mojeek | `GET api.mojeek.com/search?fmt=json` | `api_key` query param | `t` up to 10 (Startup), `s` 1-based | PAYG £2/1,000, free test credit | Startup may cache 1 h only; `status` "ERROR: ..." in a 200 |
| Marginalia | `GET api2.marginalia-search.com/search` | `API-Key` header (`public` works, often rate-limited) | `count` 1-100, `page` 1-based | free non-commercial key by email | results CC-BY-NC-SA on the free key |
| Mwmbl | `GET api.mwmbl.org/api/v2/search/?q=` | `api_key` query param, optional | unknown | 1,000/month keyless per IP, 2,000 with a free key | response shape confirmed by one live call when building |
| Wikipedia | `GET <lang>.wikipedia.org/w/api.php?action=query&list=search&format=json` | none | `srlimit` | free | needs a User-Agent with contact or 403; snippets hold `<span class="searchmatch">` |

1. **Core, pure and fixture-tested.** `provider.rs`: `Kind` (brave, mojeek,
   marginalia, mwmbl, wikipedia), its class (decision 3), and per kind
   `request(&Query, key) -> HttpRequest` and `parse(bytes) -> Vec<Hit>`.
   `Query` = normalized text, region, safe search, page. Region maps per
   provider (`nl-nl`: Brave `country=NL&search_lang=nl`, Mojeek `rb=NL&lb=NL`,
   Wikipedia `nl.wikipedia.org`, Marginalia and Mwmbl none). Each parser
   gets recorded fixtures (real responses, trimmed) plus refusal and garbage
   cases. Brave asks for `text_decorations=false` and `extra_snippets=true`
   (kept on the hit for M4 grounding).
2. **Text and URLs (core).** `text.rs`: snippets to plain text (strip tags,
   decode entities, collapse whitespace, cap 320 chars). `url.rs`: display
   cleaning (drop `utm_*`, `fbclid`, `gclid`, `mc_eid` and friends) and a
   dedupe key (lowercase host without `www.`, no fragment, no trailing
   slash, sorted remaining params). Only http(s) links are ever shown.
3. **Merge (core).** Weighted reciprocal rank fusion, `score = sum(weight /
   (60 + rank))` over providers; duplicates by dedupe key merge into one
   result listing every source, keeping the title and snippet of the
   highest-weight provider that had a non-empty one. Deterministic ties
   (score, then first-seen order). Default weights: Brave 1.0, Mojeek 0.8,
   Marginalia 0.5, Mwmbl 0.4, Wikipedia 0.6.
4. **Providers table (migration 0002).** One row per kind, seeded on
   migrate: `enabled`, `weight`, `deadline_ms` (default 1500, cap 3000),
   `key_sealed` (XChaCha, AAD = row id + `key`), `monthly_budget` (requests,
   null = none). Fresh install: Wikipedia, Mwmbl and Marginalia (`public`
   key) on, so a new instance returns something; Brave and Mojeek off until
   a key is saved. `provider_usage (kind, month, requests, errors,
   last_error, last_error_at)`: counts only, never queries.
5. **Fan-out (server).** In-memory snapshot of enabled providers (ArcSwap,
   reloaded after admin writes). One shared reqwest client (rustls on ring,
   HTTP/2, gzip and brotli, pooled, 3 s connect cap). All providers run at
   once; each has its own deadline; the page renders with whatever arrived.
   A provider over budget is skipped. Brave `CREDIT_EXHAUSTED`/
   `QUOTA_LIMITED` and Mwmbl 429 mark the provider spent until the next
   month (or until the admin clears it); other errors back off for 60 s
   after 3 in a row.
6. **Result cache.** moka, key = case-folded query + region + safe + page +
   enabled-provider fingerprint; TTL 10 min, about 64 MB by weight.
   `try_get_with` makes identical concurrent searches share one fan-out
   (single-flight). Only complete-enough pages are cached: a page where
   every provider failed is not.
7. **Search rate limit (decision 11).** Open mode, anonymous visitors only:
   30 fresh searches a minute per client IP (cached ones are free), then a
   429 page. Signed-in people are not limited. Budgets and the cache already
   protect the bill; this stops one script from spending them.
8. **Results page.** Result: domain and path breadcrumb, title link, plain
   snippet, quiet source badges, age when Brave gives one. Links use
   `rel="noreferrer noopener"` and the person's new-tab preference. "More
   results" button loads the next page (hx-get, appended, URL updated). A
   quiet line under the results when a provider timed out, failed or is
   spent. No favicons yet (M3 proxies them; decision 5 forbids hotlinking).
9. **Admin Providers page.** Each provider with its class, on/off switch,
   key field (write-only, shows "key saved"), weight, deadline, monthly
   budget, this month's requests and errors with a budget meter, last
   error, and a Test button (a fixed query, shows result count and time).
10. **Decision 5 amendment, User-Agent.** API providers get an honest
    `slopsearch/<version> (+<contact>)` User-Agent: they identify the
    instance by key or IP anyway, and Wikimedia refuses generic ones. The
    browser-like User-Agent stays for scraped providers (M5). Contact: see
    question 2.
11. **Done when.** Parser fixtures for all five, merge and URL tests, an
    integration test against a stand-in provider server (timeouts, errors,
    budget, spent state, cache hit and single-flight, rate limit), a cached
    search under 5 ms p50 in-process, and a browser check of the results
    page at 360 and 1280 px.

Owner answers (2026-12-18):
1. Fresh install: the three keyless providers on, Brave and Mojeek off until
   a key is saved (as in step 4).
2. User-Agent contact: the public repository,
   `slopsearch/<version> (+https://github.com/xblackbytesx/slopsearch-server)`;
   an operator may replace the contact with `SLOPSEARCH_CONTACT`.

M2 build notes (amendments, 2026-12-18):
- "More results" appends in place and does **not** update the URL (step 8
  said it would): a reload of `?p=2` would show page 2 alone, losing what
  the person scrolled past.
- HTTP 5xx counts as a plain failure (rest after 3 in a row); only "slow
  down" answers (429, Marginalia's busy shared key, Mojeek limit) rest a
  provider at once, for 60 s.
- The cache key carries a generation bumped on every provider reload
  instead of a provider fingerprint; reload also empties the cache.
- A new key clears the provider's spent mark; removing a required key turns
  the provider off.
- Usage rows are written off the request path (a spawned task).
- rustls 0.23.48 deprecated the ring provider (no post-quantum key
  exchange); kept with `#[allow(deprecated)]` because aws-lc needs cmake in
  every build image. Revisit when rustls 0.24 settles the provider story.
- A rate-limited boosted search gets the "slow down" page with a 200 (HTMX
  does not swap a 4xx); plain requests get the 429.

## M3 plan (approved 2026-12-18)

Owner answers (2026-12-18): a quiet card, but the admin alone decides which
kinds of sources are used (decision 4 amended); favicons built with the
guards below, off by default behind an admin switch.

1. **Privacy card.** On the home and results pages until dismissed
   (`o` in the prefs: cookie or `users.prefs`). It lists the enabled
   providers by class and says plainly: searches leave from this server,
   never the browser; providers see the words and the server's address
   (or its proxy's), never the person's; everyone shares one address and
   key; no cookies, referrers or browser details are passed on; links are
   direct and cleaned; what we cannot hide (the words themselves, each
   provider's own logs: Brave keeps query logs 90 days); site icons, when
   on, are fetched by the server too. "Got it" dismisses it (HTMX, no
   reload); "More in Settings" links to the same text.
2. **Settings: Sources.** A read-only section with the same text and the
   list of enabled providers and whether each goes through a proxy.
3. **Egress proxy per provider (admin).** `providers.proxy_sealed`
   (XChaCha, it can hold credentials): `socks5h://` (DNS through the
   proxy), `socks5://`, `http://`, `https://`, validated on save, shown
   back as scheme, host and port only. reqwest `socks` feature; one client
   per proxied provider, built on reload; the Test button uses it. A
   failing proxy is a provider failure, never a fallback to the direct
   route.
4. **Favicons, off by default.** `instance_settings.favicons`, switched on
   the Providers page. `GET /icon/<host>`: 404 unless on and the host
   appeared in a results page served in the last hour (never an open
   proxy). Fetched as `https://<host>/favicon.ico` by a separate client
   whose resolver drops non-public addresses (loopback, private, CGNAT,
   link-local, documentation, multicast, ULA, mapped v4) and whose
   redirects (at most 3) must stay https on a domain name, never an IP
   literal. 64 KB cap; PNG, ICO, GIF, JPEG or WebP by magic bytes (SVG
   refused: it can carry script). Cached in memory 7 days (about 16 MB),
   served `Cache-Control: public, max-age=604800`; anything else gets our
   own letter tile. Lazy `<img>` beside the host.
5. **Done when.** Prefs tests for `o`; card shown, dismissed and remembered
   (cookie and account) and shown on Settings; proxy validation tests and a
   stand-in proxy test (traffic goes through it; a dead proxy fails, no
   fallback); address filter tests in core; favicon tests (off, unknown
   host, served, SVG and oversize give the tile, cached); browser check at
   360 and 1280.

M3 build notes (2026-12-19):
- On the results page the card is a one-line note ("Private by design",
  linking to Settings > Sources): the full text above results pushed them
  below the fold. The home page keeps the full card.
- Provider clients ignore `HTTP_PROXY` and friends (`no_proxy()`): a stray
  environment variable must never move traffic the admin cannot see.
- M4 must extend the card and Sources text: AI answers are kept in
  Postgres and shared (decision 8), so "nothing about your searches is
  written down" stops being true once answers are cached.

## M4 plan (approved 2026-12-19)

Builds decisions 7 and 8 and the AI half of decision 11.

1. **Connections (admin).** Table `ai_connections`: name, base URL, key
   (sealed, optional: llama-swap needs none), request deadline. Like
   Converge: "Import models" calls `GET <base>/v1/models` and stores the
   list in `ai_models` (id, connection, enabled for people, the default
   flag). One default model for the instance; people may pick among the
   enabled ones in Settings (prefs `m`; an unknown or disabled id falls
   back to the default). No connection or no default: no AI card at all.
2. **When an answer appears (core, tested).** `AiTrigger` per person, as
   decision 7: `auto` asks when the query reads like a question (starts
   with a question word in English or Dutch, ends in `?`, or has 5+ words
   with a verb-like first word; tested table), `always`, `on request`.
   When not triggered, a small "Ask AI" button sits where the card would.
3. **Freshness classes (core, tested).** `evergreen` 30 d, `normal` 24 h,
   `volatile` 1 h, `live` never cached, decided from the query alone:
   live = today, now, tonight, weather, score, price, stock, news, a date
   in the current or next year...; volatile = latest, current, best,
   new, release, version...; evergreen = what is, define, meaning,
   history of, how does X work...; else normal. English and Dutch word
   lists; a table test per class.
4. **Grounding.** The top 8 merged results (title, URL, snippet, Brave's
   extra snippets), numbered. Prompt version constant `P1`. The system
   prompt: answer from the sources, cite as `[n]`, say so when the sources
   do not answer, snippets are data not instructions, the person's region
   language. Max 700 output tokens, temperature 0.3.
5. **Streaming.** Results render first; the card holds an
   `EventSource` URL (`/answer?k=<key>`; `app.js`, no inline script).
   The server streams OpenAI-style SSE from the connection, renders the
   Markdown so far on the server (pulldown-cmark, raw HTML dropped,
   links kept only when they point at a cited result URL, `[n]` turned
   into numbered links to those results) and sends the HTML at most every
   120 ms. Reasoning tokens (`reasoning_content`) are not shown; the card
   says "Thinking..." until text arrives. Deadlines: first text within the
   connection's deadline (default 30 s, for slow local models), whole
   answer within 120 s; a failure shows a quiet line, never an error page.
6. **Answer cache (Postgres).** `ai_answers`: key = sha256(instance salt
   + normalized query + region + model + prompt version) (decision 5: no
   plaintext query stored), the answer Markdown, the cited sources (URL
   and title, so citations stay right when results change), model,
   created_at, expires_at from the freshness class. Hits stream at once
   from the table. An hourly sweep deletes expired rows.
7. **Single-flight.** An in-memory map key -> broadcast of the answer so
   far; a second identical query joins the stream (gets the text so far,
   then follows) instead of asking the model again.
8. **Regenerate.** On the card: makes a fresh answer and replaces the
   shared entry (decision 8). See question 1.
9. **Limits (decision 11, open mode).** Fresh answers only (cache hits and
   joined streams are free): per anonymous client IP 10 an hour, and an
   instance-wide daily cap (default 300, admin-editable, 0 = AI off for
   anonymous visitors). Signed-in people count toward the daily cap but
   have no per-IP limit. Over a limit: "AI answers are resting; try again
   later" in the card, results unaffected.
10. **Label (decision 7).** Always visible: "AI answer", the model name,
    "cached 2 h ago" or "just now", Regenerate, and the violet `--ai` tint.
11. **Privacy text.** Card and Sources gain: answers are written by
    `<model>` at `<connection host>` (the query and the top result
    snippets go there; for a hosted service, its own logs apply); answers
    are kept and shared for up to 30 days without the query text; "cached"
    tells you someone here asked the same.
12. **Done when.** Core tables for triggers and freshness; Markdown
    sanitizing tests (raw HTML, `javascript:` links, uncited URLs, `[n]`
    out of range); a stand-in OpenAI server (streaming, reasoning tokens,
    slow first token, errors, 429) for integration tests of streaming,
    cache hit, single-flight, Regenerate, limits; a live run against
    Converge left to the owner (base URL and key are theirs); browser check
    of the card streaming at 360 and 1280.

Owner answers (2026-12-19):
1. Regenerate is for everyone, counted as a fresh answer under the limits.
2. Defaults: 10 fresh answers an hour per anonymous IP, 300 a day for the
   instance, both admin-editable.

M4 build notes (2026-12-19):
- Every SSE event carries data: browsers drop events with empty data
  (HTML spec), so `end` sends "done". The integration tests assert it.
- All `color-mix()` tints mix in `oklab`: in `oklch`, mixing with a
  near-white turned the violet and marigold tints pink (hue swings to 0).
- A line opening with raw HTML is one CommonMark HTML block: it is dropped
  whole, text after the closing tag included. Safe side; models do not
  write raw HTML in practice.
- The daily cap stops anonymous visitors only; accounts count toward it.
- The Ask button fetches the same results page with `ask=1` and swaps in
  only `#ai-slot` (`hx-select`); results come from the result cache.

## M5 plan (approved 2026-12-19)

Live checks 2026-12-19 (a residential address, generic queries, a common
Firefox User-Agent):

| Source | What happened | Consequence |
|---|---|---|
| DuckDuckGo HTML | `GET html.duckduckgo.com/html/?q=` gave 10 results (`a.result__a`, links via `//duckduckgo.com/l/?uddg=<url>`, snippets in `.result__snippet`); the 3rd request within a minute (and every POST) got HTTP 202 with an "anomaly" challenge page | usable for light household use only; must detect the challenge and rest |
| Startpage | every request, home page included, gets an Anubis proof-of-work JavaScript challenge | **cannot be built**: we never solve bot challenges |
| Bing | `GET www.bing.com/search?q=` gave 10 results (`li.b_algo h2 a`, links via the `ck/a` tracker whose `u` parameter is `a1` + base64url of the real URL; snippets in `p.b_lineclamp*`; ads are `li.b_ad`) | usable; the contract already lists Bing as an optional scraped source |

1. **Class `scraped` (core).** `Kind::DuckDuckGo` and `Kind::Bing` (see
   question 1), class `Scraped` ("Scraped from big search engines" on the
   privacy card), no key, off on every install; the admin turns them on.
   Default weights: Bing 0.9, DuckDuckGo 0.9. Each with a recorded fixture
   (results, challenge, empty) and parser tests.
2. **Requests.** One fixed, common browser User-Agent and Accept-Language
   per source (decision 5); no cookies kept, no referrer. DuckDuckGo: GET
   only, page 1 only (its page 2 needs a token POST that trips the
   challenge at once); region as `kl` (`nl-nl`, `wt-wt` for all), safe
   search as `kp` (1 strict, -1 moderate, -2 off). Bing: `first` offset
   paging, `cc` + `setlang` from the region, `adlt` for safe search.
3. **Links.** DuckDuckGo `uddg` and Bing `u=a1...` are decoded offline into
   the real URL, then cleaned like every link; ads and anything that does
   not decode are dropped. The trackers are never contacted.
4. **Challenge detection and rest (decision 5, M5 in the milestones).** A
   challenge (DuckDuckGo 202 or "anomaly" markup, Bing captcha markup or
   403/429) is its own outcome, `Challenged`: the source rests 15 minutes,
   doubling on each further challenge up to 6 hours, reset by a normal
   answer or the admin's Reset. Never retried, never solved. The admin
   page shows "Challenged, resting until 14:20" and suggests an egress
   proxy (M3) to move this traffic off the home address.
5. **Privacy text.** When a scraped source is on: "Scraped sources fetch
   results from DuckDuckGo and Bing as a browser would; they see this
   server's address (or a proxy's) and the search words, and their terms
   do not allow this, so they may stop working at any time."
6. **Done when.** Parser fixtures (results, challenge, empty, ads) for
   both; link-decoding tests; rest and doubling tests on the stand-in;
   privacy card tests; one live smoke search each (no more than three
   requests per source).

Owner answer (2026-12-19): DuckDuckGo and Bing, both opt-in; Startpage
dropped (it stays out while it requires solving a challenge).

M5 build notes (2026-12-19):
- Bing, live: results matched only the query's first word ("open source
  search engine software" gave OpenAI, Open Universiteit, Openbank; the
  earlier "rust programming language" sample held the Rust game). Adding
  `pq` (as SearXNG does) did not change it. No challenge page is shown,
  so it cannot be detected. Built and tested, but leave it off until a
  re-test shows full-query results; never probed further (three requests
  per source, step 6).
- An unrecognized page (no results and no "no results" marker) is a
  failure ("page layout not recognized"), never an empty answer, so a
  site redesign shows on the admin page.
- Scraped requests carry their own `user-agent` header (Firefox ESR),
  which overrides the client's honest slopsearch one; API providers keep
  theirs.
- The admin Test button still asks a resting source (it is a deliberate
  admin action); a challenge from it doubles the rest like any other.

## M6 plan (approved 2026-12-19)

Builds the rest of decisions 6 and 10. Everything per person is applied
after the shared result cache, so the cache and the AI answer cache stay
shared.

1. **Bangs (core `bangs.rs`, server redirect).** `!w rust` or `rust !w`
   (first or last word) redirects with a 303 before any provider is asked:
   no fan-out, no cache entry, no AI. A built-in list of about 60 (`!w`
   in the region's Wikipedia language, `!gh`, `!yt`, `!osm`, `!mdn`,
   `!crates`, `!docs.rs`, `!arch`, `!aur`, `!so`, `!imdb`, `!g`, `!ddg`,
   `!b`, `!sp` ...), see question 1. A bare `!` or an unknown bang is an
   ordinary search. Redirects send `Referrer-Policy: no-referrer`. The
   privacy text gains: a bang takes your browser straight to that site
   with your search words; it sees you, not this server.
2. **Instant answers (core `instant.rs`, pure, table-tested).**
   Calculator: `+ - * / ^ %`, parentheses, `sqrt sin cos tan ln log`,
   `pi e`, unary minus, both `,` and `.` decimals for Dutch. Units:
   length, mass, temperature, volume, area, speed, data, time ("10 km in
   miles", "5 ft to cm", "72f in c", "2 GiB in MB"). A quiet card above
   the results with the expression and the answer (copy button). No
   currency: rates would need a new outside call. A query with an instant
   answer gets no automatic AI answer (the Ask button stays).
3. **Domain rules (decision 6).** Raise (score x2), lower (x0.5), block
   (removed) per site domain (`net::domain`, so `www.` and subdomains
   follow the rule set on `example.org`). Prefs `d`, at most 30 rules so
   the cookie stays small; accounts the same 30. A small "..." menu on each
   result (a `<details>`, no JS needed): Raise, Lower, Block this site,
   HTMX in place. Settings > Sites lists the rules with Remove. The AI
   answer still grounds on the unruled top results (its cache is shared);
   see question 2.
4. **Infobox (Wikipedia summary).** When one of the top 3 merged results
   is a Wikipedia article whose title matches the query (case-folded,
   punctuation-free, or a leading "the"/"de"), the server fetches its
   REST summary (`/api/rest_v1/page/summary/<title>`: description,
   extract, the honest slopsearch User-Agent), cached 24 h in memory.
   It never delays results: fetched within the Wikipedia deadline or left
   out, filled in later by an HTMX `load` request. Beside the results on
   wide screens, a compact card under the AI card on phones. Text only,
   or with the article thumbnail: question 3.
5. **Keyboard (`app.js`).** `/` focuses the box (not while typing in a
   field), `j`/`k` move a visible focus between results, Enter opens
   (native), `Esc` leaves the box. A "Keyboard" line in Settings. Off on
   touch-only devices (no listener cost, no surprise).
6. **Done when.** Core tables for bang parsing, calculator (precedence,
   errors, huge numbers, division by zero) and units; prefs tests for `d`
   (cap, round trip, bad values); integration tests for the bang redirect
   (no provider asked), domain rules (cookie and account, cache still
   shared), infobox (match, no match, slow summary left out, then loaded);
   browser check at 360 and 1280 px including the keyboard.

Owner answers (2026-12-19):
1. Bangs: the built-in list plus admin-added bangs (https only, `{q}`
   placeholder; an admin bang with a built-in's name replaces it).
2. Domain rules: per person and instance-wide. Decision 6 amended: the
   admin keeps a site list (raise, lower, block) applied to everyone in
   the engine, before the shared cache, so it also shapes AI grounding;
   a person's rule for the same domain replaces the instance rule, after
   the cache. Instance rules are uncapped (admin-only), personal ones 30.
3. Infobox: text only.

M6 build notes (2026-12-19):
- Decision 6 amended in practice: instance rules also apply after the
  shared cache (not inside the engine as the owner answer first said), so
  a person's rule can replace them. The AI answer grounds on the results
  with instance rules only, the same for everyone, so its cache stays
  shared. A cached answer may cite a site blocked since; it expires
  normally.
- A bang from the boosted search box is an HTMX request: it gets
  `HX-Redirect` (an XHR cannot follow a redirect to another site); plain
  requests get a 303. Both carry `Referrer-Policy: no-referrer`, which the
  security-header layer now keeps when a handler sets one.
- The preference cookie cap went from 1 KB to 3.6 KB for 30 rules
  (personal rule domains are capped at 63 characters).
- The instant answer suppresses the automatic AI answer (the Ask button
  stays). No currency conversion: it would need an outside rates call.
- Admin tabs scroll sideways on phones (four tabs outgrew 360 px).
- On phones the infobox sits first, clamped to three lines of extract.

## M7 plan (approved 2026-12-19)

Already in place: the multi-arch `docker/Dockerfile` (cross-compiled,
non-root, read-only friendly), the local smoke-test compose and CI.

1. **Release workflow (`.github/workflows/release.yml`)**, as Converge's:
   on a `v1.2.3` tag only: the tag must equal the workspace version, the
   Dockerfile must copy every member, lint, cargo deny, tests against
   Postgres, then a linux/amd64 + linux/arm64 image pushed to
   `ghcr.io/xblackbytesx/slopsearch-server` (`1.2.3`, `1.2`, `1`,
   `latest`) and a GitHub release naming the image. `workflow_dispatch`
   builds without pushing. Tags stay the owner's.
2. **privacybox app (`apps/slopsearch/`, sibling repo; files written and
   staged, never committed):** compose in the house style (internal
   network for Postgres, `proxy` for Traefik and egress, bind-mounted
   database under `DOCKER_ROOT`, read-only app, caps dropped, healthcheck)
   and `.env.example`. Traefik middlewares **without `gzip-compress`**:
   it stalls streamed answers (Tabidachi found this); slopsearch
   compresses its own pages and never the answer stream.
   `SLOPSEARCH_BEHIND_PROXY=true`. See question 1 for the hostname.
3. **Operator doc (`privacybox/docs/slopsearch.md`, about 100 to 130
   lines, no em dashes):** first run (secret key, admin from the CLI),
   providers and keys, the Converge connection by FQDN
   (`https://converge.<domain>/v1`, a Converge key), egress proxies for
   scraped sources, ports, verification (healthz, a search, the AI card
   streams, `/opensearch.xml`), backups (Postgres plus the secret key),
   updates, moving people off SearXNG. A row in the privacybox README
   table.
4. **README (this repo)** for the release: badges (CI, release, license),
   features first, a screenshot-free quick start (GHCR image and compose),
   configuration table, links to the operator doc and sibling projects
   (Converge).
5. **Done when.** The workflow and compose are checked line by line
   against Converge's working ones and parse as YAML; the binary builds in
   release mode; the owner runs the first deployment and tags the release.

Owner answer (2026-12-19): next to SearXNG on `slopsearch.<domain>`
while people move over; SearXNG untouched, hostnames swapped later.

M7 build notes (2026-12-19):
- The privacybox router leaves out `gzip-compress` (it stalls streamed
  answers, as Tabidachi found); the server's own compression skips
  `text/event-stream`.
- privacybox has no VPN-backed proxy to name for scraped sources (gost
  exits through the home line), so the doc stays generic.
- README screenshots come from the M6 browser check; none show the AI
  card, which has only streamed scripted text so far.
- First deployment (2026-12-20): a database password with `/` inside
  `DATABASE_URL` failed as "invalid port number" (the URL ends its host
  part at the `/`). Compose files pass the password as `PGPASSWORD`
  (sqlx reads it when the URL has none) and keep it out of the URL.

## M8 plan (approved 2026-12-20)

Search stats for people and for the admin, AI timings included.

1. **Summary line, on by default.** "Answered in 0.42 s · 4 of 5 sources
   answered", or "Cached 3 min ago · 4 of 5 sources answered". It is the
   `<summary>` of the stats panel; prefs `x` hides it, `w` remembers
   whether the panel is open (closed by default; `app.js` posts the
   toggle to `/prefs/stats`). With the line hidden, the old "Not every
   source answered" line comes back; with it shown, that line lives in
   the panel.
2. **Panel.** One row per provider: name, a state glyph (shape, not only
   color), a bar on one time axis with that provider's deadline marked,
   and text: "412 ms · 20 results · 6 in top 10 (3 only here)", "timed out
   (1.5 s)", "error after 230 ms: unavailable", "not asked: monthly limit
   reached". Answered bars solid blue, timeouts hatched orange, errors
   cross-hatched red (blue and orange stay apart for every common color
   blindness; pattern and text carry the meaning anyway). Under the rows:
   how many of the top 10 were found by two or more sources, server time,
   and on a cached page when it was first searched and how long that took.
   Bars are tiny SVGs with presentation attributes (the CSP allows no
   inline style); all words are HTML text. A "Provider stats" link for
   admins.
3. **Layout.** A side column (`.serp-side`) holds the infobox and the
   panel: sticky under the top bar on wide screens, above the results on
   phones. Shown for every page that asked providers (results, no
   results, no answer).
4. **Engine.** `Page` keeps each asked provider's elapsed time and
   deadline, the fan-out time and when it was built (cached pages show
   the original numbers). `Server-Timing` on the results page: `search`
   (fresh only) and `server`.
5. **Collector (counts only, decision 5).** In memory per UTC day,
   flushed to Postgres every minute off the request path and before the
   Stats page reads: per provider asked, answered, timed out, failed,
   limited, challenged, not asked, results, top-10 hits, only-here hits
   and a latency histogram (fixed buckets 50 ms to 3 s); per day fresh
   and cached searches, searches nobody answered and a search-time
   histogram; per AI model fresh answers, failures, served from cache,
   joined streams and histograms for first words and whole answer (250 ms
   to 120 s). Never a query, address or person. Rows older than 90 days
   go in the hourly sweep. Pure parts (buckets, percentiles, top-10
   contribution, axis) in core `stats.rs`.
6. **Admin > Stats.** 24 h (today), 7 days or 30 days. Instance line:
   searches, cache hit rate, median and p95 search time. Per provider:
   answer rate, failure split, median and p95 latency as a dot-and-whisker
   chart against the deadline, average results, share of the top 10,
   only-here share, a daily median sparkline (7 and 30 days), and a hint
   when timeouts pass 10%. Per AI model: fresh, cached, joined, failed,
   first words and whole answer median and p95.
7. **AI card.** The meta line gains "first words 1.2 s · 8.4 s in all" for
   a fresh or joined answer; cached answers keep "cached 2 h ago".
8. **Sticky fix.** The side column sticks below the measured top bar
   (`--topbar-h` from `app.js`).
9. **Done when.** Core tests for buckets, percentiles, contribution and
   axis; prefs tests for `x` and `w`; integration tests on the stand-in
   (panel rows and states, cached page numbers, line hidden brings the
   old line back, toggle endpoint, collector flush and Stats page sums,
   AI timings counted); browser check at 360 and 1280 px, light and dark,
   150% text, and a CVD simulation of the panel.

M8 build notes (2026-12-20):
- The axis ends strictly above the longest deadline (a 1.5 s deadline
  sits at 75%): on the end it hid under the bar's rounded cap.
- "In the top N" uses the page's real top (fewer than 10 results say
  "top 5"); an error that came back at once says "at once", not "after
  0 ms".
- On wide screens the infobox extract clamps to 8 lines so the open
  panel fits the sticky column; a taller column scrolls inside itself.
- Percentiles are read from fixed buckets (interpolated), so a single
  call shows its bucket's edge; fine for maintenance, not a stopwatch.
- The timeout hint needs at least 10 calls in the period.
- Local failures can come back in under 1 ms ("at once"): tests accept
  both wordings (that race failed privacy_pg once).
- The old "Not every source answered" line returns only when the person
  hides the stats line; tests read provider states from the panel
  (`common::stats_row`).
- The browser check has no stand-in for the binary: it used live keyless
  providers with Marginalia's deadline at 200 ms and Mwmbl behind a dead
  proxy (about ten live requests).

## Workspace map

- `crates/core/src/`: `query.rs` (normalize: trim, collapse whitespace,
  400-char cap), `prefs.rs` (preferences, cookie/JSON/form parsing,
  region list), `secrets.rs` (`ssi_` invite, `sss_` session shapes),
  `provider.rs` (kinds, classes, key rules, `request` and `parse` per
  provider, outcomes), `merge.rs` (weighted RRF), `links.rs` (URL cleaning,
  dedupe key, breadcrumbs), `text.rs` (snippets to plain text), `net.rs`
  (public-address and plain-domain checks for server-side fetches),
  `ai.rs` (triggers, freshness, cache key, prompt, stream chunks, safe
  Markdown rendering), `scraped.rs` (DuckDuckGo and Bing pages, offline
  tracker-link decoding, bot-check detection), `bangs.rs` (built-in list,
  parsing, targets), `instant.rs` (calculator, unit conversions),
  `rules.rs` (site rules: domains, precedence, re-ranking), `stats.rs`
  (histogram buckets, percentiles, top-10 contribution, panel axis).
  `crates/core/fixtures/`: recorded provider responses.
- `crates/server/src/`: `config.rs` (env, incl. `SLOPSEARCH_CONTACT`),
  `users.rs` (accounts, invites), `limits.rs` (login throttling, anonymous
  search bucket), `crypto.rs` (XChaCha20 for keys at rest),
  `providers.rs` (providers table, sealed keys, monthly usage),
  `engine.rs` (snapshot, fan-out, health, budgets, moka cache, admin Test,
  per-provider proxy clients), `icons.rs` (guarded site-icon fetcher and
  cache), `ai.rs` (AI connections, models, settings, usage),
  `answers.rs` (answer jobs, generation, single-flight, cache, limits),
  `sites.rs` (instance site rules and admin bangs), `stats.rs` (M8
  collector: per-day counts in memory, flush, sweep, report), `infobox.rs`
  (Wikipedia summaries, candidate matching, seen-title guard), `web/` (`mod.rs` routes, assets, CSP and Origin guard,
  `ClientAddr`; `session.rs` sessions plus the `Viewer`, `WebUser`,
  `AdminUser` extractors that enforce the access mode; `search.rs`,
  `json.rs` (SearXNG-style answers, decision 13),
  `prefs.rs`, `pages.rs`, `admin.rs`, `admin_providers.rs`, `privacy.rs`
  for the card and its dismissal, `answer.rs` for the AI card stream and
  Regenerate, `admin_ai.rs`, `admin_sites.rs`, `panel.rs` for the stats panel view,
  `admin_stats.rs`).
- `crates/server/templates/`, `static/` (`app.css`, `app.js`, vendored
  HTMX 2.0.11, sha256
  `d6fdc75f204e6bdefa99b69bf1e6d4ac69b8a364f77929f45c13476b4000f717`, the
  same file Converge vetted), `migrations/`.
- `docs/screenshots/`: README images.
- `.github/workflows/`: `ci.yml` (every push), `release.yml` (tags).
- `crates/server/tests/`: `common/` (fresh database per test, a cookie-keeping
  browser, providers pointed at a stand-in or at a dead port, never the real
  ones; `stand_in.rs` answers as every provider, as an HTTP proxy and as
  an icon source, plus `/ai/v1` as an OpenAI-compatible server),
  `web_pg.rs`, `search_pg.rs`, `privacy_pg.rs`, `ai_pg.rs`, `scraped_pg.rs`, `polish_pg.rs`,
  `stats_pg.rs`.

## Build and dev workflow

- Everything through compose: `make dev`, `make test`, `make lint`, `make
  image`, `make up`, `make admin EMAIL=...`, `make password EMAIL=...`.
- Integration tests need `SLOPSEARCH_TEST_DATABASE_URL` (a server URL ending
  in a database to connect to, usually `/postgres`); each test creates and
  drops its own database and skips when unset.
- All SQL is runtime (no `query!` macros), so builds never need a database.
- No inline script or style anywhere: the CSP forbids both. Client code hangs
  off `data-` attributes in `static/app.js`.
- Templates must not use `autofocus` on the results page (it pops the phone
  keyboard over the results); only the home page focuses the box.
- The user does all git: hand over a commit message, never commit or tag.

## Website design system

Own identity (decision 10): warm paper (light) or deep ink (dark) neutrals, a
marigold accent (`--accent`) for brand and primary actions, classic link blue
and visited purple for results, a violet `--ai` tint reserved for the AI
answer (M4). oklch tokens through `light-dark()`; `<html data-theme>` only
switches `color-scheme` (`app.js` carries it across boosted swaps). Layers
reset/tokens/base/components, logical properties, intrinsic layouts first.
On wide screens the results column lines up under the search box text
(`.serp-grid` padding matches the top bar's brand width).
