//! The home page, the results page and the OpenSearch description.

use std::net::IpAddr;
use std::sync::Arc;
use std::time::Instant;

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use slopsearch_core::ai::{self, Source};
use slopsearch_core::merge::Merged;
use slopsearch_core::rules::{self, Rules};
use slopsearch_core::{bangs, instant, links, query};

use super::answer::AiCard;
use super::panel::{self, StatsPanel};
use super::privacy::Privacy;
use super::session::Viewer;
use super::{Chrome, ClientAddr, html, is_htmx, json};
use crate::engine::{Page as EnginePage, SearchQuery};
use crate::error::{WebError, escape};
use crate::icons::Icons;
use crate::infobox::{Candidate, Summary};
use crate::{Access, AppState};

type Page = Result<Response, WebError>;

#[derive(Template)]
#[template(path = "home.html")]
struct HomePage {
    chrome: Chrome,
    query: String,
    autofocus: bool,
    privacy: Option<Privacy>,
}

pub async fn home(State(st): State<AppState>, v: Viewer) -> Page {
    html(HomePage {
        privacy: Privacy::card(&st, &v),
        chrome: Chrome::of(&v, &st),
        query: String::new(),
        autofocus: true,
    })
}

/// One result as the page shows it.
pub struct ResultView {
    url: String,
    host: String,
    crumbs: Vec<String>,
    title: String,
    snippet: String,
    age: Option<String>,
    sources: Vec<&'static str>,
    /// The `/icon/<host>` name when site icons are on.
    icon: Option<String>,
    /// The domain a site rule would be kept under (`www.` dropped).
    site: Option<String>,
}

/// The infobox beside the results: ready, or loaded after the page.
pub enum InfoboxView {
    Ready(std::sync::Arc<Summary>),
    /// `/infobox?...` query string, already encoded.
    Later(String),
}

pub struct Problem {
    name: &'static str,
    what: &'static str,
}

/// What the results area says when it has no results.
#[derive(PartialEq, Eq)]
enum Shape {
    Results,
    NoneEnabled,
    NoResults,
    NoAnswer,
    Limited,
}

#[derive(Template)]
#[template(path = "search.html")]
struct ResultsPage {
    chrome: Chrome,
    query: String,
    /// Never on the results page: on a phone it would pop the keyboard
    /// over the results.
    autofocus: bool,
    shape: Shape,
    list: ResultList,
    privacy: Option<Privacy>,
    /// The AI answer card, or (not triggered) the Ask button's query.
    ai_card: Option<AiCard>,
    ask: Option<String>,
    instant: Option<instant::Answer>,
    infobox: Option<InfoboxView>,
    /// The search stats line and panel (M8), unless the person hid it.
    stats: Option<StatsPanel>,
}

/// The list and its "More results" button: the whole page shows it, and a
/// "More results" click gets only this.
#[derive(Template)]
#[template(path = "results_list.html")]
struct ResultList {
    results: Vec<ResultView>,
    problems: Vec<Problem>,
    new_tab: bool,
    /// `q=...` for the next page's link, already encoded.
    query_param: String,
    next_page: Option<u32>,
    /// The "Not every source answered" line: only when the stats panel,
    /// which says the same and more, is hidden.
    show_problems: bool,
}

#[derive(Deserialize)]
pub struct SearchParams {
    q: Option<String>,
    p: Option<u32>,
    /// The Ask button: answer even when the trigger would not.
    ask: Option<u8>,
    /// `json`, and the SearXNG parameters that go with it (decision 13).
    format: Option<String>,
    pageno: Option<String>,
    safesearch: Option<String>,
    language: Option<String>,
    categories: Option<String>,
}

/// From the cache, or from the providers; whether it was cached comes
/// along. None: an anonymous visitor on an open instance is out of tokens
/// for searches that leave the server (decision 11); cached ones are free.
async fn find(st: &AppState, v: &Viewer, addr: Option<IpAddr>, sq: SearchQuery) -> Option<(Arc<EnginePage>, bool)> {
    let key = st.engine.cache_key(&sq);
    if let Some(p) = st.engine.cached(&key).await {
        st.stats.search_cached();
        return Some((p, true));
    }
    if st.access == Access::Open && v.user.is_none() && !st.searches.allow(addr, Instant::now()) {
        return None;
    }
    Some((st.engine.search(key, sq).await, false))
}

