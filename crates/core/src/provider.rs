//! Search providers (AGENTS.md decision 2 and the M2 plan): how to ask each
//! one and how to read its answer. Pure: the server sends the request and
//! hands the status and body back to [`parse`].

use serde::Deserialize;
use url::Url;

use crate::links;
use crate::prefs::SafeSearch;
use crate::scraped;
use crate::text::{self, SNIPPET_CHARS, TITLE_CHARS};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Brave,
    Mojeek,
    Marginalia,
    Mwmbl,
    Wikipedia,
    Bing,
    DuckDuckGo,
}

/// Decision 3, as people will see it in onboarding (M3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Own index, free or a free monthly credit.
    IndependentFree,
    /// Own index, pay as you go.
    IndependentPaid,
    /// A big engine's results page read like a browser would (M5).
    Scraped,
}

impl Class {
    pub fn label(self) -> &'static str {
        match self {
            Class::IndependentFree => "Free, independent indexes",
            Class::IndependentPaid => "Paid, independent indexes",
            Class::Scraped => "Scraped from big search engines",
        }
    }
}

/// Whether a provider needs a key, and what it uses without one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRule {
    Required,
    /// Works without a key; `fallback` is sent when none is saved.
    Optional {
        fallback: Option<&'static str>,
    },
    NotUsed,
}

impl Kind {
    /// Also the order providers are asked in and merged in.
    pub const ALL: [Kind; 7] =
        [Kind::Brave, Kind::Mojeek, Kind::Bing, Kind::DuckDuckGo, Kind::Marginalia, Kind::Mwmbl, Kind::Wikipedia];

    pub fn slug(self) -> &'static str {
        match self {
            Kind::Brave => "brave",
            Kind::Mojeek => "mojeek",
            Kind::Marginalia => "marginalia",
            Kind::Mwmbl => "mwmbl",
            Kind::Wikipedia => "wikipedia",
            Kind::Bing => "bing",
            Kind::DuckDuckGo => "duckduckgo",
        }
    }

    pub fn from_slug(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.slug() == s)
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Brave => "Brave",
            Kind::Mojeek => "Mojeek",
            Kind::Marginalia => "Marginalia",
            Kind::Mwmbl => "Mwmbl",
            Kind::Wikipedia => "Wikipedia",
            Kind::Bing => "Bing",
            Kind::DuckDuckGo => "DuckDuckGo",
        }
    }

    pub fn class(self) -> Class {
        match self {
            Kind::Mojeek => Class::IndependentPaid,
            Kind::Bing | Kind::DuckDuckGo => Class::Scraped,
            _ => Class::IndependentFree,
        }
    }

    pub fn key_rule(self) -> KeyRule {
        match self {
            Kind::Brave | Kind::Mojeek => KeyRule::Required,
            Kind::Marginalia => KeyRule::Optional { fallback: Some("public") },
            Kind::Mwmbl => KeyRule::Optional { fallback: None },
            Kind::Wikipedia | Kind::Bing | Kind::DuckDuckGo => KeyRule::NotUsed,
        }
    }

    /// Merge weight on a fresh install (M2 plan step 3).
    pub fn default_weight(self) -> f64 {
        match self {
            Kind::Brave => 1.0,
            Kind::Mojeek => 0.8,
            Kind::Wikipedia => 0.6,
            Kind::Marginalia => 0.5,
            Kind::Mwmbl => 0.4,
            Kind::Bing | Kind::DuckDuckGo => 0.9,
        }
    }

    /// The real endpoint's scheme and host. Tests point this elsewhere;
    /// `{lang}` is replaced by the query's Wikipedia language.
    pub fn default_base(self) -> &'static str {
        match self {
            Kind::Brave => "https://api.search.brave.com",
            Kind::Mojeek => "https://api.mojeek.com",
            Kind::Marginalia => "https://api2.marginalia-search.com",
            Kind::Mwmbl => "https://api.mwmbl.org",
            Kind::Wikipedia => "https://{lang}.wikipedia.org",
            Kind::Bing => "https://www.bing.com",
            Kind::DuckDuckGo => "https://html.duckduckgo.com",
        }
    }

    /// What it is known to keep, for the privacy card; None when its terms
    /// say nothing we have checked.
    pub fn keeps(self) -> Option<&'static str> {
        match self {
            Kind::Brave => Some("keeps query logs for 90 days"),
            _ => None,
        }
    }

    /// One line for the admin page.
    pub fn about(self) -> &'static str {
        match self {
            Kind::Brave => {
                "Own large index. $5 of free credit a month (about 1,000 searches), then $5 per 1,000. Keeps query logs 90 days."
            }
            Kind::Mojeek => "Own UK index, no tracking. Pay as you go, £2 per 1,000 searches.",
            Kind::Marginalia => {
                "Small, independent web. Works on the shared public key (often busy); a free non-commercial key comes by email."
            }
            Kind::Mwmbl => {
                "Open, community-curated index. 1,000 searches a month without a key, 2,000 with a free one."
            }
            Kind::Wikipedia => "Encyclopedia articles in your region's language. Free, no key.",
            Kind::Bing => {
                "Microsoft's large index, read from its results page like a browser. Against Bing's terms; may ask for a bot check, then rests. A proxy keeps it off your home address."
            }
            Kind::DuckDuckGo => {
                "DuckDuckGo's plain HTML page, first page only. Against its terms; asks for a bot check after a few quick searches, then rests. Best for light use."
            }
        }
    }
}

