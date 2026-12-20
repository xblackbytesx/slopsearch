//! Scraped sources (AGENTS.md decision 3 and the M5 plan): DuckDuckGo's
//! HTML page and Bing, read like a browser would. Their tracker links are
//! decoded here, offline: the trackers are never contacted. A bot
//! challenge is reported as such and never solved.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use scraper::{ElementRef, Html, Selector};
use url::Url;

use crate::provider::{Hit, Outcome, hit};

/// One fixed, common browser User-Agent for every scraped request
/// (decision 5): Firefox ESR on Linux.
pub const BROWSER_UA: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";

/// What a browser in this region would send.
pub fn accept_language(region: Option<&(String, String)>) -> String {
    match region {
        Some((country, lang)) if lang != "en" => format!("{lang}-{country},{lang};q=0.9,en;q=0.5"),
        Some((country, _)) => format!("en-{country},en;q=0.9"),
        None => "en-US,en;q=0.9".into(),
    }
}

/// DuckDuckGo's `kl`: country then language, `uk` for Britain, `wt-wt`
/// for no region.
pub fn duckduckgo_region(region: Option<&(String, String)>) -> String {
    match region {
        Some((country, lang)) => {
            let c = country.to_ascii_lowercase();
            format!("{}-{lang}", if c == "gb" { "uk" } else { &c })
        }
        None => "wt-wt".into(),
    }
}

fn sel(s: &str) -> Selector {
    Selector::parse(s).expect("selector")
}

fn text_of(e: ElementRef) -> String {
    e.text().collect::<String>()
}

fn challenged(why: &str) -> Outcome {
    Outcome::Challenged(why.into())
}

/// The real address behind a DuckDuckGo result link
/// (`//duckduckgo.com/l/?uddg=<url>`); None for ads and anything else.
pub fn duckduckgo_link(href: &str) -> Option<String> {
    let full = if href.starts_with("//") { format!("https:{href}") } else { href.to_string() };
    let u = Url::parse(&full).ok()?;
    if u.host_str()? != "duckduckgo.com" || u.path() != "/l/" {
        return None;
    }
    u.query_pairs().find(|(k, _)| k == "uddg").map(|(_, v)| v.into_owned())
}

/// The real address behind a Bing result link (`/ck/a?...&u=a1<base64url>`);
/// a direct link to another site passes through. None for anything else.
pub fn bing_link(href: &str) -> Option<String> {
    let u = Url::parse(href).ok()?;
    let host = u.host_str()?;
    if !(host == "bing.com" || host.ends_with(".bing.com")) {
        return Some(href.to_string());
    }
    if u.path() != "/ck/a" {
        return None;
    }
    let packed = u.query_pairs().find(|(k, _)| k == "u").map(|(_, v)| v.into_owned())?;
    let b64 = packed.strip_prefix("a1")?;
    let bytes = URL_SAFE_NO_PAD.decode(b64.trim_end_matches('=')).ok()?;
    let target = String::from_utf8(bytes).ok()?;
    // Never a link back into Bing.
    let t = Url::parse(&target).ok()?;
    let th = t.host_str()?;
    (!(th == "bing.com" || th.ends_with(".bing.com"))).then_some(target)
}

pub fn parse_duckduckgo(status: u16, body: &[u8]) -> Outcome {
    let page = String::from_utf8_lossy(body);
    // 202 with an "anomaly" page is DuckDuckGo's bot check.
    if status == 202 || page.contains("anomaly-modal") || page.contains("anomaly.js") {
        return challenged("DuckDuckGo asked for a bot check");
    }
    match status {
        200 => {}
        403 | 429 => return challenged("DuckDuckGo refused the request"),
        s => return crate::provider::http_failure(s),
    }
    let doc = Html::parse_document(&page);
    let (result, title, snippet) = (sel("div.result"), sel("a.result__a"), sel(".result__snippet"));
    let mut hits: Vec<Hit> = Vec::new();
    let mut seen = 0;
    for r in doc.select(&result) {
        seen += 1;
        let class = r.value().attr("class").unwrap_or("");
        if class.contains("result--ad") {
            continue;
        }
        let Some(a) = r.select(&title).next() else { continue };
        let Some(url) = a.value().attr("href").and_then(duckduckgo_link) else { continue };
        let snip = r.select(&snippet).next().map(text_of).unwrap_or_default();
        if let Some(h) = hit(&url, &text_of(a), &snip) {
            hits.push(h);
        }
    }
    if seen == 0 && !page.contains("no-results") && !page.contains("No results.") {
        return Outcome::Failed("page layout not recognized".into());
    }
    Outcome::Hits(hits)
}

