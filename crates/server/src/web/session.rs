//! Web login (Argon2id passwords, cookie sessions) and who is looking at a
//! page: [`Viewer`] (anyone allowed to search), [`WebUser`] (signed in) and
//! [`AdminUser`].
//!
//! Session cookies are random 256-bit values stored only as SHA-256,
//! `HttpOnly`, `Secure` unless configured off, and `SameSite=Lax` rather
//! than Strict: searches arrive from other sites' links and from browser
//! search bars, and a Strict cookie would make those look signed out (and
//! bounce to login on a closed instance). Writes stay safe: every POST is
//! refused cross-site by the Origin check in `web::guard`, and Lax cookies
//! are not sent on cross-site POSTs at all.

use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use axum::extract::FromRequestParts;
use axum::http::header::COOKIE;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Redirect, Response};
use slopsearch_core::prefs::Prefs;
use slopsearch_core::secrets::SESSION_PREFIX;
use sqlx::PgPool;
use uuid::Uuid;

use crate::auth::{Role, new_secret, secret_hash};
use crate::{Access, AppState, clock};

pub const COOKIE_NAME: &str = "slopsearch_session";
/// Anonymous preferences (decision 11). Nothing about them is on the server.
pub const PREFS_COOKIE: &str = "slopsearch_prefs";
const SESSION_DAYS: i64 = 30;
const PREFS_DAYS: i64 = 400;

pub fn hash_password(password: &str) -> String {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default().hash_password(password.as_bytes(), &salt).expect("argon2 hashing").to_string()
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    PasswordHash::new(stored).is_ok_and(|h| Argon2::default().verify_password(password.as_bytes(), &h).is_ok())
}

/// Checks a login; returns the user id. Unknown, disabled and password-less
/// users still pay one Argon2 verification, so timing does not reveal which
/// emails exist.
pub async fn check_login(pool: &PgPool, email: &str, password: &str) -> Result<Option<Uuid>, sqlx::Error> {
    let row: Option<(Uuid, Option<String>)> =
        sqlx::query_as("SELECT id, password_hash FROM users WHERE email = $1 AND disabled_at IS NULL")
            .bind(email.trim().to_lowercase())
            .fetch_optional(pool)
            .await?;
    match row {
        Some((id, Some(hash))) => Ok(verify_password(password, &hash).then_some(id)),
        _ => {
            let _ = verify_password(password, DUMMY_HASH);
            Ok(None)
        }
    }
}

/// A valid Argon2id hash of a random string, for constant-ish login timing.
const DUMMY_HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$9sTbSlTio3Biev89thdrlKKiCaYsjjYVJxGAL3swxpQ";

/// Creates a session; returns the `Set-Cookie` value.
pub async fn create(pool: &PgPool, user: Uuid, secure: bool) -> Result<String, sqlx::Error> {
    let token = new_secret(SESSION_PREFIX);
    sqlx::query("INSERT INTO web_sessions (token_sha256, user_id, expires_at) VALUES ($1, $2, $3)")
        .bind(secret_hash(&token))
        .bind(user)
        .bind(clock::ts(clock::days_from_now(SESSION_DAYS)))
        .execute(pool)
        .await?;
    // Opportunistic cleanup keeps the table small without a scheduler.
    sqlx::query("DELETE FROM web_sessions WHERE expires_at < now()").execute(pool).await?;
    Ok(cookie(COOKIE_NAME, &token, SESSION_DAYS * 86_400, secure))
}

pub async fn destroy(pool: &PgPool, token: &str) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM web_sessions WHERE token_sha256 = $1").bind(secret_hash(token)).execute(pool).await?;
    Ok(())
}

pub fn cookie(name: &str, value: &str, max_age: i64, secure: bool) -> String {
    format!("{name}={value}; Path=/; Max-Age={max_age}; HttpOnly; SameSite=Lax{}", if secure { "; Secure" } else { "" })
}

/// The `Set-Cookie` value that stores anonymous preferences.
pub fn prefs_cookie(p: &Prefs, secure: bool) -> String {
    cookie(PREFS_COOKIE, &p.to_cookie(), PREFS_DAYS * 86_400, secure)
}

