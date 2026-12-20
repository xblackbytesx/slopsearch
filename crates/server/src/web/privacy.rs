//! The privacy card (decision 4 as amended in M3): what happens to a
//! search on this instance, shown once on the home and results pages and
//! always under Settings. People get an explanation, not a choice: the
//! admin decides which sources are used.

use axum::extract::State;
use axum::http::HeaderMap;
use axum::http::header::SET_COOKIE;
use axum::response::{IntoResponse, Redirect, Response};
use slopsearch_core::provider::{Class, Kind};

use super::is_htmx;
use super::prefs::store;
use super::session::Viewer;
use crate::AppState;
use crate::error::WebError;

pub struct Group {
    pub label: &'static str,
    pub names: String,
}

pub struct Privacy {
    pub groups: Vec<Group>,
    /// "Brave keeps query logs for 90 days", joined.
    pub keeps: String,
    /// Providers that go through a proxy, joined; empty when none.
    pub proxied: String,
    pub all_proxied: bool,
    pub icons: bool,
    /// What scraped sources mean, when any is on.
    pub scraped: Option<String>,
    /// AI answers: the default model and the server's host.
    pub ai: Option<(String, String)>,
}

/// The privacy line for the scraped sources that are on (M5 plan step 5).
fn scraped_note(ks: Vec<Kind>) -> Option<String> {
    let names: Vec<&str> = ks.iter().map(|k| k.name()).collect();
    Some(match names.as_slice() {
        [] => return None,
        [one] => format!(
            "{one} is read from its results page as a browser would. That is against its terms, so it may stop working at any time."
        ),
        many => format!(
            "{} are read from their results pages as a browser would. That is against their terms, so they may stop working at any time.",
            many.join(" and ")
        ),
    })
}

impl Privacy {
    pub fn of(st: &AppState) -> Privacy {
        let sources = st.engine.sources();
        let join = |ks: Vec<Kind>| ks.iter().map(|k| k.name()).collect::<Vec<_>>().join(", ");
        let groups = [Class::IndependentFree, Class::IndependentPaid, Class::Scraped]
            .into_iter()
            .filter_map(|c| {
                let ks: Vec<Kind> = sources.iter().map(|(k, _)| *k).filter(|k| k.class() == c).collect();
                (!ks.is_empty()).then(|| Group { label: c.label(), names: join(ks) })
            })
            .collect();
        let keeps = sources
            .iter()
            .filter_map(|(k, _)| k.keeps().map(|w| format!("{} {w}", k.name())))
            .collect::<Vec<_>>()
            .join("; ");
        let proxied: Vec<Kind> = sources.iter().filter(|(_, p)| *p).map(|(k, _)| *k).collect();
        Privacy {
            groups,
            keeps,
            all_proxied: !sources.is_empty() && proxied.len() == sources.len(),
            proxied: join(proxied),
            scraped: scraped_note(sources.iter().map(|(k, _)| *k).filter(|k| k.class() == Class::Scraped).collect()),
            icons: st.icons.enabled(),
            ai: st.answers.default_model().map(|r| (r.model.clone(), r.host())),
        }
    }

    /// The card, for someone who has not dismissed it yet.
    pub fn card(st: &AppState, v: &Viewer) -> Option<Privacy> {
        (!v.prefs.notice_seen && st.engine.has_providers()).then(|| Privacy::of(st))
    }
}

/// "Got it": remembered in the cookie or the account. HTMX removes the card
/// in place; without JavaScript it goes back home.
pub async fn dismiss(State(st): State<AppState>, v: Viewer, headers: HeaderMap) -> Result<Response, WebError> {
    let mut prefs = v.prefs.clone();
    prefs.notice_seen = true;
    let cookie = store(&st, v.user.as_ref(), &prefs).await?;
    let mut resp = if is_htmx(&headers) { "".into_response() } else { Redirect::to("/").into_response() };
    if let Some(c) = cookie {
        resp.headers_mut().insert(SET_COOKIE, c);
    }
    Ok(resp)
}
