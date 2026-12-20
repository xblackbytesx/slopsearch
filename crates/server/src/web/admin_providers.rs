//! Admin: search providers (M2 plan step 9). Keys are write-only: the page
//! says whether one is saved, never what it is.

use askama::Template;
use axum::Form;
use axum::extract::{Path, State};
use axum::response::{IntoResponse, Redirect, Response};
use jiff::Timestamp;
use serde::Deserialize;
use slopsearch_core::provider::{Class, KeyRule, Kind};

use super::session::AdminUser;
use super::{Chrome, html};
use crate::AppState;
use crate::clock;
use crate::engine::Status;
use crate::error::{AppError, WebError};
use crate::providers::{self, MAX_DEADLINE_MS, MIN_DEADLINE_MS, Settings};

type Page = Result<Response, WebError>;

struct Card {
    slug: &'static str,
    name: &'static str,
    about: &'static str,
    paid: bool,
    scraped: bool,
    enabled: bool,
    weight: String,
    deadline_ms: i32,
    budget: String,
    /// Key: `None` when the provider uses none.
    key: Option<KeyState>,
    requests: i32,
    errors: i32,
    /// Percent of the budget used, when there is one.
    used_pct: Option<u32>,
    last_error: Option<String>,
    last_error_day: String,
    spent: Option<String>,
    /// A scraped source resting after a bot check: when it ends.
    challenged: Option<String>,
    /// The proxy as scheme, host and port; never its credentials.
    proxy: Option<String>,
    proxy_unreadable: bool,
}

struct KeyState {
    saved: bool,
    unreadable: bool,
    required: bool,
    /// Shown when no key is saved but the provider works without one.
    fallback_note: Option<&'static str>,
}

#[derive(Template)]
#[template(path = "admin_providers.html")]
struct ProvidersPage {
    chrome: Chrome,
    cards: Vec<Card>,
    notice: Option<&'static str>,
    favicons: bool,
}

#[derive(Deserialize)]
pub struct Notice {
    saved: Option<String>,
}

pub async fn page(
    State(st): State<AppState>,
    AdminUser(me): AdminUser,
    axum::extract::Query(n): axum::extract::Query<Notice>,
) -> Page {
    let rows = providers::load(&st.pool, &st.secrets).await.map_err(AppError::Internal)?;
    let usage = providers::month_usage(&st.pool).await.map_err(AppError::Internal)?;
    let now = Timestamp::now();
    let cards = rows
        .into_iter()
        .map(|r| {
            let u = usage.get(&r.kind).cloned().unwrap_or_default();
            let key = match r.kind.key_rule() {
                KeyRule::NotUsed => None,
                rule => Some(KeyState {
                    saved: r.key_saved,
                    unreadable: r.key_unreadable,
                    required: rule == KeyRule::Required,
                    fallback_note: match (r.kind, rule) {
                        (Kind::Marginalia, _) => Some("Without a key it uses the shared public key."),
                        (_, KeyRule::Optional { .. }) => Some("Works without a key, with a smaller monthly quota."),
                        _ => None,
                    },
                }),
            };
            Card {
                slug: r.kind.slug(),
                name: r.kind.name(),
                about: r.kind.about(),
                paid: r.kind.class() == Class::IndependentPaid,
                scraped: r.kind.class() == Class::Scraped,
                enabled: r.enabled,
                weight: format!("{}", r.weight),
                deadline_ms: r.deadline_ms,
                budget: r.monthly_budget.map(|b| b.to_string()).unwrap_or_default(),
                key,
                requests: u.requests,
                errors: u.errors,
                used_pct: r
                    .monthly_budget
                    .filter(|b| *b > 0)
                    .map(|b| ((u.requests.max(0) as f64 / b as f64) * 100.0).min(100.0).round() as u32),
                last_error: u.last_error,
                last_error_day: u.last_error_at.map(clock::day).unwrap_or_default(),
                spent: r
                    .spent_until
                    .filter(|t| now < *t)
                    .map(|t| format!("{} (until {})", r.spent_reason.unwrap_or_default(), clock::day(t))),
                challenged: st.engine.challenged_until(r.kind).map(clock::time),
                proxy: r.proxy.as_deref().map(providers::proxy_label),
                proxy_unreadable: r.proxy_unreadable,
            }
        })
        .collect();
    let notice = match n.saved.as_deref() {
        Some("settings") => Some("Settings saved."),
        Some("key") => Some("Key saved."),
        Some("key-removed") => Some("Key removed."),
        Some("reset") => Some("Provider reset: it will be asked again."),
        Some("proxy") => Some("Proxy saved."),
        Some("proxy-removed") => Some("Proxy removed: this provider is asked directly again."),
        Some("privacy") => Some("Site icon setting saved."),
        _ => None,
    };
    html(ProvidersPage { chrome: Chrome::signed_in(&me, &st), cards, notice, favicons: st.icons.enabled() })
}

fn kind(slug: &str) -> Result<Kind, WebError> {
    Kind::from_slug(slug).ok_or(WebError(AppError::NotFound))
}

#[derive(Deserialize)]
pub struct SettingsForm {
    enabled: Option<String>,
    weight: String,
    deadline_ms: String,
    budget: String,
}

