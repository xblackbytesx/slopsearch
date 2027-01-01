//! `/search?format=json` in SearXNG's shape, so programs that know SearXNG
//! can search here unchanged (decision 13). `q`, `pageno`, `safesearch` and
//! a `language` with a country are used; the other parameters are accepted
//! and ignored.

use axum::http::header::CACHE_CONTROL;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{Value, json};
use slopsearch_core::merge::Merged;
use slopsearch_core::prefs::{SafeSearch, is_region};

use crate::engine::Page;

/// SearXNG categories slopsearch has nothing for (decision 12). Web results
/// in their place would cost provider budget and mislead the program.
const NOT_WEB: &[&str] = &["images", "videos", "music", "files", "map", "social media"];

#[derive(Serialize)]
struct Hit<'a> {
    url: &'a str,
    title: &'a str,
    content: &'a str,
    /// The source listed first; `engines` has every one.
    engine: &'a str,
    engines: Vec<&'static str>,
    score: f64,
    category: &'static str,
    /// Providers only say "2 days ago": no date to give.
    #[serde(rename = "publishedDate")]
    published_date: Option<&'a str>,
}

/// Whether the address asks for JSON, for callers without parsed parameters.
pub fn wanted(uri: &Uri) -> bool {
    uri.path() == "/search"
        && uri
            .query()
            .is_some_and(|q| url::form_urlencoded::parse(q.as_bytes()).any(|(k, v)| k == "format" && v == "json"))
}

/// Only categories without web results were asked for.
pub fn nothing_for(categories: Option<&str>) -> bool {
    let mut asked = categories.unwrap_or_default().split(',').map(str::trim).filter(|c| !c.is_empty()).peekable();
    asked.peek().is_some() && asked.all(|c| NOT_WEB.contains(&c.to_lowercase().as_str()))
}

/// `nl-NL` is our region `nl-nl`, `pt-BR` is `br-pt`. A language without a
/// country picks no region.
pub fn region(language: Option<&str>) -> Option<String> {
    let (lang, country) = language?.split_once(['-', '_'])?;
    let code = format!("{country}-{lang}").to_lowercase();
    is_region(&code).then_some(code)
}

pub fn safe_search(value: Option<&str>) -> Option<SafeSearch> {
    match value? {
        "0" => Some(SafeSearch::Off),
        "1" => Some(SafeSearch::Moderate),
        "2" => Some(SafeSearch::Strict),
        _ => None,
    }
}

pub fn problem(status: StatusCode, message: &str) -> Response {
    respond(status, json!({ "error": message }))
}

/// `page` is None when nothing was asked. Sources that did not answer are
/// named, so an empty list can be told from a failed search.
pub fn results(query: &str, shown: &[Merged], page: Option<&Page>) -> Response {
    let hits: Vec<Hit> = shown
        .iter()
        .map(|m| {
            let engines: Vec<_> = m.sources.iter().map(|k| k.slug()).collect();
            Hit {
                url: m.url.as_str(),
                title: &m.title,
                content: &m.snippet,
                engine: engines.first().copied().unwrap_or_default(),
                engines,
                score: m.score,
                category: "general",
                published_date: None,
            }
        })
        .collect();
    let unresponsive: Vec<(&str, &str)> = page
        .map(|p| p.statuses.iter().filter_map(|(k, s)| s.problem().map(|what| (k.slug(), what))).collect())
        .unwrap_or_default();
    respond(
        StatusCode::OK,
        json!({
            "query": query,
            "number_of_results": hits.len(),
            "results": hits,
            "answers": [],
            "corrections": [],
            "infoboxes": [],
            "suggestions": [],
            "unresponsive_engines": unresponsive,
        }),
    )
}

fn respond(status: StatusCode, body: Value) -> Response {
    (status, [(CACHE_CONTROL, "no-store")], axum::Json(body)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_become_regions_only_with_a_country() {
        assert_eq!(region(Some("nl-NL")).as_deref(), Some("nl-nl"));
        assert_eq!(region(Some("pt-BR")).as_deref(), Some("br-pt"));
        for none in [None, Some("en"), Some("all"), Some("auto"), Some("xx-YY"), Some("")] {
            assert_eq!(region(none), None, "{none:?}");
        }
    }

    #[test]
    fn only_purely_other_categories_have_nothing() {
        assert!(nothing_for(Some("images")) && nothing_for(Some("Images, videos")));
        for web in [None, Some(""), Some("general"), Some("news"), Some("images,general")] {
            assert!(!nothing_for(web), "{web:?}");
        }
    }

    #[test]
    fn json_is_wanted_only_by_search() {
        assert!(wanted(&"/search?q=a&format=json".parse().unwrap()));
        for no in ["/search?q=format%3Djson", "/search?q=a", "/search?q=a&format=html", "/settings?format=json"] {
            assert!(!wanted(&no.parse().unwrap()), "{no}");
        }
    }
}