/// What every provider is asked.
#[derive(Debug, Clone, Copy)]
pub struct Query<'a> {
    /// Already normalized (`query::normalize`).
    pub text: &'a str,
    /// A `prefs::REGIONS` code; `all` for none.
    pub region: &'a str,
    pub safe: SafeSearch,
    /// 1-based.
    pub page: u32,
}

impl Query<'_> {
    /// `nl-nl` gives (`NL`, `nl`); `all` gives None.
    pub(crate) fn region_parts(&self) -> Option<(String, String)> {
        let (country, lang) = self.region.split_once('-')?;
        Some((country.to_ascii_uppercase(), lang.to_string()))
    }

    /// The Wikipedia edition for this region; English without one.
    pub fn wiki_lang(&self) -> String {
        self.region_parts().map(|(_, l)| l).unwrap_or_else(|| "en".into())
    }
}

/// Brave's documented `country` values.
const BRAVE_COUNTRIES: &[&str] = &[
    "AR", "AU", "AT", "BE", "BR", "CA", "CL", "DK", "FI", "FR", "DE", "GR", "HK", "IN", "ID", "IT", "JP", "KR", "MY",
    "MX", "NL", "NZ", "NO", "CN", "PL", "PT", "PH", "RU", "SA", "ZA", "ES", "SE", "CH", "TW", "TR", "GB", "US",
];

/// Brave's `search_lang` for a region's language and country.
fn brave_lang(lang: &str, country: &str) -> Option<&'static str> {
    Some(match (lang, country) {
        ("pt", "BR") => "pt-br",
        ("pt", _) => "pt-pt",
        ("en", "GB") => "en-gb",
        ("en", _) => "en",
        ("no", _) => "nb",
        ("nl", _) => "nl",
        ("de", _) => "de",
        ("fr", _) => "fr",
        ("es", _) => "es",
        ("it", _) => "it",
        ("ja", _) => "ja",
        ("da", _) => "da",
        ("fi", _) => "fi",
        ("pl", _) => "pl",
        ("sv", _) => "sv",
        _ => return None,
    })
}

/// Results per page each provider is asked for, and how far it pages.
const BRAVE_COUNT: u32 = 20;
const BRAVE_MAX_PAGE: u32 = 10;
const MOJEEK_COUNT: u32 = 10;
const MARGINALIA_COUNT: u32 = 20;
/// Mwmbl answers everything at once; we slice it into pages.
const MWMBL_SLICE: usize = 20;
const MWMBL_MAX_PAGE: u32 = 5;
const WIKI_COUNT: u32 = 5;
const WIKI_MAX_PAGE: u32 = 3;
const MAX_PAGE: u32 = 10;
/// Bing answers 10 a page; DuckDuckGo's HTML page 2 needs a token POST that
/// trips its bot check at once, so it gives page 1 only.
const BING_COUNT: u32 = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub url: String,
    pub headers: Vec<(&'static str, String)>,
}

