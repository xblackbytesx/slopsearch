//! The AI card's event stream and Regenerate (M4 plan steps 5 to 9).

use std::convert::Infallible;
use std::time::Duration;

use askama::Template;
use axum::extract::{Path, Query, State};
use axum::response::sse::{Event, KeepAlive, KeepAliveStream, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::Stream;
use jiff::Timestamp;
use serde::Deserialize;
use slopsearch_core::ai;
use tokio::sync::mpsc;

use super::session::Viewer;
use super::{ClientAddr, html};
use crate::answers::{self, End, Gate, Start};
use crate::error::WebError;
use crate::{Access, AppState};

// Every event carries data: browsers drop an SSE event whose data is
// empty (HTML spec, "dispatch the event"), so `end` says "done".

/// At most this often a listener gets the re-rendered answer.
const THROTTLE: Duration = Duration::from_millis(120);

/// The card on the results page (and after Regenerate).
pub struct AiCard {
    pub key: String,
    pub model: String,
    pub stream: String,
}

#[derive(Template)]
#[template(path = "ai_card.html")]
struct CardFragment {
    card: AiCard,
}

#[derive(Deserialize)]
pub struct StreamParams {
    fresh: Option<String>,
}

type Events = Sse<KeepAliveStream<std::pin::Pin<Box<dyn Stream<Item = Result<Event, Infallible>> + Send>>>>;

fn events(rx: mpsc::Receiver<Event>) -> Events {
    let s = futures_util::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|e| (Ok(e), rx)) });
    Sse::new(Box::pin(s) as std::pin::Pin<Box<dyn Stream<Item = _> + Send>>).keep_alive(KeepAlive::default())
}

pub async fn stream(
    State(st): State<AppState>,
    v: Viewer,
    ClientAddr(addr): ClientAddr,
    Path(key): Path<String>,
    Query(q): Query<StreamParams>,
) -> Events {
    let (tx, rx) = mpsc::channel::<Event>(16);
    let anonymous = st.access == Access::Open && v.user.is_none();
    tokio::spawn(async move {
        // A send error means the browser left: just stop.
        let send = |name: &'static str, data: String| {
            let tx = tx.clone();
            async move { tx.send(Event::default().event(name).data(data)).await.is_ok() }
        };
        let Some(job) = st.answers.job(&key) else {
            send("fail", "This answer is no longer available; search again.".into()).await;
            return;
        };
        let fresh = q.fresh.as_deref().is_some_and(|t| st.answers.take_token(&job, t));
        if !fresh {
            match st.answers.cached(&key).await {
                Ok(Some(c)) => {
                    st.answers.count_cached(&job);
                    let _ = send("meta", answers::age(c.created_at, Timestamp::now())).await
                        && send("answer", ai::render(&c.answer, &c.sources)).await
                        && send("end", "done".into()).await;
                    return;
                }
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e, "answer cache unreadable"),
            }
        }
        let gate = if anonymous {
            let cap_reached = st.answers.cap_reached().await.unwrap_or(true);
            Gate::Anonymous { addr, cap_reached }
        } else {
            Gate::Account
        };
        let mut rx = match st.answers.start_or_join(&key, job.clone(), gate) {
            Start::Join(rx) | Start::Started(rx) => rx,
            Start::Denied(why) => {
                send("fail", why.into()).await;
                return;
            }
        };
        let mut sent_len = 0usize;
        let mut said_thinking = false;
        let mut closed = false;
        loop {
            let snap = rx.borrow_and_update().clone();
            if snap.text.len() != sent_len {
                sent_len = snap.text.len();
                if !send("answer", ai::render(&snap.text, &job.sources)).await {
                    return;
                }
            } else if snap.thinking && !said_thinking && snap.text.is_empty() {
                said_thinking = true;
                if !send("status", "Thinking...".into()).await {
                    return;
                }
            }
            match snap.end {
                Some(End::Done) => {
                    let _ = send("meta", fresh_meta(&snap)).await && send("end", "done".into()).await;
                    return;
                }
                Some(End::Failed(m)) => {
                    send("fail", m).await;
                    return;
                }
                None if closed => {
                    send("fail", "The answer broke off.".into()).await;
                    return;
                }
                None => {}
            }
            if rx.changed().await.is_err() {
                closed = true;
                continue;
            }
            tokio::time::sleep(THROTTLE).await;
        }
    });
    events(rx)
}

/// "just now · first words 1.2 s · 8.4 s in all" (M8 plan step 7).
fn fresh_meta(s: &answers::Snap) -> String {
    let mut meta = "just now".to_string();
    if let Some(f) = s.first_ms {
        meta.push_str(&format!(" · first words {}", slopsearch_core::stats::duration(f)));
    }
    if let Some(t) = s.total_ms {
        meta.push_str(&format!(" · {} in all", slopsearch_core::stats::duration(t)));
    }
    meta
}

/// Regenerate: a one-time token for a fresh answer, and the card that
/// streams it (limits apply when the stream starts).
pub async fn regenerate(State(st): State<AppState>, _v: Viewer, Path(key): Path<String>) -> Result<Response, WebError> {
    let Some(job) = st.answers.job(&key) else {
        return Ok(axum::response::Html(
            r#"<section class="ai-card" id="ai-slot"><p class="ai-fail">This answer is no longer available; search again.</p></section>"#,
        )
        .into_response());
    };
    let token = st.answers.regenerate_token(&job);
    let card = AiCard { stream: format!("/answer/{key}?fresh={token}"), model: job.model.model.clone(), key };
    html(CardFragment { card })
}