pub async fn save(
    State(st): State<AppState>,
    _a: AdminUser,
    Path(slug): Path<String>,
    Form(f): Form<SettingsForm>,
) -> Page {
    let kind = kind(&slug)?;
    let weight: f64 = f.weight.trim().parse().map_err(|_| AppError::bad("the weight must be a number"))?;
    let deadline_ms: i32 = f
        .deadline_ms
        .trim()
        .parse()
        .map_err(|_| AppError::bad(format!("the time limit must be {MIN_DEADLINE_MS} to {MAX_DEADLINE_MS} ms")))?;
    let monthly_budget = match f.budget.trim() {
        "" => None,
        b => Some(b.parse::<i32>().map_err(|_| AppError::bad("the monthly budget must be a whole number"))?),
    };
    let s = Settings { enabled: f.enabled.is_some(), weight, deadline_ms, monthly_budget };
    providers::save_settings(&st.pool, kind, &s).await.map_err(|e| AppError::bad(e.to_string()))?;
    st.engine.reload().await?;
    Ok(Redirect::to("/admin/providers?saved=settings").into_response())
}

#[derive(Deserialize)]
pub struct KeyForm {
    key: String,
}

pub async fn save_key(
    State(st): State<AppState>,
    _a: AdminUser,
    Path(slug): Path<String>,
    Form(f): Form<KeyForm>,
) -> Page {
    let kind = kind(&slug)?;
    providers::save_key(&st.pool, &st.secrets, kind, Some(&f.key)).await.map_err(|e| AppError::bad(e.to_string()))?;
    // A new key may come with new credit: forget the old "spent" mark.
    st.engine.reset(kind).await?;
    Ok(Redirect::to("/admin/providers?saved=key").into_response())
}

pub async fn remove_key(State(st): State<AppState>, _a: AdminUser, Path(slug): Path<String>) -> Page {
    let kind = kind(&slug)?;
    providers::save_key(&st.pool, &st.secrets, kind, None).await.map_err(|e| AppError::bad(e.to_string()))?;
    st.engine.reload().await?;
    Ok(Redirect::to("/admin/providers?saved=key-removed").into_response())
}

pub async fn reset(State(st): State<AppState>, _a: AdminUser, Path(slug): Path<String>) -> Page {
    st.engine.reset(kind(&slug)?).await?;
    Ok(Redirect::to("/admin/providers?saved=reset").into_response())
}

#[derive(Deserialize)]
pub struct ProxyForm {
    proxy: String,
}

pub async fn save_proxy(
    State(st): State<AppState>,
    _a: AdminUser,
    Path(slug): Path<String>,
    Form(f): Form<ProxyForm>,
) -> Page {
    let kind = kind(&slug)?;
    providers::save_proxy(&st.pool, &st.secrets, kind, Some(&f.proxy))
        .await
        .map_err(|e| AppError::bad(e.to_string()))?;
    st.engine.reload().await?;
    Ok(Redirect::to("/admin/providers?saved=proxy").into_response())
}

pub async fn remove_proxy(State(st): State<AppState>, _a: AdminUser, Path(slug): Path<String>) -> Page {
    let kind = kind(&slug)?;
    providers::save_proxy(&st.pool, &st.secrets, kind, None).await.map_err(|e| AppError::bad(e.to_string()))?;
    st.engine.reload().await?;
    Ok(Redirect::to("/admin/providers?saved=proxy-removed").into_response())
}

#[derive(Deserialize)]
pub struct PrivacyForm {
    favicons: Option<String>,
}

pub async fn save_privacy(State(st): State<AppState>, _a: AdminUser, Form(f): Form<PrivacyForm>) -> Page {
    let on = f.favicons.is_some();
    providers::set_favicons(&st.pool, on).await.map_err(AppError::Internal)?;
    st.icons.set_enabled(on);
    Ok(Redirect::to("/admin/providers?saved=privacy").into_response())
}

#[derive(Template)]
#[template(path = "provider_test.html")]
struct TestResult {
    ok: bool,
    message: String,
}

pub async fn test(State(st): State<AppState>, _a: AdminUser, Path(slug): Path<String>) -> Page {
    let kind = kind(&slug)?;
    let rows = providers::load(&st.pool, &st.secrets).await.map_err(AppError::Internal)?;
    let row = rows.iter().find(|r| r.kind == kind).ok_or(AppError::NotFound)?;
    let status = st.engine.test(row).await;
    let (ok, message) = match status {
        Status::Answered { results, ms } => (true, format!("{results} results in {ms} ms.")),
        Status::TimedOut => (false, format!("No answer within {MAX_DEADLINE_MS} ms.")),
        Status::Busy(m) => (false, format!("Busy: {m}")),
        Status::Spent(m) => (false, format!("Credit or quota used up: {m}")),
        Status::Failed(m) => (false, format!("Failed: {m}")),
        Status::Challenged(m) => {
            (false, format!("{m}; resting now. A proxy moves this traffic off this server's address."))
        }
        other => (false, format!("{other:?}")),
    };
    html(TestResult { ok, message })
}