/// The request for `kind`, or None when it has nothing for this page.
/// `key` is the saved key; [`KeyRule`] decides what to send without one.
pub fn request(kind: Kind, q: &Query, key: Option<&str>, base: &str) -> Option<HttpRequest> {
    if q.page == 0 || q.page > MAX_PAGE {
        return None;
    }
    let lang = q.wiki_lang();
    let base = base.replace("{lang}", &lang);
    let path = match kind {
        Kind::Brave => "/res/v1/web/search",
        Kind::Mojeek | Kind::Marginalia => "/search",
        Kind::Mwmbl => "/api/v2/search/",
        Kind::Wikipedia => "/w/api.php",
        Kind::Bing => "/search",
        Kind::DuckDuckGo => "/html/",
    };
    let mut url = Url::parse(&format!("{}{path}", base.trim_end_matches('/'))).ok()?;
    let region = q.region_parts();
    let mut headers = match kind.class() {
        Class::Scraped => vec![
            ("accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8".to_string()),
            ("accept-language", scraped::accept_language(region.as_ref())),
            ("user-agent", scraped::BROWSER_UA.to_string()),
        ],
        _ => vec![("accept", "application/json".to_string())],
    };
    {
        let mut p = url.query_pairs_mut();
        match kind {
            Kind::Brave => {
                if q.page > BRAVE_MAX_PAGE {
                    return None;
                }
                headers.push(("x-subscription-token", key?.to_string()));
                p.append_pair("q", q.text)
                    .append_pair("count", &BRAVE_COUNT.to_string())
                    .append_pair("offset", &(q.page - 1).to_string())
                    .append_pair(
                        "safesearch",
                        match q.safe {
                            SafeSearch::Off => "off",
                            SafeSearch::Moderate => "moderate",
                            SafeSearch::Strict => "strict",
                        },
                    )
                    .append_pair("result_filter", "web")
                    .append_pair("text_decorations", "false")
                    .append_pair("extra_snippets", "true");
                match &region {
                    Some((country, lang)) => {
                        let c = if BRAVE_COUNTRIES.contains(&country.as_str()) { country.as_str() } else { "ALL" };
                        p.append_pair("country", c);
                        if let Some(l) = brave_lang(lang, country) {
                            p.append_pair("search_lang", l);
                        }
                    }
                    None => {
                        p.append_pair("country", "ALL");
                    }
                }
            }
            Kind::Mojeek => {
                p.append_pair("api_key", key?)
                    .append_pair("q", q.text)
                    .append_pair("fmt", "json")
                    .append_pair("t", &MOJEEK_COUNT.to_string())
                    .append_pair("s", &((q.page - 1) * MOJEEK_COUNT + 1).to_string())
                    .append_pair("safe", if q.safe == SafeSearch::Off { "0" } else { "1" });
                if let Some((country, lang)) = &region {
                    p.append_pair("lb", &lang.to_ascii_uppercase())
                        .append_pair("lbb", "100")
                        .append_pair("rb", country)
                        .append_pair("rbb", "10");
                }
            }
            Kind::Marginalia => {
                let k = key.unwrap_or("public");
                headers.push(("api-key", k.to_string()));
                p.append_pair("query", q.text)
                    .append_pair("count", &MARGINALIA_COUNT.to_string())
                    .append_pair("page", &q.page.to_string())
                    .append_pair("nsfw", if q.safe == SafeSearch::Off { "0" } else { "1" });
            }
            Kind::Mwmbl => {
                if q.page > MWMBL_MAX_PAGE {
                    return None;
                }
                p.append_pair("q", q.text);
                if let Some(k) = key {
                    p.append_pair("api_key", k);
                }
            }
            Kind::Wikipedia => {
                if q.page > WIKI_MAX_PAGE {
                    return None;
                }
                p.append_pair("action", "query")
                    .append_pair("list", "search")
                    .append_pair("srsearch", q.text)
                    .append_pair("srlimit", &WIKI_COUNT.to_string())
                    .append_pair("sroffset", &((q.page - 1) * WIKI_COUNT).to_string())
                    .append_pair("srprop", "snippet")
                    .append_pair("format", "json")
                    .append_pair("utf8", "1");
            }
            Kind::Bing => {
                p.append_pair("q", q.text).append_pair(
                    "adlt",
                    match q.safe {
                        SafeSearch::Off => "off",
                        SafeSearch::Moderate => "moderate",
                        SafeSearch::Strict => "strict",
                    },
                );
                if q.page > 1 {
                    p.append_pair("first", &((q.page - 1) * BING_COUNT + 1).to_string());
                }
                match &region {
                    Some((country, lang)) => {
                        p.append_pair("cc", country).append_pair("setlang", lang);
                    }
                    None => {
                        p.append_pair("setlang", "en");
                    }
                }
            }
            Kind::DuckDuckGo => {
                if q.page > 1 {
                    return None;
                }
                p.append_pair("q", q.text).append_pair("kl", &scraped::duckduckgo_region(region.as_ref())).append_pair(
                    "kp",
                    match q.safe {
                        SafeSearch::Off => "-2",
                        SafeSearch::Moderate => "-1",
                        SafeSearch::Strict => "1",
                    },
                );
            }
        }
    }
    Some(HttpRequest { url: url.into(), headers })
}