/// The same search for a program: no bangs, no AI answer, no page extras.
async fn json_results(st: &AppState, v: &Viewer, addr: Option<IpAddr>, sp: &SearchParams) -> Response {
    let Some(text) = sp.q.as_deref().and_then(query::normalize) else {
        return json::problem(StatusCode::BAD_REQUEST, "no query");
    };
    if json::nothing_for(sp.categories.as_deref()) {
        return json::results(&text, &[], None);
    }
    if !st.engine.has_providers() {
        return json::problem(StatusCode::SERVICE_UNAVAILABLE, "no search sources are turned on");
    }
    let sq = SearchQuery {
        text: text.clone(),
        region: json::region(sp.language.as_deref()).unwrap_or_else(|| v.prefs.region.clone()),
        safe: json::safe_search(sp.safesearch.as_deref()).unwrap_or(v.prefs.safe_search),
        page: sp.pageno.as_deref().and_then(|p| p.parse().ok()).unwrap_or(1).clamp(1, 10),
    };
    let Some((found, _)) = find(st, v, addr, sq).await else {
        return json::problem(StatusCode::TOO_MANY_REQUESTS, "too many searches, try again in a minute");
    };
    let shown = rules::apply(&found.results, &st.sites.rules(), &v.prefs.sites);
    json::results(&text, &shown, Some(&found))
}

