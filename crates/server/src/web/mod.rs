//! The website: server-rendered askama pages, enhanced with HTMX.
//!
//! No inline script or style anywhere (the CSP forbids both); HTMX and the
//! small `app.js` are served from here, and HTMX's own inline indicator
//! styles and eval-based features are turned off in `base.html`.

mod admin;
mod admin_ai;
mod admin_providers;
mod admin_sites;
mod admin_stats;
mod answer;
mod json;
mod pages;
mod panel;
mod prefs;
mod privacy;
mod search;
pub mod session;

use std::net::{IpAddr, SocketAddr};
use std::sync::LazyLock;

use axum::Router;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRequestParts, Request};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, ETAG, HOST, IF_NONE_MATCH, ORIGIN};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use sha2::{Digest, Sha256};

use crate::{Access, AppState};
use session::Viewer;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(search::home))
        .route("/search", get(search::results))
        .route("/opensearch.xml", get(search::opensearch))
        .route("/settings", get(prefs::page).post(prefs::save))
        .route("/privacy/seen", post(privacy::dismiss))
        .route("/answer/{key}", get(answer::stream))
        .route("/answer/{key}/regenerate", post(answer::regenerate))
        .route("/admin/ai", get(admin_ai::page))
        .route("/admin/ai/connections", post(admin_ai::create))
        .route("/admin/ai/connections/{id}/delete", post(admin_ai::delete))
        .route("/admin/ai/connections/{id}/import", post(admin_ai::import))
        .route("/admin/ai/models", post(admin_ai::save_models))
        .route("/admin/ai/limits", post(admin_ai::save_limits))
        .route("/icon/{host}", get(search::icon))
        .route("/infobox", get(search::infobox))
        .route("/prefs/site", post(prefs::save_site))
        .route("/prefs/stats", post(prefs::stats_toggle))
        .route("/admin/stats", get(admin_stats::page))
        .route("/admin/sites", get(admin_sites::page))
        .route("/admin/sites/rules", post(admin_sites::save_rule))
        .route("/admin/sites/rules/delete", post(admin_sites::delete_rule))
        .route("/admin/bangs", post(admin_sites::save_bang))
        .route("/admin/bangs/delete", post(admin_sites::delete_bang))
        .route("/admin/privacy", post(admin_providers::save_privacy))
        .route("/admin/providers/{kind}/proxy", post(admin_providers::save_proxy))
        .route("/admin/providers/{kind}/proxy/delete", post(admin_providers::remove_proxy))
        .route("/settings/account", post(pages::save_account))
        .route("/settings/password", post(pages::change_password))
        .route("/login", get(pages::login_page).post(pages::login))
        .route("/logout", post(pages::logout))
        .route("/invite/{token}", get(pages::invite_page).post(pages::accept_invite))
        .route("/admin", get(|| async { Redirect::to("/admin/providers") }))
        .route("/admin/providers", get(admin_providers::page))
        .route("/admin/providers/{kind}", post(admin_providers::save))
        .route("/admin/providers/{kind}/key", post(admin_providers::save_key))
        .route("/admin/providers/{kind}/key/delete", post(admin_providers::remove_key))
        .route("/admin/providers/{kind}/reset", post(admin_providers::reset))
        .route("/admin/providers/{kind}/test", post(admin_providers::test))
        .route("/admin/people", get(admin::people))
        .route("/admin/invites", post(admin::create_invite))
        .route("/admin/invites/{id}/delete", post(admin::delete_invite))
        .route("/admin/people/{id}/role", post(admin::set_role))
        .route("/admin/people/{id}/disable", post(admin::disable))
        .route("/admin/people/{id}/enable", post(admin::enable))
        .route("/static/app.css", get(|h: HeaderMap| asset(h, &CSS, "text/css")))
        .route("/static/app.js", get(|h: HeaderMap| asset(h, &JS, "text/javascript")))
        .route("/static/htmx.min.js", get(|h: HeaderMap| asset(h, &HTMX, "text/javascript")))
        .route("/favicon.svg", get(|h: HeaderMap| asset(h, &ICON, "image/svg+xml")))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(middleware::from_fn(guard))
}