/// One result as a provider gave it, already cleaned.
#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    /// Cleaned (`links::clean`), always http(s).
    pub url: Url,
    pub title: String,
    pub snippet: String,
    /// More text from the page (Brave), kept for grounding the AI answer.
    pub extra: Vec<String>,
    /// How old the page is, as the provider words it ("2 days ago").
    pub age: Option<String>,
}

/// How a provider's answer turned out.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Hits(Vec<Hit>),
    /// Its credit or monthly quota is used up: skip it until next month.
    Spent(String),
    /// Rate-limited or temporarily refusing: back off briefly.
    Busy(String),
    /// Anything else, worded for the admin page.
    Failed(String),
    /// A scraped source asked for a bot check: rest it, never solve it.
    Challenged(String),
}

pub(crate) fn hit(url: &str, title: &str, snippet: &str) -> Option<Hit> {
    let url = links::clean(url)?;
    let mut title = text::plain(title, TITLE_CHARS);
    if title.is_empty() {
        title = links::crumbs(&url).0;
    }
    Some(Hit { url, title, snippet: text::plain(snippet, SNIPPET_CHARS), extra: Vec::new(), age: None })
}

/// Reads a provider's answer. `q` is the query it was asked (paging and
/// the Wikipedia language).
pub fn parse(kind: Kind, q: &Query, status: u16, body: &[u8]) -> Outcome {
    match kind {
        Kind::Brave => parse_brave(status, body),
        Kind::Mojeek => parse_mojeek(status, body),
        Kind::Marginalia => parse_marginalia(status, body),
        Kind::Mwmbl => parse_mwmbl(q, status, body),
        Kind::Wikipedia => parse_wikipedia(q, status, body),
        Kind::Bing => scraped::parse_bing(status, body),
        Kind::DuckDuckGo => scraped::parse_duckduckgo(status, body),
    }
}

fn unreadable() -> Outcome {
    Outcome::Failed("unreadable response".into())
}

pub(crate) fn http_failure(status: u16) -> Outcome {
    match status {
        401 | 403 => Outcome::Failed(format!("refused (HTTP {status}); check the key")),
        429 => Outcome::Busy("rate limited".into()),
        500..=599 => Outcome::Failed(format!("provider error (HTTP {status})")),
        _ => Outcome::Failed(format!("HTTP {status}")),
    }
}

#[derive(Deserialize)]
struct BraveResp {
    web: Option<BraveWeb>,
}
#[derive(Deserialize)]
struct BraveWeb {
    #[serde(default)]
    results: Vec<BraveHit>,
}
#[derive(Deserialize)]
struct BraveHit {
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    age: Option<String>,
    #[serde(default)]
    extra_snippets: Option<Vec<String>>,
}
#[derive(Deserialize)]
struct BraveErrResp {
    error: Option<BraveErr>,
}
#[derive(Deserialize)]
struct BraveErr {
    code: Option<String>,
    detail: Option<String>,
}

fn parse_brave(status: u16, body: &[u8]) -> Outcome {
    if status != 200 {
        let err = serde_json::from_slice::<BraveErrResp>(body).ok().and_then(|e| e.error);
        let code = err.as_ref().and_then(|e| e.code.clone()).unwrap_or_default();
        let detail = err.and_then(|e| e.detail).unwrap_or_else(|| format!("HTTP {status}"));
        return match code.as_str() {
            "QUOTA_LIMITED" | "CREDIT_EXHAUSTED" | "USAGE_LIMIT_EXCEEDED" => Outcome::Spent(detail),
            "RATE_LIMITED" => Outcome::Busy(detail),
            "SUBSCRIPTION_TOKEN_INVALID" | "SUBSCRIPTION_NOT_FOUND" => {
                Outcome::Failed(format!("key refused: {detail}"))
            }
            _ => http_failure(status),
        };
    }
    let Ok(r) = serde_json::from_slice::<BraveResp>(body) else { return unreadable() };
    let hits = r
        .web
        .map(|w| w.results)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|b| {
            let mut h = hit(&b.url, &b.title, b.description.as_deref().unwrap_or(""))?;
            h.extra = b
                .extra_snippets
                .unwrap_or_default()
                .iter()
                .map(|s| text::plain(s, SNIPPET_CHARS))
                .filter(|s| !s.is_empty())
                .take(5)
                .collect();
            h.age = b.age.map(|a| text::plain(&a, 40)).filter(|a| !a.is_empty());
            Some(h)
        })
        .collect();
    Outcome::Hits(hits)
}

