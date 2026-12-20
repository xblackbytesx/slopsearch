//! The infobox (M6 plan step 4, text only): a Wikipedia article summary
//! beside the results when a top result is the article the query names.
//! Fetched with the Wikipedia provider's own client (its proxy, its honest
//! User-Agent), only for titles a results page just showed, cached a day.

use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use slopsearch_core::merge::Merged;
use slopsearch_core::text;
use url::Url;

const TTL: Duration = Duration::from_secs(24 * 60 * 60);
const SEEN_TTL: Duration = Duration::from_secs(60 * 60);
const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_BODY: usize = 256 * 1024;
const EXTRACT_CHARS: usize = 600;

#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub title: String,
    pub description: Option<String>,
    pub extract: String,
    /// Always the real article, built here, never taken from the answer.
    pub url: String,
}

/// An article a results page named: its Wikipedia language and title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub lang: String,
    pub title: String,
}

impl Candidate {
    fn key(&self) -> String {
        format!("{}|{}", self.lang, self.title)
    }
}

pub struct Infobox {
    seen: moka::sync::Cache<String, ()>,
    cache: moka::future::Cache<String, Option<Arc<Summary>>>,
}

impl Default for Infobox {
    fn default() -> Self {
        Infobox {
            seen: moka::sync::Cache::builder().max_capacity(20_000).time_to_live(SEEN_TTL).build(),
            cache: moka::future::Cache::builder().max_capacity(10_000).time_to_live(TTL).build(),
        }
    }
}

pub fn valid_lang(l: &str) -> bool {
    (2..=12).contains(&l.len()) && l.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
}

fn norm(s: &str) -> String {
    let mut out = String::new();
    for w in s.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&w.to_lowercase());
    }
    out
}

fn strip_article(s: &str) -> &str {
    for a in ["the ", "de ", "het ", "een ", "a "] {
        if let Some(rest) = s.strip_prefix(a) {
            return rest;
        }
    }
    s
}

fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// The article the query names, if one of the top three results is it.
pub fn candidate(results: &[Merged], query: &str) -> Option<Candidate> {
    let q = norm(query);
    let q = strip_article(&q);
    if q.is_empty() {
        return None;
    }
    results.iter().take(3).find_map(|m| {
        let host = m.url.host_str()?;
        let lang = host.strip_suffix(".wikipedia.org")?;
        if !valid_lang(lang) || m.url.query().is_some() {
            return None;
        }
        let raw = m.url.path().strip_prefix("/wiki/")?;
        let title = percent_decode(raw)?.replace('_', " ");
        if title.contains(':') || title.is_empty() || title.len() > 250 {
            return None;
        }
        let t = norm(&title);
        // "Rust (programming language)" names "rust" too.
        let base = norm(title.split(" (").next().unwrap_or(&title));
        (strip_article(&t) == q || strip_article(&base) == q).then(|| Candidate { lang: lang.to_string(), title })
    })
}

#[derive(Deserialize)]
struct Resp {
    #[serde(rename = "type")]
    kind: String,
    title: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    extract: String,
}

impl Infobox {
    /// Remembers that a results page showed this article, so `/infobox`
    /// may fetch it (never an open fetcher of arbitrary titles).
    pub fn allow(&self, c: &Candidate) {
        self.seen.insert(c.key(), ());
    }

    pub fn allowed(&self, c: &Candidate) -> bool {
        self.seen.contains_key(&c.key())
    }

    /// Already fetched: `Some(None)` means "fetched, nothing to show".
    pub async fn cached(&self, c: &Candidate) -> Option<Option<Arc<Summary>>> {
        self.cache.get(&c.key()).await
    }

    /// The summary, fetched once a day per article (failures too).
    pub async fn get(&self, c: &Candidate, http: reqwest::Client, base: String) -> Option<Arc<Summary>> {
        if !self.allowed(c) {
            return None;
        }
        let c2 = c.clone();
        self.cache.get_with(c.key(), async move { fetch(&http, &base, &c2).await.map(Arc::new) }).await
    }
}

async fn fetch(http: &reqwest::Client, base: &str, c: &Candidate) -> Option<Summary> {
    let mut u = Url::parse(&base.replace("{lang}", &c.lang)).ok()?;
    let path_title = c.title.replace(' ', "_");
    u.path_segments_mut().ok()?.pop_if_empty().extend(["api", "rest_v1", "page", "summary", &path_title]);
    let resp =
        tokio::time::timeout(TIMEOUT, http.get(u).header("accept", "application/json").send()).await.ok()?.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let mut resp = resp;
    let mut body = Vec::new();
    while let Some(chunk) = tokio::time::timeout(TIMEOUT, resp.chunk()).await.ok()?.ok()? {
        if body.len() + chunk.len() > MAX_BODY {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    let r: Resp = serde_json::from_slice(&body).ok()?;
    if r.kind != "standard" {
        return None;
    }
    let extract = text::plain(&r.extract, EXTRACT_CHARS);
    if extract.is_empty() {
        return None;
    }
    let mut link = Url::parse(&format!("https://{}.wikipedia.org/wiki/", c.lang)).ok()?;
    link.path_segments_mut().ok()?.pop().push(&path_title);
    Some(Summary {
        title: text::plain(&r.title, 120),
        description: r.description.map(|d| text::plain(&d, 160)).filter(|d| !d.is_empty()),
        extract,
        url: link.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(url: &str) -> Merged {
        Merged {
            url: Url::parse(url).unwrap(),
            title: String::new(),
            snippet: String::new(),
            extra: Vec::new(),
            age: None,
            sources: Vec::new(),
            score: 0.0,
        }
    }

    #[test]
    fn candidates_name_the_query_from_the_top_three() {
        let r = vec![m("https://rust-lang.org/"), m("https://en.wikipedia.org/wiki/Rust_(programming_language)")];
        assert_eq!(candidate(&r, "Rust").unwrap().title, "Rust (programming language)");
        assert_eq!(candidate(&r, "rust language"), None);
        let nl = vec![m("https://nl.wikipedia.org/wiki/G%C3%B6del,_Escher,_Bach")];
        let c = candidate(&nl, "Gödel Escher Bach").unwrap();
        assert_eq!((c.lang.as_str(), c.title.as_str()), ("nl", "Gödel, Escher, Bach"));
        assert_eq!(
            candidate(&[m("https://en.wikipedia.org/wiki/The_Beatles")], "beatles").unwrap().title,
            "The Beatles"
        );
        // Not in the top three, special pages, other hosts.
        let deep = vec![
            m("https://a.org/"),
            m("https://b.org/"),
            m("https://c.org/"),
            m("https://en.wikipedia.org/wiki/Rust"),
        ];
        assert_eq!(candidate(&deep, "rust"), None);
        assert_eq!(candidate(&[m("https://en.wikipedia.org/wiki/Special:Search")], "special search"), None);
        assert_eq!(candidate(&[m("https://en.wikipedia.org.evil.test/wiki/Rust")], "rust"), None);
    }
}
