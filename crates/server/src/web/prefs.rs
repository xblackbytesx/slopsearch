//! The settings page: search preferences for everyone, account and password
//! for signed-in people. Anonymous preferences go to a cookie, account
//! preferences to the database (decision 11).

use askama::Template;
use axum::Form;
use axum::extract::{Query, State};
use axum::http::HeaderValue;
use axum::http::header::SET_COOKIE;
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use slopsearch_core::prefs::{Prefs, REGIONS, is_personal_rule_domain};
use slopsearch_core::rules::{self, MAX_PERSONAL, Rule};

use super::privacy::Privacy;
use super::session::{self, Viewer, WebUser};
use super::{Chrome, html, is_htmx};
use crate::AppState;
use crate::error::{AppError, WebError};

type Page = Result<Response, WebError>;

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsPage {
    chrome: Chrome,
    prefs: Prefs,
    regions: &'static [(&'static str, &'static str)],
    /// Signed in: the account section and where preferences are kept.
    email: Option<String>,
    name: String,
    notice: Option<&'static str>,
    /// The Sources section: the privacy card's text, always shown here.
    privacy: Privacy,
    /// AI models people may pick (`value`, label), when more than one.
    models: Vec<(String, String)>,
    default_model: String,
    /// Personal site rules (domain, label), and the instance's.
    sites: Vec<(String, &'static str)>,
    instance_sites: Vec<(String, &'static str)>,
    max_sites: usize,
}

#[derive(Deserialize)]
pub struct Notice {
    saved: Option<String>,
}

pub async fn page(State(st): State<AppState>, v: Viewer, Query(q): Query<Notice>) -> Page {
    let notice = match q.saved.as_deref() {
        Some("prefs") => Some("Preferences saved."),
        Some("account") => Some("Account saved."),
        Some("password") => Some("Password changed. Other browsers were signed out."),
        Some("sites") => Some("Site rules saved."),
        Some("sites-full") => Some("You already have 30 site rules: remove one first."),
        Some("sites-bad") => Some("That is not a site name. Try something like example.org."),
        _ => None,
    };
    html(SettingsPage {
        chrome: Chrome::of(&v, &st),
        email: v.user.as_ref().map(|u| u.email.clone()),
        name: v.user.as_ref().map(|u| u.name.clone()).unwrap_or_default(),
        sites: v.prefs.sites.iter().map(|(d, r)| (d.clone(), r.label())).collect(),
        instance_sites: st.sites.rules().iter().map(|(d, r)| (d.clone(), r.label())).collect(),
        max_sites: MAX_PERSONAL,
        prefs: v.prefs,
        regions: REGIONS,
        notice,
        privacy: Privacy::of(&st),
        models: st
            .answers
            .choices()
            .into_iter()
            .map(|r| (r.pref_id(), format!("{} ({})", r.model, r.connection.name)))
            .collect(),
        default_model: st.answers.default_model().map(|r| r.model).unwrap_or_default(),
    })
}

#[derive(Deserialize)]
pub struct PrefsForm {
    theme: String,
    safe_search: String,
    region: String,
    /// A checkbox: absent when unticked.
    new_tab: Option<String>,
    ai: String,
    /// The AI model (`<connection>:<model>`), empty for the default.
    model: Option<String>,
    /// A checkbox: the search stats line (M8).
    show_stats: Option<String>,
}

pub async fn save(State(st): State<AppState>, v: Viewer, Form(f): Form<PrefsForm>) -> Page {
    let mut prefs =
        Prefs::from_form(&f.theme, &f.safe_search, &f.region, f.new_tab.is_some(), &f.ai, f.show_stats.is_some())
            .map_err(|e| AppError::bad(e.to_string()))?;
    // Not on the form: kept as it was.
    prefs.notice_seen = v.prefs.notice_seen;
    prefs.stats_open = v.prefs.stats_open;
    prefs.sites = v.prefs.sites.clone();
    // Only a model people may pick; anything else means the default.
    prefs.model = f.model.filter(|m| st.answers.choices().iter().any(|r| &r.pref_id() == m)).unwrap_or_default();
    let mut resp = Redirect::to("/settings?saved=prefs").into_response();
    if let Some(c) = store(&st, v.user.as_ref(), &prefs).await? {
        resp.headers_mut().insert(SET_COOKIE, c);
    }
    Ok(resp)
}

#[derive(Deserialize)]
pub struct StatsToggle {
    /// "1" when the panel was opened, anything else when closed.
    open: String,
}

/// Remembers whether the stats panel is open (M8 plan step 1): `app.js`
/// posts each toggle. Nothing to show back.
pub async fn stats_toggle(State(st): State<AppState>, v: Viewer, Form(f): Form<StatsToggle>) -> Page {
    let open = f.open == "1";
    let mut resp = axum::http::StatusCode::NO_CONTENT.into_response();
    if v.prefs.stats_open == open {
        return Ok(resp);
    }
    let prefs = Prefs { stats_open: open, ..v.prefs.clone() };
    if let Some(c) = store(&st, v.user.as_ref(), &prefs).await? {
        resp.headers_mut().insert(SET_COOKIE, c);
    }
    Ok(resp)
}

#[derive(Template)]
#[template(path = "site_ruled.html")]
struct SiteRuled {
    domain: String,
    message: String,
    /// Offer Undo (a rule was just set).
    undo: bool,
}

#[derive(Deserialize)]
pub struct SiteForm {
    domain: String,
    /// raise, lower, block, or clear.
    rule: String,
}

/// Sets or clears a personal site rule (decision 6). From a result's menu
/// (HTMX: the result is replaced by a note with Undo) or from Settings.
pub async fn save_site(
    State(st): State<AppState>,
    v: Viewer,
    headers: axum::http::HeaderMap,
    Form(f): Form<SiteForm>,
) -> Page {
    let htmx = is_htmx(&headers);
    let back = |code: &str| Ok(Redirect::to(&format!("/settings?saved={code}#sites")).into_response());
    let Some(domain) = rules::rule_domain(&f.domain).filter(|d| is_personal_rule_domain(d)) else {
        return if htmx {
            html(SiteRuled { domain: f.domain.clone(), message: "That is not a site name.".into(), undo: false })
        } else {
            back("sites-bad")
        };
    };
    let rule =
        if f.rule == "clear" { None } else { Some(Rule::parse(&f.rule).ok_or_else(|| AppError::bad("unknown rule"))?) };
    let mut prefs = v.prefs.clone();
    match rule {
        Some(r) => {
            if !prefs.sites.contains_key(&domain) && prefs.sites.len() >= MAX_PERSONAL {
                return if htmx {
                    html(SiteRuled {
                        domain,
                        message: format!("You already have {MAX_PERSONAL} site rules: remove one in Settings first."),
                        undo: false,
                    })
                } else {
                    back("sites-full")
                };
            }
            prefs.sites.insert(domain.clone(), r);
        }
        None => {
            prefs.sites.remove(&domain);
        }
    }
    let cookie = store(&st, v.user.as_ref(), &prefs).await?;
    let mut resp = if htmx {
        let message = match rule {
            Some(Rule::Block) => format!("{domain} is blocked from your results."),
            Some(Rule::Raise) => format!("{domain} is raised in your next searches."),
            Some(Rule::Lower) => format!("{domain} is lowered in your next searches."),
            None => format!("No rule for {domain} any more."),
        };
        html(SiteRuled { domain, message, undo: rule.is_some() })?
    } else {
        back("sites")?
    };
    if let Some(c) = cookie {
        resp.headers_mut().insert(SET_COOKIE, c);
    }
    Ok(resp)
}

/// Saves preferences where they live: the account, or (anonymous) the
/// returned `Set-Cookie` value.
pub(super) async fn store(
    st: &AppState,
    user: Option<&WebUser>,
    prefs: &Prefs,
) -> Result<Option<HeaderValue>, AppError> {
    match user {
        Some(u) => {
            sqlx::query("UPDATE users SET prefs = $2 WHERE id = $1")
                .bind(u.id)
                .bind(prefs.to_json())
                .execute(&st.pool)
                .await?;
            Ok(None)
        }
        None => Ok(Some(
            HeaderValue::from_str(&session::prefs_cookie(prefs, st.cookie_secure))
                .map_err(|e| AppError::Internal(e.into()))?,
        )),
    }
}
