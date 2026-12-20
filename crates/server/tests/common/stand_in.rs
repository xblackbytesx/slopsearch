//! A stand-in for every provider (see `setup`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use slopsearch_server::Access;

use super::Db;

#[derive(Clone)]
pub enum Mode {
    Answer(String),
    Status(u16, String),
    Slow(Duration, String),
    Bytes(Vec<u8>),
}

#[derive(Default)]
struct Seen {
    calls: HashMap<String, usize>,
    headers: HashMap<String, HeaderMap>,
    /// The last request for this kind came in absolute form: through a proxy.
    via_proxy: HashMap<String, bool>,
}

/// What the stand-in AI server does with a chat request.
#[derive(Clone)]
pub enum AiMode {
    /// SSE `data:` payloads, the first after `first`, then one per `gap`.
    Stream {
        first: Duration,
        gap: Duration,
        lines: Vec<String>,
    },
    Status(u16, String),
}

impl Default for AiMode {
    fn default() -> Self {
        AiMode::Stream {
            first: Duration::ZERO,
            gap: Duration::ZERO,
            lines: answer_lines(&["Light scatters [1].", " Blue wins [2]."]),
        }
    }
}

/// An OpenAI-style stream: a role chunk, reasoning, the parts, a finish.
pub fn answer_lines(parts: &[&str]) -> Vec<String> {
    let mut v = vec![
        r#"{"choices":[{"delta":{"role":"assistant"}}]}"#.to_string(),
        r#"{"choices":[{"delta":{"reasoning_content":"Let me think."}}]}"#.to_string(),
    ];
    v.extend(parts.iter().map(|p| serde_json::json!({"choices": [{"delta": {"content": p}}]}).to_string()));
    v.push(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#.to_string());
    v.push("[DONE]".to_string());
    v
}

#[derive(Clone, Default)]
pub struct StandIn {
    modes: Arc<Mutex<HashMap<String, Mode>>>,
    seen: Arc<Mutex<Seen>>,
    ai: Arc<Mutex<AiMode>>,
    /// Every chat request body, in order.
    pub ai_requests: Arc<Mutex<Vec<serde_json::Value>>>,
    pub ai_auth: Arc<Mutex<Option<String>>>,
}

impl StandIn {
    pub fn set(&self, kind: &str, mode: Mode) {
        self.modes.lock().unwrap().insert(kind.into(), mode);
    }
    pub fn calls(&self, kind: &str) -> usize {
        self.seen.lock().unwrap().calls.get(kind).copied().unwrap_or(0)
    }
    pub fn header(&self, kind: &str, name: &str) -> Option<String> {
        let seen = self.seen.lock().unwrap();
        seen.headers.get(kind)?.get(name).and_then(|v| v.to_str().ok()).map(str::to_string)
    }
    pub fn set_ai(&self, mode: AiMode) {
        *self.ai.lock().unwrap() = mode;
    }
    pub fn ai_calls(&self) -> usize {
        self.ai_requests.lock().unwrap().len()
    }
    pub fn last_ai_request(&self) -> serde_json::Value {
        self.ai_requests.lock().unwrap().last().cloned().unwrap_or_default()
    }
    pub fn via_proxy(&self, kind: &str) -> bool {
        self.seen.lock().unwrap().via_proxy.get(kind).copied().unwrap_or(false)
    }
}

async fn answer(
    State(s): State<StandIn>,
    Path((kind, rest)): Path<(String, String)>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    // Wikipedia's article summaries are counted and answered apart from its
    // search (`wikisummary`); the last title asked is kept as its path.
    let kind = if kind == "wikipedia" && rest.starts_with("api/rest_v1/page/summary/") {
        s.seen.lock().unwrap().headers.insert("wikisummary-path".into(), {
            let mut h = HeaderMap::new();
            h.insert("x-path", rest.parse().unwrap());
            h
        });
        "wikisummary".to_string()
    } else {
        kind
    };
    {
        let mut seen = s.seen.lock().unwrap();
        *seen.calls.entry(kind.clone()).or_default() += 1;
        seen.headers.insert(kind.clone(), headers);
        seen.via_proxy.insert(kind.clone(), uri.scheme().is_some());
    }
    let mode = s.modes.lock().unwrap().get(&kind).cloned().unwrap_or(Mode::Status(500, String::new()));
    match mode {
        Mode::Answer(b) => (StatusCode::OK, b).into_response(),
        Mode::Status(c, b) => (StatusCode::from_u16(c).unwrap(), b).into_response(),
        Mode::Bytes(b) => (StatusCode::OK, b).into_response(),
        Mode::Slow(d, b) => {
            tokio::time::sleep(d).await;
            (StatusCode::OK, b).into_response()
        }
    }
}

async fn models() -> axum::Json<serde_json::Value> {
    axum::Json(serde_json::json!({"object": "list", "data": [{"id": "m-small"}, {"id": "m-big"}]}))
}

async fn chat(
    State(s): State<StandIn>,
    headers: HeaderMap,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> Response {
    s.ai_requests.lock().unwrap().push(body);
    *s.ai_auth.lock().unwrap() = headers.get("authorization").and_then(|v| v.to_str().ok()).map(str::to_string);
    let mode = s.ai.lock().unwrap().clone();
    match mode {
        AiMode::Status(c, b) => (StatusCode::from_u16(c).unwrap(), b).into_response(),
        AiMode::Stream { first, gap, lines } => {
            let stream = futures_util::stream::unfold((0usize, lines), move |(i, lines)| async move {
                let line = lines.get(i)?.clone();
                tokio::time::sleep(if i == 0 { first } else { gap }).await;
                Some((Ok::<_, std::convert::Infallible>(format!("data: {line}\n\n")), (i + 1, lines)))
            });
            ([("content-type", "text/event-stream")], axum::body::Body::from_stream(stream)).into_response()
        }
    }
}

/// The stand-in on a free port and a database whose providers (and site
/// icons, under `/icon-src/<host>`) point at it. Requests that arrive in
/// absolute form came through it acting as an HTTP proxy.
pub async fn setup(access: Access) -> Option<(Db, StandIn)> {
    let s = StandIn::default();
    let app = Router::new()
        .route("/ai/v1/models", axum::routing::get(models))
        .route("/ai/v1/chat/completions", axum::routing::post(chat))
        .route("/{kind}/{*rest}", axum::routing::get(answer))
        .with_state(s.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let db = Db::with_stand_in(access, &base).await?;
    // Sensible answers by default; tests change what they need.
    s.set("wikipedia", Mode::Answer(wiki(&["Rust (programming language)", "Rust"])));
    s.set(
        "mwmbl",
        Mode::Answer(mwmbl(&[
            (
                "https://www.rust-lang.org/?utm_source=mwmbl",
                "Rust Programming Language",
                "A language empowering everyone",
            ),
            ("https://doc.rust-lang.org/book/", "The Rust Book", ""),
        ])),
    );
    s.set(
        "marginalia",
        Mode::Answer(marginalia(&[(
            "https://rust-lang.org",
            "rust-lang.org",
            "Fast, reliable, productive <b>pick</b>",
        )])),
    );
    Some((db, s))
}

/// The stand-in's own address, for using it as a proxy.
pub fn address(db: &Db) -> String {
    db.stand_in.clone().unwrap()
}

/// A Wikipedia REST summary.
pub fn summary(title: &str, extract: &str) -> String {
    serde_json::json!({"type": "standard", "title": title, "description": "Programming language",
        "extract": extract, "content_urls": {"desktop": {"page": "https://evil.example/"}}})
    .to_string()
}

pub fn wiki(titles: &[&str]) -> String {
    let hits: Vec<_> = titles
        .iter()
        .map(|t| serde_json::json!({"title": t, "snippet": format!("About <span class=\"searchmatch\">{t}</span>")}))
        .collect();
    serde_json::json!({"batchcomplete": "", "query": {"search": hits}}).to_string()
}

pub fn mwmbl(hits: &[(&str, &str, &str)]) -> String {
    let r: Vec<_> = hits
        .iter()
        .map(|(u, t, c)| serde_json::json!({"url": u, "title": t, "content": c, "engine": "mwmbl"}))
        .collect();
    serde_json::json!({"query": "q", "results": r}).to_string()
}

pub fn marginalia(hits: &[(&str, &str, &str)]) -> String {
    let r: Vec<_> = hits.iter().map(|(u, t, d)| serde_json::json!({"url": u, "title": t, "description": d})).collect();
    serde_json::json!({"query": "q", "license": "CC-BY-NC-SA 4.0", "results": r}).to_string()
}