#[derive(Deserialize)]
struct MojeekResp {
    response: MojeekInner,
}
#[derive(Deserialize)]
struct MojeekInner {
    status: String,
    #[serde(default)]
    results: Vec<MojeekHit>,
}
#[derive(Deserialize)]
struct MojeekHit {
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    desc: String,
}

fn parse_mojeek(status: u16, body: &[u8]) -> Outcome {
    if status != 200 {
        return http_failure(status);
    }
    let Ok(r) = serde_json::from_slice::<MojeekResp>(body) else { return unreadable() };
    // Mojeek reports refusals inside a 200: `"status": "ERROR: ..."`.
    if let Some(msg) = r.response.status.strip_prefix("ERROR:") {
        let msg = msg.trim().to_string();
        let lower = msg.to_ascii_lowercase();
        return if lower.contains("limit") { Outcome::Busy(msg) } else { Outcome::Failed(msg) };
    }
    Outcome::Hits(r.response.results.iter().filter_map(|m| hit(&m.url, &m.title, &m.desc)).collect())
}

#[derive(Deserialize)]
struct MarginaliaResp {
    #[serde(default)]
    results: Vec<MarginaliaHit>,
}
#[derive(Deserialize)]
struct MarginaliaHit {
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
}

fn parse_marginalia(status: u16, body: &[u8]) -> Outcome {
    match status {
        200 => {}
        // The shared `public` key answers a plain-text 429 ("QPM Limit
        // Exceeded") whenever too many people use it; the old API used 503.
        429 | 503 => return Outcome::Busy("shared key busy; a free key by email avoids this".into()),
        s => return http_failure(s),
    }
    let Ok(r) = serde_json::from_slice::<MarginaliaResp>(body) else { return unreadable() };
    Outcome::Hits(r.results.iter().filter_map(|m| hit(&m.url, &m.title, &m.description)).collect())
}

#[derive(Deserialize)]
struct MwmblResp {
    #[serde(default)]
    results: Vec<MwmblHit>,
}
#[derive(Deserialize)]
struct MwmblHit {
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    content: String,
}

fn parse_mwmbl(q: &Query, status: u16, body: &[u8]) -> Outcome {
    match status {
        200 => {}
        // Over the monthly quota (keyless 1,000, free key 2,000).
        429 => return Outcome::Spent("monthly quota used up".into()),
        s => return http_failure(s),
    }
    let Ok(r) = serde_json::from_slice::<MwmblResp>(body) else { return unreadable() };
    let start = (q.page.max(1) as usize - 1) * MWMBL_SLICE;
    Outcome::Hits(
        r.results.iter().skip(start).take(MWMBL_SLICE).filter_map(|m| hit(&m.url, &m.title, &m.content)).collect(),
    )
}

#[derive(Deserialize)]
struct WikiResp {
    query: Option<WikiQuery>,
}
#[derive(Deserialize)]
struct WikiQuery {
    #[serde(default)]
    search: Vec<WikiHit>,
}
#[derive(Deserialize)]
struct WikiHit {
    title: String,
    #[serde(default)]
    snippet: String,
}