/// An embedded static file with its ETag, computed once.
pub struct Asset {
    body: &'static [u8],
    etag: String,
}

fn embed(body: &'static [u8]) -> Asset {
    Asset { body, etag: format!("\"{}\"", &hex::encode(Sha256::digest(body))[..16]) }
}

static CSS: LazyLock<Asset> = LazyLock::new(|| embed(include_bytes!("../../static/app.css")));
static JS: LazyLock<Asset> = LazyLock::new(|| embed(include_bytes!("../../static/app.js")));
/// htmx 2.0.11, vendored. sha256 in AGENTS.md.
static HTMX: LazyLock<Asset> = LazyLock::new(|| embed(include_bytes!("../../static/htmx.min.js")));
static ICON: LazyLock<Asset> = LazyLock::new(|| embed(include_bytes!("../../static/favicon.svg")));

/// `no-cache` + ETag: a deploy is picked up on the next page view, and every
/// other view is a 304 with no body.
async fn asset(headers: HeaderMap, a: &Asset, content_type: &'static str) -> Response {
    let etag = HeaderValue::from_str(&a.etag).expect("hex etag");
    let common = [(CACHE_CONTROL, HeaderValue::from_static("no-cache")), (ETAG, etag)];
    if headers.get(IF_NONE_MATCH).is_some_and(|v| v.as_bytes() == a.etag.as_bytes()) {
        return (StatusCode::NOT_MODIFIED, common).into_response();
    }
    (common, [(CONTENT_TYPE, HeaderValue::from_static(content_type))], a.body).into_response()
}

/// Nothing external: every byte the pages use comes from this server, so a
/// results page never makes the browser contact a third party.
pub const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; \
     connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";

/// Refuses cross-site writes (Origin must name this host when sent) and sets
/// the page security headers. Every method except GET/HEAD counts as a
/// write, since HTMX can send DELETE and PUT.
async fn guard(req: Request, next: Next) -> Response {
    if !matches!(*req.method(), Method::GET | Method::HEAD)
        && let Some(origin) = req.headers().get(ORIGIN).and_then(|v| v.to_str().ok())
    {
        let host = req.headers().get(HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
        let origin_host = origin.split("://").nth(1).unwrap_or("");
        if origin_host != host {
            return (StatusCode::FORBIDDEN, "cross-site request refused").into_response();
        }
    }
    let htmx = is_htmx(req.headers());
    let mut resp = next.run(req).await;
    if !htmx && resp.headers().contains_key("hx-retarget") {
        resp = error_page(resp).await;
    }
    let h = resp.headers_mut();
    h.insert("content-security-policy", HeaderValue::from_static(CSP));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    // Not `no-referrer`: under it browsers send `Origin: null` on every form
    // POST (Fetch spec), which the check above refuses. `same-origin` keeps
    // the real Origin on our own posts and sends nothing to the sites people
    // open from their results.
    // A bang redirect sets `no-referrer` itself (it holds no form).
    if !h.contains_key("referrer-policy") {
        h.insert("referrer-policy", HeaderValue::from_static("same-origin"));
    }
    // Pages hold queries: never in a shared cache. Not `no-store`, which
    // would keep Back from a result off the browser's instant page cache.
    if !h.contains_key(CACHE_CONTROL) {
        h.insert(CACHE_CONTROL, HeaderValue::from_static("private, no-cache"));
    }
    resp
}

/// An error fragment (see `WebError`) reached a plain browser request (no
/// JavaScript): wrap it in a minimal page with a way back.
async fn error_page(resp: Response) -> Response {
    let status = resp.status();
    let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024).await.unwrap_or_default();
    let fragment = String::from_utf8_lossy(&bytes);
    let page = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" \
         content=\"width=device-width, initial-scale=1\"><title>slopsearch</title><link rel=\"stylesheet\" \
         href=\"/static/app.css\"></head><body><main class=\"page narrow\"><section class=\"panel\">{fragment}\
         <p>Use your browser's back button, or <a href=\"/\">start over</a>.</p></section></main></body></html>"
    );
    (status, axum::response::Html(page)).into_response()
}