fn read_cookie(parts: &Parts, name: &str) -> Option<String> {
    parts
        .headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

pub fn session_token(parts: &Parts) -> Option<String> {
    read_cookie(parts, COOKIE_NAME).filter(|v| slopsearch_core::secrets::is_shaped(v, SESSION_PREFIX))
}

/// A signed-in browser user.
#[derive(Debug, Clone)]
pub struct WebUser {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub role: Role,
    pub prefs: Prefs,
    pub token: String,
}

impl WebUser {
    pub fn is_admin(&self) -> bool {
        self.role == Role::Admin
    }

    /// Display name, else the email.
    pub fn label(&self) -> &str {
        if self.name.is_empty() { &self.email } else { &self.name }
    }

    /// The session's user, or None for a missing, expired or ended session.
    async fn load(parts: &Parts, st: &AppState) -> Result<Option<WebUser>, sqlx::Error> {
        let Some(token) = session_token(parts) else { return Ok(None) };
        let row: Option<(Uuid, String, String, String, serde_json::Value)> = sqlx::query_as(
            "SELECT u.id, u.email, u.display_name, u.role, u.prefs FROM web_sessions s JOIN users u ON u.id = s.user_id
              WHERE s.token_sha256 = $1 AND s.expires_at > now() AND u.disabled_at IS NULL",
        )
        .bind(secret_hash(&token))
        .fetch_optional(&st.pool)
        .await?;
        Ok(row.map(|(id, email, name, role, prefs)| WebUser {
            id,
            email,
            name,
            role: Role::parse(&role),
            prefs: Prefs::from_json(&prefs),
            token,
        }))
    }
}

pub struct ToLogin {
    htmx: bool,
    /// A program asked for JSON: a login page is no use to it.
    json: bool,
}

impl IntoResponse for ToLogin {
    fn into_response(self) -> Response {
        if self.json {
            super::json::problem(axum::http::StatusCode::UNAUTHORIZED, "this instance needs an account")
        } else if self.htmx {
            // A redirect would be followed by the XHR and swapped into a
            // fragment; tell HTMX to navigate the whole page instead.
            ([("hx-redirect", "/login")], "").into_response()
        } else {
            Redirect::to("/login").into_response()
        }
    }
}

impl FromRequestParts<AppState> for WebUser {
    type Rejection = ToLogin;

    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, Self::Rejection> {
        let htmx = parts.headers.contains_key("hx-request");
        WebUser::load(parts, st).await.ok().flatten().ok_or(ToLogin { htmx, json: false })
    }
}

/// Whoever may use the search pages: anyone on an open instance, signed-in
/// people only on a closed one (decision 11). Preferences come from the
/// account when signed in, else from the cookie.
pub struct Viewer {
    pub user: Option<WebUser>,
    pub prefs: Prefs,
}

impl FromRequestParts<AppState> for Viewer {
    type Rejection = ToLogin;

    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, Self::Rejection> {
        let htmx = parts.headers.contains_key("hx-request");
        // A database hiccup reads as signed out: on an open instance the
        // page still works, on a closed one it asks for a login.
        let user = WebUser::load(parts, st).await.ok().flatten();
        match user {
            Some(u) => Ok(Viewer { prefs: u.prefs.clone(), user: Some(u) }),
            None if st.access == Access::Closed => Err(ToLogin { htmx, json: super::json::wanted(&parts.uri) }),
            None => Ok(Viewer {
                user: None,
                prefs: read_cookie(parts, PREFS_COOKIE).map(|c| Prefs::from_cookie(&c)).unwrap_or_default(),
            }),
        }
    }
}

/// A signed-in admin. Anyone else gets 403.
pub struct AdminUser(pub WebUser);

pub enum AdminRejection {
    Login(ToLogin),
    Forbidden,
}

impl IntoResponse for AdminRejection {
    fn into_response(self) -> Response {
        match self {
            AdminRejection::Login(l) => l.into_response(),
            AdminRejection::Forbidden => {
                crate::error::WebError(crate::error::AppError::Forbidden("only an admin can do that".into()))
                    .into_response()
            }
        }
    }
}

impl FromRequestParts<AppState> for AdminUser {
    type Rejection = AdminRejection;

    async fn from_request_parts(parts: &mut Parts, st: &AppState) -> Result<Self, Self::Rejection> {
        let u = WebUser::from_request_parts(parts, st).await.map_err(AdminRejection::Login)?;
        if u.is_admin() { Ok(AdminUser(u)) } else { Err(AdminRejection::Forbidden) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_hash_and_verify() {
        let h = hash_password("correct horse");
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_password("correct horse", &h));
        assert!(!verify_password("wrong", &h));
        assert!(!verify_password("x", "not a hash"));
        assert!(PasswordHash::new(DUMMY_HASH).is_ok(), "the timing dummy must parse");
    }

    #[test]
    fn cookie_flags() {
        assert_eq!(
            cookie(COOKIE_NAME, "abc", 60, true),
            "slopsearch_session=abc; Path=/; Max-Age=60; HttpOnly; SameSite=Lax; Secure"
        );
        assert!(!cookie(COOKIE_NAME, "abc", 60, false).contains("Secure"));
    }
}