fn parse_wikipedia(q: &Query, status: u16, body: &[u8]) -> Outcome {
    if status != 200 {
        return http_failure(status);
    }
    let Ok(r) = serde_json::from_slice::<WikiResp>(body) else { return unreadable() };
    // Links always go to the real Wikipedia, whatever base was asked.
    let Ok(wiki) = Url::parse(&format!("https://{}.wikipedia.org/wiki/", q.wiki_lang())) else {
        return unreadable();
    };
    let hits = r
        .query
        .map(|w| w.search)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|w| {
            let mut page = wiki.clone();
            page.path_segments_mut().ok()?.pop_if_empty().push(&w.title.replace(' ', "_"));
            hit(page.as_str(), &w.title, &w.snippet)
        })
        .collect();
    Outcome::Hits(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(page: u32) -> Query<'static> {
        Query { text: "rust programming language", region: "all", safe: SafeSearch::Moderate, page }
    }

    fn hits(o: Outcome) -> Vec<Hit> {
        match o {
            Outcome::Hits(h) => h,
            other => panic!("expected hits, got {other:?}"),
        }
    }

    fn param(r: &HttpRequest, name: &str) -> Option<String> {
        Url::parse(&r.url).unwrap().query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned())
    }

    #[test]
    fn slugs_round_trip() {
        for k in Kind::ALL {
            assert_eq!(Kind::from_slug(k.slug()), Some(k));
        }
        assert_eq!(Kind::from_slug("google"), None);
    }

    #[test]
    fn brave_request_maps_region_safe_search_and_paging() {
        let nl = Query { region: "nl-nl", safe: SafeSearch::Strict, page: 3, ..q(1) };
        let r = request(Kind::Brave, &nl, Some("k1"), Kind::Brave.default_base()).unwrap();
        assert!(r.url.starts_with("https://api.search.brave.com/res/v1/web/search?"));
        assert!(r.headers.contains(&("x-subscription-token", "k1".into())));
        assert_eq!(param(&r, "q").as_deref(), Some("rust programming language"));
        assert_eq!(param(&r, "country").as_deref(), Some("NL"));
        assert_eq!(param(&r, "search_lang").as_deref(), Some("nl"));
        assert_eq!(param(&r, "safesearch").as_deref(), Some("strict"));
        assert_eq!(param(&r, "offset").as_deref(), Some("2"));
        assert_eq!(param(&r, "text_decorations").as_deref(), Some("false"));

        let ie = Query { region: "ie-en", ..q(1) };
        let r = request(Kind::Brave, &ie, Some("k"), "http://x").unwrap();
        assert_eq!(param(&r, "country").as_deref(), Some("ALL"), "Ireland is not a Brave country");
        let no = Query { region: "no-no", ..q(1) };
        assert_eq!(
            param(&request(Kind::Brave, &no, Some("k"), "http://x").unwrap(), "search_lang").as_deref(),
            Some("nb")
        );
        let br = Query { region: "br-pt", ..q(1) };
        assert_eq!(
            param(&request(Kind::Brave, &br, Some("k"), "http://x").unwrap(), "search_lang").as_deref(),
            Some("pt-br")
        );

        assert!(request(Kind::Brave, &q(1), None, "http://x").is_none(), "no key, no request");
        assert!(request(Kind::Brave, &q(11), Some("k"), "http://x").is_none(), "Brave pages end at 10");
    }

    #[test]
    fn other_requests() {
        let r = request(Kind::Mojeek, &Query { region: "gb-en", page: 2, ..q(1) }, Some("mk"), "http://x").unwrap();
        assert_eq!(param(&r, "api_key").as_deref(), Some("mk"));
        assert_eq!(param(&r, "s").as_deref(), Some("11"), "1-based start");
        assert_eq!(param(&r, "fmt").as_deref(), Some("json"));
        assert_eq!((param(&r, "lb").as_deref(), param(&r, "rb").as_deref()), (Some("EN"), Some("GB")));
        assert!(request(Kind::Mojeek, &q(1), None, "http://x").is_none());

        let r = request(Kind::Marginalia, &q(1), None, Kind::Marginalia.default_base()).unwrap();
        assert!(r.url.starts_with("https://api2.marginalia-search.com/search?query=rust"));
        assert!(r.headers.contains(&("api-key", "public".into())), "falls back to the shared key");
        let r = request(Kind::Marginalia, &q(1), Some("mine"), "http://x").unwrap();
        assert!(r.headers.contains(&("api-key", "mine".into())));

        let r = request(Kind::Mwmbl, &q(1), None, Kind::Mwmbl.default_base()).unwrap();
        assert_eq!(r.url, "https://api.mwmbl.org/api/v2/search/?q=rust+programming+language");
        assert!(request(Kind::Mwmbl, &q(6), None, "http://x").is_none());

        let de = Query { region: "de-de", page: 2, ..q(1) };
        let r = request(Kind::Wikipedia, &de, None, Kind::Wikipedia.default_base()).unwrap();
        assert!(r.url.starts_with("https://de.wikipedia.org/w/api.php?action=query&list=search"), "{}", r.url);
        assert_eq!(param(&r, "sroffset").as_deref(), Some("5"));
        let r = request(Kind::Wikipedia, &de, None, "http://127.0.0.1:9/").unwrap();
        assert!(r.url.starts_with("http://127.0.0.1:9/w/api.php?"), "test bases have no language: {}", r.url);
        assert!(request(Kind::Wikipedia, &q(4), None, "http://x").is_none());
        assert!(request(Kind::Wikipedia, &q(0), None, "http://x").is_none());
    }

    #[test]
    fn scraped_requests_look_like_a_browser_and_page_as_they_can() {
        let nl = Query { text: "fiets", region: "nl-nl", safe: SafeSearch::Strict, page: 2 };
        let b = request(Kind::Bing, &nl, None, Kind::Bing.default_base()).unwrap();
        assert!(b.url.starts_with("https://www.bing.com/search?"));
        assert_eq!(param(&b, "first").as_deref(), Some("11"));
        assert_eq!(param(&b, "cc").as_deref(), Some("NL"));
        assert_eq!(param(&b, "setlang").as_deref(), Some("nl"));
        assert_eq!(param(&b, "adlt").as_deref(), Some("strict"));
        let ua = b.headers.iter().find(|(n, _)| *n == "user-agent").map(|(_, v)| v.as_str());
        assert_eq!(ua, Some(scraped::BROWSER_UA));
        assert!(b.headers.iter().any(|(n, v)| *n == "accept-language" && v.starts_with("nl-NL")));
        // DuckDuckGo: page 1 only, by GET.
        assert!(request(Kind::DuckDuckGo, &nl, None, Kind::DuckDuckGo.default_base()).is_none());
        let d = request(Kind::DuckDuckGo, &Query { page: 1, ..nl }, None, Kind::DuckDuckGo.default_base()).unwrap();
        assert!(d.url.starts_with("https://html.duckduckgo.com/html/?"));
        assert_eq!(param(&d, "kl").as_deref(), Some("nl-nl"));
        assert_eq!(param(&d, "kp").as_deref(), Some("1"));
        // API providers keep their honest client User-Agent.
        let w = request(Kind::Wikipedia, &q(1), None, "https://{lang}.wikipedia.org").unwrap();
        assert!(w.headers.iter().all(|(n, _)| *n != "user-agent"));
        assert_eq!(Kind::Bing.class(), Class::Scraped);
        assert_eq!(Kind::DuckDuckGo.key_rule(), KeyRule::NotUsed);
    }

    #[test]
    fn wikipedia_fixture_recorded_2026_12_18() {
        let h = hits(parse(Kind::Wikipedia, &q(1), 200, include_bytes!("../fixtures/wikipedia.json")));
        assert_eq!(h.len(), 10);
        assert_eq!(h[0].title, "Rust (programming language)");
        assert_eq!(h[0].url.as_str(), "https://en.wikipedia.org/wiki/Rust_(programming_language)");
        assert!(h[0].snippet.starts_with("Rust is a general-purpose programming language"), "{}", h[0].snippet);
        assert!(h.iter().all(|x| !x.snippet.contains('<')), "markup stripped");
        let nl = Query { region: "nl-nl", ..q(1) };
        let h = hits(parse(Kind::Wikipedia, &nl, 200, include_bytes!("../fixtures/wikipedia.json")));
        assert!(h[0].url.as_str().starts_with("https://nl.wikipedia.org/wiki/"));
    }

    #[test]
    fn mwmbl_fixture_recorded_2026_12_18_is_sliced_into_pages() {
        let body = include_bytes!("../fixtures/mwmbl.json");
        let p1 = hits(parse(Kind::Mwmbl, &q(1), 200, body));
        assert_eq!(p1.len(), 20);
        assert_eq!(p1[0].url.as_str(), "http://blog.rust-lang.org/");
        assert_eq!(p1[0].title, "The Rust Programming Language Blog");
        assert!(p1.iter().all(|h| !h.url.as_str().contains('"')), "stray quotes cleaned");
        let p2 = hits(parse(Kind::Mwmbl, &q(2), 200, body));
        assert_eq!(p2.len(), 20);
        assert_ne!(p1[0].url, p2[0].url);
        assert!(hits(parse(Kind::Mwmbl, &q(5), 200, body)).len() < 20, "95 results run out on page 5");
        assert_eq!(parse(Kind::Mwmbl, &q(1), 429, b"{}"), Outcome::Spent("monthly quota used up".into()));
    }

    #[test]
    fn marginalia_built_from_the_documented_fields() {
        let body = br#"{"query":"rust","license":"CC-BY-NC-SA 4.0","results":[
            {"url":"https://www.rust-lang.org/","title":"Rust Programming Language","description":"A language empowering everyone."},
            {"url":"javascript:alert(1)","title":"bad","description":""},
            {"url":"https://blog.example.org/rust?utm_source=marginalia","title":"","description":"No title here"}]}"#;
        let h = hits(parse(Kind::Marginalia, &q(1), 200, body));
        assert_eq!(h.len(), 2, "the javascript: link is dropped");
        assert_eq!(h[1].url.as_str(), "https://blog.example.org/rust");
        assert_eq!(h[1].title, "blog.example.org", "empty titles fall back to the host");
        let busy = parse(Kind::Marginalia, &q(1), 429, include_bytes!("../fixtures/marginalia_429.txt"));
        assert!(matches!(busy, Outcome::Busy(_)), "{busy:?}");
    }

    #[test]
    fn brave_built_from_the_documented_shape() {
        let body = br#"{"type":"search","query":{"original":"rust","more_results_available":true},
          "web":{"type":"search","results":[
            {"title":"Rust Programming Language","url":"https://www.rust-lang.org/","description":"A language <strong>empowering</strong> everyone.",
             "age":"3 days ago","page_age":"2026-12-15T10:00:00","extra_snippets":["Fast.","Reliable.",""],
             "meta_url":{"scheme":"https","netloc":"rust-lang.org","hostname":"www.rust-lang.org","favicon":"https://imgs.search.brave.com/x","path":""},
             "profile":{"name":"Rust","url":"https://www.rust-lang.org/","long_name":"rust-lang.org","img":"https://imgs.search.brave.com/y"},
             "type":"search_result","subtype":"generic","family_friendly":true,"language":"en"}]}}"#;
        let h = hits(parse(Kind::Brave, &q(1), 200, body));
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].snippet, "A language empowering everyone.");
        assert_eq!(h[0].extra, vec!["Fast.", "Reliable."]);
        assert_eq!(h[0].age.as_deref(), Some("3 days ago"));
        assert_eq!(hits(parse(Kind::Brave, &q(1), 200, br#"{"type":"search"}"#)), vec![], "no web section");

        let err = |code: &str| {
            format!(r#"{{"type":"ErrorResponse","error":{{"id":"x","status":429,"code":"{code}","detail":"d"}}}}"#)
        };
        assert_eq!(parse(Kind::Brave, &q(1), 429, err("QUOTA_LIMITED").as_bytes()), Outcome::Spent("d".into()));
        assert_eq!(parse(Kind::Brave, &q(1), 402, err("CREDIT_EXHAUSTED").as_bytes()), Outcome::Spent("d".into()));
        assert_eq!(parse(Kind::Brave, &q(1), 429, err("RATE_LIMITED").as_bytes()), Outcome::Busy("d".into()));
        assert!(
            matches!(parse(Kind::Brave, &q(1), 422, err("SUBSCRIPTION_TOKEN_INVALID").as_bytes()), Outcome::Failed(m) if m.contains("key refused"))
        );
        assert!(matches!(parse(Kind::Brave, &q(1), 502, b"<html>"), Outcome::Failed(_)));
        assert_eq!(parse(Kind::Brave, &q(1), 200, b"<html>"), Outcome::Failed("unreadable response".into()));
    }

    #[test]
    fn mojeek_built_from_the_documented_shape() {
        let body =
            br#"{"response":{"status":"OK","head":{"query":"rust","start":0,"return":2,"exact":true,"results":2},
          "results":[{"url":"https://www.rust-lang.org/","title":"Rust","desc":"A language.","score":1.2},
                     {"url":"https://doc.rust-lang.org/book/","title":"The Book","desc":"Learn Rust.","score":0.9}]}}"#;
        let h = hits(parse(Kind::Mojeek, &q(1), 200, body));
        assert_eq!(h.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["Rust", "The Book"]);
        let limit = br#"{"response":{"status":"ERROR: Daily Limit Reached"}}"#;
        assert_eq!(parse(Kind::Mojeek, &q(1), 200, limit), Outcome::Busy("Daily Limit Reached".into()));
        let key = br#"{"response":{"status":"ERROR: Invalid API key"}}"#;
        assert_eq!(parse(Kind::Mojeek, &q(1), 200, key), Outcome::Failed("Invalid API key".into()));
    }
}