pub async fn results(
    State(st): State<AppState>,
    v: Viewer,
    ClientAddr(addr): ClientAddr,
    headers: HeaderMap,
    Query(sp): Query<SearchParams>,
) -> Page {
    let began = Instant::now();
    if sp.format.as_deref() == Some("json") {
        return Ok(json_results(&st, &v, addr, &sp).await);
    }
    let Some(text) = sp.q.as_deref().and_then(query::normalize) else {
        return Ok(Redirect::to("/").into_response());
    };
    let lang = v.prefs.region.split_once('-').map_or("en", |(_, l)| l).to_string();
    // Bangs leave at once: no provider, no cache, no AI (M6 plan step 1).
    if let Some((trigger, words)) = bangs::parse(&text)
        && let Some(bang) = st.sites.bang(&trigger)
        && let Some(target) = bangs::target(&bang, &words, &lang)
    {
        return Ok(bang_redirect(&target, is_htmx(&headers)));
    }
    let page = sp.p.unwrap_or(1).clamp(1, 10);
    let sq = SearchQuery { text: text.clone(), region: v.prefs.region.clone(), safe: v.prefs.safe_search, page };
    let new_tab = v.prefs.new_tab;
    let query_param = url::form_urlencoded::Serializer::new(String::new()).append_pair("q", &text).finish();
    let chrome = Chrome::of(&v, &st);
    let instant = (page == 1).then(|| instant::answer(&text, instant::decimal_comma(&lang))).flatten();
    let more_click = is_htmx(&headers)
        && headers.get("hx-target").and_then(|h| h.to_str().ok()).is_some_and(|t| t.starts_with("more-"));

    let empty_list = || ResultList {
        results: Vec::new(),
        problems: Vec::new(),
        new_tab,
        query_param: query_param.clone(),
        next_page: None,
        show_problems: false,
    };
    if !st.engine.has_providers() {
        return html(ResultsPage {
            chrome,
            query: text,
            autofocus: false,
            shape: Shape::NoneEnabled,
            list: empty_list(),
            privacy: None,
            ai_card: None,
            ask: None,
            instant,
            infobox: None,
            stats: None,
        });
    }

    let Some((found, from_cache)) = find(&st, &v, addr, sq).await else {
        let mut r = html(ResultsPage {
            chrome,
            query: text,
            autofocus: false,
            shape: Shape::Limited,
            list: empty_list(),
            privacy: None,
            ai_card: None,
            ask: None,
            instant,
            infobox: None,
            stats: None,
        })?;
        // HTMX does not swap a 4xx: boosted navigations get the same page
        // with a 200.
        if !is_htmx(&headers) {
            *r.status_mut() = StatusCode::TOO_MANY_REQUESTS;
        }
        return Ok(r);
    };

    // Site rules apply after the shared cache: the instance's for everyone
    // (and for the AI answer, whose cache is shared too), then the person's.
    let instance = st.sites.rules();
    let for_everyone = rules::apply(&found.results, &instance, &Rules::new());
    let shown = if v.prefs.sites.is_empty() {
        for_everyone.clone()
    } else {
        rules::apply(&found.results, &instance, &v.prefs.sites)
    };
    let icons = st.icons.enabled().then_some(&*st.icons);
    let mut list = list_of(&found, &shown, new_tab, query_param, page, icons);
    list.show_problems = v.prefs.hide_stats;
    if more_click {
        return html(list);
    }
    let shape = if !list.results.is_empty() {
        Shape::Results
    } else if found.statuses.iter().any(|(_, s)| matches!(s, crate::engine::Status::Answered { .. })) {
        Shape::NoResults
    } else {
        Shape::NoAnswer
    };
    let privacy = Privacy::card(&st, &v);
    // The AI answer: first page only, grounded on what this page shows.
    let (mut ai_card, mut ask) = (None, None);
    if shape == Shape::Results
        && page == 1
        && let Some(model) = st.answers.resolve(&v.prefs.model)
    {
        // An instant answer already answers: the AI waits for the Ask button.
        if sp.ask.is_some() || (instant.is_none() && ai::triggered(&text, v.prefs.ai)) {
            let sources = sources_of(&for_everyone);
            let label = model.model.clone();
            let key = st.answers.prepare(&text, &v.prefs.region, model, sources);
            ai_card = Some(AiCard { stream: format!("/answer/{key}"), model: label, key });
        } else {
            ask = Some(list.query_param.clone());
        }
    }
    let infobox = if shape == Shape::Results && page == 1 { infobox_of(&st, &shown, &text).await } else { None };
    let stats = (!v.prefs.hide_stats).then(|| {
        panel::panel(
            &found,
            from_cache,
            began.elapsed().as_millis() as u64,
            v.prefs.stats_open,
            chrome.admin,
            jiff::Timestamp::now(),
        )
    });
    let mut resp = html(ResultsPage {
        chrome,
        query: text,
        autofocus: false,
        shape,
        list,
        privacy,
        ai_card,
        ask,
        instant,
        infobox,
        stats,
    })?;
    // For browser developer tools: the search (fresh only) and all server time.
    let timing = if from_cache {
        format!("server;dur={}", began.elapsed().as_millis())
    } else {
        format!("search;desc=\"providers and merge\";dur={}, server;dur={}", found.took_ms, began.elapsed().as_millis())
    };
    if let Ok(h) = axum::http::HeaderValue::from_str(&timing) {
        resp.headers_mut().insert("server-timing", h);
    }
    Ok(resp)
}

/// A 303 to the bang's site; boosted (HTMX) requests get `HX-Redirect`,
/// since an XHR cannot follow a redirect to another site.
fn bang_redirect(target: &str, htmx: bool) -> Response {
    let mut r = if htmx {
        let mut r = StatusCode::OK.into_response();
        if let Ok(v) = axum::http::HeaderValue::from_str(target) {
            r.headers_mut().insert("hx-redirect", v);
        }
        r
    } else {
        Redirect::to(target).into_response()
    };
    let h = r.headers_mut();
    h.insert(axum::http::header::REFERRER_POLICY, axum::http::HeaderValue::from_static("no-referrer"));
    h.insert(CACHE_CONTROL, axum::http::HeaderValue::from_static("no-store"));
    r
}

/// The infobox for this page: from the cache at once, or left for the
/// page to load (never delays the results).
async fn infobox_of(st: &AppState, shown: &[Merged], text: &str) -> Option<InfoboxView> {
    let c = crate::infobox::candidate(shown, text)?;
    st.engine.wikipedia()?;
    st.infobox.allow(&c);
    match st.infobox.cached(&c).await {
        Some(Some(s)) => Some(InfoboxView::Ready(s)),
        Some(None) => None,
        None => Some(InfoboxView::Later(
            url::form_urlencoded::Serializer::new(String::new())
                .append_pair("l", &c.lang)
                .append_pair("t", &c.title)
                .finish(),
        )),
    }
}