/// What every page's frame (header, theme) needs.
pub struct Chrome {
    /// `auto`, `light` or `dark`, on `<html data-theme>`.
    pub theme: &'static str,
    /// The signed-in person's label; None when anonymous.
    pub user: Option<String>,
    pub admin: bool,
    /// Open instance: show "Sign in" to anonymous people.
    pub open: bool,
}

impl Chrome {
    pub fn of(v: &Viewer, st: &AppState) -> Self {
        Chrome {
            theme: v.prefs.theme_str(),
            user: v.user.as_ref().map(|u| u.label().to_string()),
            admin: v.user.as_ref().is_some_and(|u| u.is_admin()),
            open: st.access == Access::Open,
        }
    }

    /// Pages only signed-in people reach (admin).
    pub fn signed_in(u: &session::WebUser, st: &AppState) -> Self {
        Chrome {
            theme: u.prefs.theme_str(),
            user: Some(u.label().to_string()),
            admin: u.is_admin(),
            open: st.access == Access::Open,
        }
    }

    /// The signed-in person's avatar letter.
    pub fn initial(&self) -> String {
        initial(self.user.as_deref().unwrap_or(""))
    }

    /// Login and invite pages: nobody is signed in yet.
    pub fn bare(st: &AppState) -> Self {
        Chrome { theme: "auto", user: None, admin: false, open: st.access == Access::Open }
    }
}

pub fn html(t: impl askama::Template) -> Result<Response, crate::error::WebError> {
    t.render()
        .map(|s| axum::response::Html(s).into_response())
        .map_err(|e| crate::error::AppError::Internal(anyhow::anyhow!("template: {e}")).into())
}

/// Whether the request came from HTMX (fragment) or a full page load.
pub fn is_htmx(headers: &HeaderMap) -> bool {
    headers.contains_key("hx-request")
}

/// This server's own base URL as the browser sees it.
pub fn base_url(headers: &HeaderMap, secure: bool) -> String {
    let host = headers.get(HOST).and_then(|v| v.to_str().ok()).unwrap_or("localhost");
    format!("{}://{host}", if secure { "https" } else { "http" })
}

/// A name's first letter or digit, upper case, for an avatar.
pub fn initial(name: &str) -> String {
    name.chars().find(|c| c.is_alphanumeric()).map_or("?".into(), |c| c.to_uppercase().collect())
}

/// The client's address, for throttling. Behind a proxy (declared with
/// `SLOPSEARCH_BEHIND_PROXY`) it is the right-most `X-Forwarded-For` entry:
/// the one the proxy itself appended, which a client cannot forge.
/// Otherwise the socket peer. None in tests, which have neither. Held in
/// memory only, never stored.
pub struct ClientAddr(pub Option<IpAddr>);

impl FromRequestParts<AppState> for ClientAddr {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, Self::Rejection> {
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
        if !st.behind_proxy {
            return Ok(ClientAddr(peer));
        }
        Ok(ClientAddr(forwarded_for(&parts.headers).or(peer)))
    }
}

fn forwarded_for(headers: &HeaderMap) -> Option<IpAddr> {
    // Several headers are one list, in order; the last entry of the last one
    // is what the nearest proxy added.
    headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .next_back()
        .and_then(|s| s.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwarded_for_takes_the_proxys_entry() {
        let mut h = HeaderMap::new();
        assert_eq!(forwarded_for(&h), None);
        h.append("x-forwarded-for", HeaderValue::from_static("6.6.6.6, 203.0.113.7"));
        assert_eq!(forwarded_for(&h), "203.0.113.7".parse().ok());
        h.append("x-forwarded-for", HeaderValue::from_static("198.51.100.2"));
        assert_eq!(forwarded_for(&h), "198.51.100.2".parse().ok());
        h.append("x-forwarded-for", HeaderValue::from_static("not-an-ip"));
        assert_eq!(forwarded_for(&h), None, "garbage counts as unknown, not as the forged entry");
    }

    #[test]
    fn initials() {
        assert_eq!(initial("ada lovelace"), "A");
        assert_eq!(initial("  9lives"), "9");
        assert_eq!(initial(""), "?");
    }
}
