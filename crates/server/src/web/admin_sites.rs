//! Admin: instance-wide site rules and bangs (M6, owner answers 1 and 2).

use askama::Template;
use axum::Form;
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Redirect, Response};
use serde::Deserialize;
use slopsearch_core::bangs::{self, Bang};
use slopsearch_core::rules::{self, Rule};

use super::session::AdminUser;
use super::{Chrome, html};
use crate::AppState;
use crate::error::{AppError, WebError};

type Page = Result<Response, WebError>;

#[derive(Template)]
#[template(path = "admin_sites.html")]
struct SitesPage {
    chrome: Chrome,
    notice: Option<&'static str>,
    error: Option<&'static str>,
    rules: Vec<(String, &'static str)>,
    custom: Vec<Bang>,
    built_in: Vec<Bang>,
}

#[derive(Deserialize)]
pub struct Notice {
    saved: Option<String>,
    error: Option<String>,
}

pub async fn page(State(st): State<AppState>, AdminUser(me): AdminUser, Query(n): Query<Notice>) -> Page {
    let notice = match n.saved.as_deref() {
        Some("rule") => Some("Site rule saved. It applies to every search from now on."),
        Some("rule-removed") => Some("Site rule removed."),
        Some("bang") => Some("Bang saved."),
        Some("bang-removed") => Some("Bang removed."),
        _ => None,
    };
    let error = match n.error.as_deref() {
        Some("domain") => Some("That is not a site name. Try something like example.org."),
        Some("trigger") => Some("A bang is 1 to 20 of a-z, 0-9, dot, dash or underscore, without the !."),
        Some("name") => Some("Give the bang a name of at most 80 characters."),
        Some("url-q") => Some("The address needs {q} where the search words go."),
        Some("url") => Some("Bangs must go to an https:// address on a domain name, at most 500 characters."),
        _ => None,
    };
    let custom: Vec<Bang> = st.sites.custom_bangs().iter().cloned().collect();
    let mut built_in = bangs::built_in();
    built_in.sort_by(|a, b| a.trigger.cmp(&b.trigger));
    html(SitesPage {
        chrome: Chrome::signed_in(&me, &st),
        notice,
        error,
        rules: st.sites.rules().iter().map(|(d, r)| (d.clone(), r.label())).collect(),
        custom,
        built_in,
    })
}

fn back(q: &str) -> Page {
    Ok(Redirect::to(&format!("/admin/sites?{q}")).into_response())
}

#[derive(Deserialize)]
pub struct RuleForm {
    domain: String,
    rule: String,
}

pub async fn save_rule(State(st): State<AppState>, _a: AdminUser, Form(f): Form<RuleForm>) -> Page {
    let Some(domain) = rules::rule_domain(&f.domain) else { return back("error=domain#rules") };
    let rule = Rule::parse(&f.rule).ok_or_else(|| AppError::bad("unknown rule"))?;
    st.sites.set_rule(&domain, rule).await.map_err(AppError::Internal)?;
    back("saved=rule#rules")
}

#[derive(Deserialize)]
pub struct DomainForm {
    domain: String,
}

pub async fn delete_rule(State(st): State<AppState>, _a: AdminUser, Form(f): Form<DomainForm>) -> Page {
    st.sites.remove_rule(&f.domain).await.map_err(AppError::Internal)?;
    back("saved=rule-removed#rules")
}

#[derive(Deserialize)]
pub struct BangForm {
    trigger: String,
    name: String,
    url: String,
}

pub async fn save_bang(State(st): State<AppState>, _a: AdminUser, Form(f): Form<BangForm>) -> Page {
    let trigger = f.trigger.trim().trim_start_matches('!').to_ascii_lowercase();
    if !bangs::is_trigger(&trigger) {
        return back("error=trigger#bangs");
    }
    let name = f.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 80 {
        return back("error=name#bangs");
    }
    let url = f.url.trim().to_string();
    match bangs::check_url(&url) {
        Ok(()) => {}
        Err(_) if !url.contains("{q}") => return back("error=url-q#bangs"),
        Err(_) => return back("error=url#bangs"),
    }
    st.sites.set_bang(&Bang { trigger, name, url }).await.map_err(AppError::Internal)?;
    back("saved=bang#bangs")
}

#[derive(Deserialize)]
pub struct TriggerForm {
    trigger: String,
}

pub async fn delete_bang(State(st): State<AppState>, _a: AdminUser, Form(f): Form<TriggerForm>) -> Page {
    st.sites.remove_bang(&f.trigger).await.map_err(AppError::Internal)?;
    back("saved=bang-removed#bangs")
}
