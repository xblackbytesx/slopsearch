//! Admin: AI connections, models, the default model and the limits (M4
//! plan steps 1 and 9). Keys are write-only, like provider keys.

use std::collections::HashSet;

use askama::Template;
use axum::Form;
use axum::extract::{Path, Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use uuid::Uuid;

use super::session::AdminUser;
use super::{Chrome, html};
use crate::AppState;
use crate::ai;
use crate::error::{AppError, WebError};

type Page = Result<Response, WebError>;

struct ModelView {
    value: String,
    model: String,
    enabled: bool,
    is_default: bool,
}

struct ConnView {
    id: Uuid,
    name: String,
    base_url: String,
    key_saved: bool,
    key_unreadable: bool,
    first_token_secs: i32,
    models: Vec<ModelView>,
}

#[derive(Template)]
#[template(path = "admin_ai.html")]
struct AiPage {
    chrome: Chrome,
    notice: Option<&'static str>,
    connections: Vec<ConnView>,
    any_models: bool,
    default_label: Option<String>,
    per_ip_hour: i32,
    daily_cap: i32,
    today: i32,
    failures: i32,
}

#[derive(Deserialize)]
pub struct Notice {
    saved: Option<String>,
}

pub async fn page(State(st): State<AppState>, AdminUser(me): AdminUser, Query(n): Query<Notice>) -> Page {
    let conns = ai::connections(&st.pool, &st.secrets).await.map_err(AppError::Internal)?;
    let models = ai::models(&st.pool).await.map_err(AppError::Internal)?;
    let s = ai::settings(&st.pool).await.map_err(AppError::Internal)?;
    let (today, failures) = ai::today(&st.pool).await.map_err(AppError::Internal)?;
    let is_default = |c: Uuid, m: &str| s.default.as_ref().is_some_and(|(dc, dm)| *dc == c && dm == m);
    let connections: Vec<ConnView> = conns
        .into_iter()
        .map(|c| ConnView {
            models: models
                .iter()
                .filter(|m| m.connection_id == c.id)
                .map(|m| ModelView {
                    value: m.pref_id(),
                    model: m.model.clone(),
                    enabled: m.enabled,
                    is_default: is_default(c.id, &m.model),
                })
                .collect(),
            id: c.id,
            name: c.name,
            base_url: c.base_url,
            key_saved: c.key_saved,
            key_unreadable: c.key_unreadable,
            first_token_secs: c.first_token_secs,
        })
        .collect();
    let default_label = connections
        .iter()
        .find_map(|c| c.models.iter().find(|m| m.is_default).map(|m| format!("{} on {}", m.model, c.name)));
    let notice = match n.saved.as_deref() {
        Some("created") => Some("Connection saved and its models imported. Pick a default below."),
        Some("created-noimport") => {
            Some("Connection saved, but its model list could not be read. Check the URL and key, then Import models.")
        }
        Some("imported") => Some("Models imported."),
        Some("deleted") => Some("Connection deleted."),
        Some("models") => Some("Models saved."),
        Some("limits") => Some("Limits saved."),
        _ => None,
    };
    html(AiPage {
        chrome: Chrome::signed_in(&me, &st),
        notice,
        any_models: connections.iter().any(|c| !c.models.is_empty()),
        connections,
        default_label,
        per_ip_hour: s.per_ip_hour,
        daily_cap: s.daily_cap,
        today,
        failures,
    })
}

#[derive(Deserialize)]
pub struct CreateForm {
    name: String,
    base_url: String,
    key: String,
    first_token_secs: String,
}

pub async fn create(State(st): State<AppState>, _a: AdminUser, Form(f): Form<CreateForm>) -> Page {
    let secs: i32 =
        f.first_token_secs.trim().parse().map_err(|_| AppError::bad("the wait must be a number of seconds"))?;
    let key = Some(f.key.as_str()).filter(|k| !k.trim().is_empty());
    let id = ai::create_connection(&st.pool, &st.secrets, &f.name, &f.base_url, key, secs)
        .await
        .map_err(|e| AppError::bad(e.to_string()))?;
    let conns = ai::connections(&st.pool, &st.secrets).await.map_err(AppError::Internal)?;
    let imported = match conns.iter().find(|c| c.id == id) {
        Some(c) => ai::import_models(&st.pool, st.answers.http(), c).await.is_ok(),
        None => false,
    };
    st.answers.reload().await?;
    Ok(Redirect::to(if imported { "/admin/ai?saved=created" } else { "/admin/ai?saved=created-noimport" })
        .into_response())
}

pub async fn import(State(st): State<AppState>, _a: AdminUser, Path(id): Path<Uuid>) -> Page {
    let conns = ai::connections(&st.pool, &st.secrets).await.map_err(AppError::Internal)?;
    let c = conns.iter().find(|c| c.id == id).ok_or(AppError::NotFound)?;
    ai::import_models(&st.pool, st.answers.http(), c)
        .await
        .map_err(|e| AppError::bad(format!("Could not import models: {e}")))?;
    st.answers.reload().await?;
    Ok(Redirect::to("/admin/ai?saved=imported").into_response())
}

pub async fn delete(State(st): State<AppState>, _a: AdminUser, Path(id): Path<Uuid>) -> Page {
    ai::delete_connection(&st.pool, id).await.map_err(AppError::Internal)?;
    st.answers.reload().await?;
    Ok(Redirect::to("/admin/ai?saved=deleted").into_response())
}

/// One form for every model: repeated `enabled` checkboxes and one
/// `default` radio (`<connection>:<model>`, empty for "AI answers off").
pub async fn save_models(State(st): State<AppState>, _a: AdminUser, body: String) -> Page {
    let mut enabled = HashSet::new();
    let mut default: Option<String> = None;
    for (k, v) in url::form_urlencoded::parse(body.as_bytes()) {
        match k.as_ref() {
            "enabled" => {
                enabled.insert(v.into_owned());
            }
            "default" => default = Some(v.into_owned()).filter(|d| !d.is_empty()),
            _ => {}
        }
    }
    for m in ai::models(&st.pool).await.map_err(AppError::Internal)? {
        ai::set_model_enabled(&st.pool, m.connection_id, &m.model, enabled.contains(&m.pref_id()))
            .await
            .map_err(AppError::Internal)?;
    }
    let parsed = match default.as_deref() {
        None => None,
        Some(d) => {
            let (c, m) = d.split_once(':').ok_or_else(|| AppError::bad("unknown model"))?;
            Some((c.parse::<Uuid>().map_err(|_| AppError::bad("unknown model"))?, m.to_string()))
        }
    };
    ai::set_default(&st.pool, parsed.as_ref().map(|(c, m)| (*c, m.as_str())))
        .await
        .map_err(|e| AppError::bad(e.to_string()))?;
    st.answers.reload().await?;
    Ok(Redirect::to("/admin/ai?saved=models").into_response())
}

#[derive(Deserialize)]
pub struct LimitsForm {
    per_ip_hour: String,
    daily_cap: String,
}

pub async fn save_limits(State(st): State<AppState>, _a: AdminUser, Form(f): Form<LimitsForm>) -> Page {
    let num = |s: &str| s.trim().parse::<i32>().map_err(|_| AppError::bad("limits must be whole numbers"));
    ai::set_limits(&st.pool, num(&f.per_ip_hour)?, num(&f.daily_cap)?)
        .await
        .map_err(|e| AppError::bad(e.to_string()))?;
    st.answers.reload().await?;
    Ok(Redirect::to("/admin/ai?saved=limits").into_response())
}