pub fn parse_bing(status: u16, body: &[u8]) -> Outcome {
    match status {
        200 => {}
        403 | 429 => return challenged("Bing refused the request"),
        s => return crate::provider::http_failure(s),
    }
    let page = String::from_utf8_lossy(body);
    let doc = Html::parse_document(&page);
    let (algo, link, snippet) =
        (sel("li.b_algo"), sel("h2 a"), sel(".b_caption p, p[class^=\"b_lineclamp\"], .b_algoSlug"));
    let mut hits: Vec<Hit> = Vec::new();
    let mut seen = 0;
    for r in doc.select(&algo) {
        seen += 1;
        let Some(a) = r.select(&link).next() else { continue };
        let Some(url) = a.value().attr("href").and_then(bing_link) else { continue };
        let snip = r.select(&snippet).next().map(text_of).unwrap_or_default();
        if let Some(h) = hit(&url, &text_of(a), &snip) {
            hits.push(h);
        }
    }
    if seen == 0 {
        let lower = page.to_ascii_lowercase();
        if lower.contains("captcha") || lower.contains("/challenge/verify") || lower.contains("turnstile") {
            return challenged("Bing asked for a bot check");
        }
        if !page.contains("b_no") {
            return Outcome::Failed("page layout not recognized".into());
        }
    }
    Outcome::Hits(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hits(o: Outcome) -> Vec<Hit> {
        match o {
            Outcome::Hits(h) => h,
            other => panic!("expected hits, got {other:?}"),
        }
    }

    #[test]
    fn duckduckgo_fixture_recorded_2026_12_19() {
        let h = hits(parse_duckduckgo(200, include_bytes!("../fixtures/duckduckgo.html")));
        assert_eq!(h.len(), 10);
        assert_eq!(h[0].url.as_str(), "https://en.wikipedia.org/wiki/Rust_(programming_language)");
        assert_eq!(h[0].title, "Rust (programming language) - Wikipedia");
        assert!(h[0].snippet.starts_with("Rust (programming language)"), "{}", h[0].snippet);
        assert!(h.iter().all(|x| x.url.host_str() != Some("duckduckgo.com")));
    }

    #[test]
    fn duckduckgo_challenge_is_reported_not_parsed() {
        let body = include_bytes!("../fixtures/duckduckgo_challenge.html");
        assert!(matches!(parse_duckduckgo(202, body), Outcome::Challenged(_)));
        // The same page with a 200 is still a challenge.
        assert!(matches!(parse_duckduckgo(200, body), Outcome::Challenged(_)));
        assert!(matches!(parse_duckduckgo(429, b""), Outcome::Challenged(_)));
    }

    #[test]
    fn duckduckgo_ads_empty_and_unknown_pages() {
        let ad = r#"<div class="result result--ad"><a class="result__a" href="https://duckduckgo.com/y.js?ad_domain=x.com">Ad</a></div>
            <div class="result"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2Fa%3Futm_source%3Dx&amp;rut=1">Real</a>
            <a class="result__snippet">Text</a></div>"#;
        let h = hits(parse_duckduckgo(200, ad.as_bytes()));
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].url.as_str(), "https://example.org/a");
        assert!(hits(parse_duckduckgo(200, br#"<div class="no-results">No results.</div>"#)).is_empty());
        assert!(matches!(parse_duckduckgo(200, b"<html>something else</html>"), Outcome::Failed(_)));
    }

    #[test]
    fn bing_fixture_recorded_2026_12_19() {
        let h = hits(parse_bing(200, include_bytes!("../fixtures/bing.html")));
        assert_eq!(h.len(), 10);
        assert_eq!(h[0].url.as_str(), "https://rust-lang.org/");
        assert_eq!(h[0].title, "Rust Programming Language");
        assert!(h[0].snippet.starts_with("Rust is blazingly fast"), "{}", h[0].snippet);
        assert!(h.iter().all(|x| !x.url.host_str().unwrap().ends_with("bing.com")));
    }

    #[test]
    fn bing_ads_challenge_and_unknown_pages() {
        let ad = r#"<ol><li class="b_ad"><h2><a href="https://www.bing.com/aclk?ld=x">Ad</a></h2></li>
            <li class="b_algo"><h2><a href="https://www.bing.com/ck/a?!&amp;&amp;p=1&amp;u=a1aHR0cHM6Ly9leGFtcGxlLm9yZy8&amp;ntb=1">Real</a></h2>
            <div class="b_caption"><p>Text</p></div></li></ol>"#;
        let h = hits(parse_bing(200, ad.as_bytes()));
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].url.as_str(), "https://example.org/");
        assert!(matches!(parse_bing(200, b"<div id=\"b_captcha\">Solve the captcha</div>"), Outcome::Challenged(_)));
        assert!(matches!(parse_bing(429, b""), Outcome::Challenged(_)));
        assert!(hits(parse_bing(200, br#"<li class="b_no">There are no results</li>"#)).is_empty());
        assert!(matches!(parse_bing(200, b"<html>something else</html>"), Outcome::Failed(_)));
    }

    #[test]
    fn tracker_links_decode_offline_or_not_at_all() {
        assert_eq!(
            duckduckgo_link("//duckduckgo.com/l/?uddg=https%3A%2F%2Fa.org%2F").as_deref(),
            Some("https://a.org/")
        );
        assert_eq!(duckduckgo_link("https://duckduckgo.com/y.js?ad_domain=a.org"), None);
        assert_eq!(duckduckgo_link("https://evil.example/l/?uddg=https%3A%2F%2Fa.org"), None);
        // a1 + base64url("https://a.org/x?y=1")
        let packed = format!("a1{}", URL_SAFE_NO_PAD.encode("https://a.org/x?y=1"));
        let href = format!("https://www.bing.com/ck/a?!&&p=abc&u={packed}&ntb=1");
        assert_eq!(bing_link(&href).as_deref(), Some("https://a.org/x?y=1"));
        assert_eq!(bing_link("https://www.bing.com/ck/a?u=zz"), None);
        let back = format!("https://www.bing.com/ck/a?u=a1{}", URL_SAFE_NO_PAD.encode("https://www.bing.com/news"));
        assert_eq!(bing_link(&back), None);
        assert_eq!(bing_link("https://www.bing.com/aclk?ld=1"), None);
        assert_eq!(bing_link("https://example.org/").as_deref(), Some("https://example.org/"));
    }

    #[test]
    fn regions_map_to_each_engine() {
        let nl = Some(("NL".to_string(), "nl".to_string()));
        let gb = Some(("GB".to_string(), "en".to_string()));
        assert_eq!(duckduckgo_region(nl.as_ref()), "nl-nl");
        assert_eq!(duckduckgo_region(gb.as_ref()), "uk-en");
        assert_eq!(duckduckgo_region(None), "wt-wt");
        assert_eq!(accept_language(nl.as_ref()), "nl-NL,nl;q=0.9,en;q=0.5");
        assert_eq!(accept_language(gb.as_ref()), "en-GB,en;q=0.9");
        assert_eq!(accept_language(None), "en-US,en;q=0.9");
    }
}
