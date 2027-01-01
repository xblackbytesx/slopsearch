# slopsearch

A self-hosted metasearch engine that stands between you and every search
provider, with a clearly labeled, cited AI answer above the results. A
SearXNG replacement with a calmer page. Rust + HTMX, one binary plus
Postgres.

[![CI](https://github.com/xblackbytesx/slopsearch-server/actions/workflows/ci.yml/badge.svg)](https://github.com/xblackbytesx/slopsearch-server/actions/workflows/ci.yml)
[![Release](https://github.com/xblackbytesx/slopsearch-server/actions/workflows/release.yml/badge.svg)](https://github.com/xblackbytesx/slopsearch-server/actions/workflows/release.yml)
[![License: AGPL v3](https://img.shields.io/badge/License-AGPL_v3-blue.svg)](LICENSE)
[![Rust 1.100](https://img.shields.io/badge/Rust-1.100-B7410E?logo=rust&logoColor=white)](rust-toolchain.toml)

![Results for "rust": one readable column of results with their sources, an Ask for an AI answer button, and a Wikipedia summary beside them](docs/screenshots/results-dark.png)

## What it does

- **Independent indexes first**: Wikipedia, Mwmbl and Marginalia out of the
  box, Brave and Mojeek with a key, and opt-in scraped DuckDuckGo and Bing.
  All asked at once, each under its own deadline, merged and deduplicated.
- **Private by design**: searches leave from the server, never the
  browser. Providers see the words and the server's address (or a proxy's
  per provider), never yours. No cookies or referrers pass through, links
  are cleaned of tracking tags, and no search history is kept.
- **AI answer**: any OpenAI-compatible server (Converge, llama-swap,
  OpenRouter) writes a short answer from the top results, streamed into a
  labeled card with numbered citations. Answers are shared through a cache
  keyed without the search words, with an honest age and a Regenerate
  button.
- **Instant answers**: sums and unit conversions, worked out on the server.
- **Site rules**: raise, lower or block a site, for yourself or (admins)
  for everyone.
- **Bangs**: `!w`, `!gh`, `!osm` and 46 more, plus your own.
- **Infobox**: a Wikipedia summary when the search names an article.
- **Fast**: repeated searches come from memory in well under a millisecond;
  a fresh one waits for the slowest provider, never for the AI.
- **For your agents too**: `/search?format=json` answers like SearXNG, so
  programs that can use SearXNG can use this.
- **Open or closed**: anyone may search without an account, or only
  invited people. Fresh searches and AI answers are rate-limited for
  anonymous visitors.

## Screenshots

| Site menu on a phone | Instant answer | Admin: sites and bangs |
|---|---|---|
| ![A result's menu open: raise, lower or block en.wikipedia.org](docs/screenshots/site-menu-phone.png) | ![12*(3+4)/2 = 42 above the results, with a Copy button](docs/screenshots/instant-phone.png) | ![Site rules for everyone and the bang list](docs/screenshots/admin-sites.png) |

## What it is not

- Not a crawler: it reads other indexes.
- No images, news or video tabs yet; web search only.
- The AI never fetches pages: it answers from the result snippets.

## Quick start

The image is `ghcr.io/xblackbytesx/slopsearch-server` (amd64 and arm64).
`docker/docker-compose-build.yml` is a complete example with Postgres.

```sh
cp .env.example .env          # set POSTGRES_PASSWORD and SLOPSEARCH_SECRET_KEY (make secret)
make up                       # builds the image, starts it on :8080 with Postgres
make admin EMAIL=you@example.com
make password EMAIL=you@example.com
```

Then turn providers on under Admin, Providers, and add an AI connection
under Admin, AI answers (the base URL includes `/v1`).

| Variable | Default | |
|---|---|---|
| `DATABASE_URL` | | Postgres |
| `SLOPSEARCH_SECRET_KEY` | | 32 bytes, base64; encrypts keys at rest. Never change it |
| `SLOPSEARCH_ACCESS` | `open` | `open` or `closed` |
| `SLOPSEARCH_PUBLIC_URL` | | invite links and the browser search entry |
| `SLOPSEARCH_BEHIND_PROXY` | `false` | trust the reverse proxy's `X-Forwarded-For` |
| `SLOPSEARCH_CONTACT` | this repository | contact in the providers' User-Agent |
| `SLOPSEARCH_BIND` | `0.0.0.0:8080` | |

Behind a reverse proxy, do not compress responses there: it holds back the
streamed AI answer. slopsearch compresses its own pages.

The [privacybox operator notes](https://github.com/xblackbytesx/privacybox/blob/master/docs/slopsearch.md)
cover a Traefik deployment, providers, the Converge connection and backups.

## Use it from other programs

Give a program that supports SearXNG (Hermes, Odysseus and others) this
server's address as its SearXNG URL, without `/search`. Check it with:

```sh
curl "https://search.example.org/search?q=rust&format=json"
```

It gives web results only; asking for images gives an empty list. The rate
limit for anonymous visitors applies, and on a closed instance programs get
a 401.

## Siblings

- [Converge](https://github.com/xblackbytesx/converge): the LLM gateway it
  is built to use for AI answers.
- [privacybox](https://github.com/xblackbytesx/privacybox): the self-hosted
  stack it runs in.

## Development

`make dev`, `make test`, `make lint`. Every design decision is in
[AGENTS.md](AGENTS.md).

## License

AGPL-3.0-or-later. If you run a modified version for others, share the
source.