#[derive(Template)]
#[template(path = "infobox.html")]
struct InfoboxFragment {
    summary: std::sync::Arc<Summary>,
}

#[derive(Deserialize)]
pub struct InfoboxParams {
    l: String,
    t: String,
}

/// `/infobox?l=en&t=Title`: only for articles a results page just named;
/// an empty answer removes the placeholder.
pub async fn infobox(State(st): State<AppState>, _v: Viewer, Query(p): Query<InfoboxParams>) -> Page {
    if !crate::infobox::valid_lang(&p.l) || p.t.is_empty() || p.t.len() > 250 {
        return Ok(StatusCode::OK.into_response());
    }
    let c = Candidate { lang: p.l, title: p.t };
    let Some((http, base)) = st.engine.wikipedia() else { return Ok(StatusCode::OK.into_response()) };
    match st.infobox.get(&c, http, base).await {
        Some(summary) => html(InfoboxFragment { summary }),
        None => Ok(StatusCode::OK.into_response()),
    }
}

/// The top results as the answer's numbered sources.
fn sources_of(results: &[Merged]) -> Vec<Source> {
    results
        .iter()
        .take(ai::SOURCES)
        .map(|m| {
            let mut snippet = m.snippet.clone();
            for x in &m.extra {
                if snippet.len() > 600 {
                    break;
                }
                snippet.push(' ');
                snippet.push_str(x);
            }
            Source { url: m.url.to_string(), title: m.title.clone(), snippet }
        })
        .collect()
}

fn list_of(
    p: &EnginePage,
    shown: &[Merged],
    new_tab: bool,
    query_param: String,
    page: u32,
    icons: Option<&Icons>,
) -> ResultList {
    let results = shown
        .iter()
        .map(|m| {
            let (host, crumbs) = links::crumbs(&m.url);
            let icon = icons.and_then(|i| i.allow(m.url.host_str().unwrap_or_default()));
            ResultView {
                icon,
                site: m.url.host_str().and_then(rules::rule_domain),
                url: m.url.to_string(),
                host,
                crumbs,
                title: m.title.clone(),
                snippet: m.snippet.clone(),
                age: m.age.clone(),
                sources: m.sources.iter().map(|k| k.name()).collect(),
            }
        })
        .collect();
    let problems =
        p.statuses.iter().filter_map(|(k, s)| s.problem().map(|what| Problem { name: k.name(), what })).collect();
    ResultList { results, problems, new_tab, query_param, next_page: p.more.then_some(page + 1), show_problems: true }
}

/// A site icon (see `icons`): 404 unless icons are on and the host was on a
/// results page in the last hour.
pub async fn icon(State(st): State<AppState>, _v: Viewer, Path(host): Path<String>) -> Response {
    match st.icons.get(&host).await {
        Some(i) => ([(CONTENT_TYPE, i.content_type), (CACHE_CONTROL, "public, max-age=604800")], i.bytes.clone())
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Lets browsers add slopsearch as a search engine (linked from every page's
/// head). Public on a closed instance too: it names nothing but the URL.
pub async fn opensearch(State(st): State<AppState>, headers: HeaderMap) -> Response {
    let base = escape(&st.public_base(&headers));
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<OpenSearchDescription xmlns="http://a9.com/-/spec/opensearch/1.1/" xmlns:moz="http://www.mozilla.org/2006/browser/search/">
  <ShortName>slopsearch</ShortName>
  <Description>Private metasearch with AI answers</Description>
  <InputEncoding>UTF-8</InputEncoding>
  <Image width="16" height="16" type="image/svg+xml">{base}/favicon.svg</Image>
  <Url type="text/html" method="get" template="{base}/search?q={{searchTerms}}"/>
  <moz:SearchForm>{base}/</moz:SearchForm>
</OpenSearchDescription>
"#
    );
    ([(CONTENT_TYPE, "application/opensearchdescription+xml; charset=utf-8")], body).into_response()
}
