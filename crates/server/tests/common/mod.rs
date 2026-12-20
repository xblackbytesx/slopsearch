//! Shared harness: a fresh database per test (dropped at the end), the real
//! router and a tiny browser that keeps its cookies.
#![allow(dead_code)]

pub mod stand_in;

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode, header};
use http_body_util::BodyExt as _;
use slopsearch_core::provider::Kind;
use slopsearch_server::auth::Role;
use slopsearch_server::{Access, AppState, MIGRATOR, router};
use sqlx::postgres::PgPoolOptions;
use sqlx::{AssertSqlSafe, PgPool};
use tower::ServiceExt as _;
use uuid::Uuid;

pub const PASSWORD: &str = "correct horse battery";
pub const SECRET: [u8; 32] = [9u8; 32];

pub struct Db {
    pub pool: PgPool,
    admin: PgPool,
    name: String,
    /// One state for the whole test, like the one server process.
    state: AppState,
    /// The stand-in provider server's `http://host:port`, when used.
    pub stand_in: Option<String>,
}

impl Db {
    /// None (and a SKIP line) when `SLOPSEARCH_TEST_DATABASE_URL` is unset.
    pub async fn new() -> Option<Db> {
        Self::with_access(Access::Open).await
    }

    pub async fn with_access(access: Access) -> Option<Db> {
        Self::build(access, None).await
    }

    /// Providers pointed at a stand-in server (`base` + `/<kind slug>`).
    pub async fn with_stand_in(access: Access, base: &str) -> Option<Db> {
        Self::build(access, Some(base)).await
    }

    async fn build(access: Access, stand_in: Option<&str>) -> Option<Db> {
        let Ok(base) = std::env::var("SLOPSEARCH_TEST_DATABASE_URL") else {
            eprintln!("SKIP: SLOPSEARCH_TEST_DATABASE_URL unset");
            return None;
        };
        let admin = PgPoolOptions::new().max_connections(1).connect(&base).await.unwrap();
        let name = format!("slopsearch_test_{}", Uuid::new_v4().simple());
        sqlx::query(AssertSqlSafe(format!("CREATE DATABASE {name}"))).execute(&admin).await.unwrap();
        let url = format!("{}/{name}", base.rsplit_once('/').unwrap().0);
        let pool = PgPoolOptions::new().max_connections(8).connect(&url).await.unwrap();
        MIGRATOR.run(&pool).await.unwrap();
        // Never the real providers from a test: the default points nowhere.
        let base = stand_in.unwrap_or("http://127.0.0.1:9");
        let bases = Kind::ALL.into_iter().map(|k| (k, format!("{base}/{}", k.slug()))).collect();
        let state = AppState {
            access,
            cookie_secure: false,
            icons: Arc::new(slopsearch_server::icons::Icons::new("test", Some(format!("{base}/icon-src")))),
            ..AppState::with_engine(pool.clone(), &SECRET, "test@example.org", bases)
        };
        state.start().await.unwrap();
        Some(Db { pool, admin, name, state, stand_in: stand_in.map(str::to_string) })
    }

    pub fn app(&self) -> Router {
        router(self.state.clone())
    }

    pub fn state(&self) -> &AppState {
        &self.state
    }

    pub async fn drop(self) {
        self.pool.close().await;
        sqlx::query(AssertSqlSafe(format!("DROP DATABASE {} WITH (FORCE)", self.name)))
            .execute(&self.admin)
            .await
            .unwrap();
    }

    /// A person with a password; returns their id.
    pub async fn person(&self, email: &str, role: Role) -> Uuid {
        let id = slopsearch_server::users::create(&self.pool, email, role).await.unwrap();
        slopsearch_server::users::set_password(&self.pool, email, PASSWORD).await.unwrap();
        id
    }
}

pub struct Resp {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: String,
}

impl Resp {
    pub fn location(&self) -> &str {
        self.headers.get(header::LOCATION).and_then(|v| v.to_str().ok()).unwrap_or("")
    }
}

/// Keeps cookies like a browser: `Set-Cookie` with `Max-Age=0` removes one.
#[derive(Clone)]
pub struct Browser {
    app: Router,
    pub cookies: BTreeMap<String, String>,
}

impl Browser {
    pub fn new(app: Router) -> Self {
        Browser { app, cookies: BTreeMap::new() }
    }

    pub async fn signed_in(app: Router, email: &str) -> Self {
        let mut b = Browser::new(app);
        let r = b.post("/login", &[("email", email), ("password", PASSWORD)]).await;
        assert_eq!(r.status, StatusCode::SEE_OTHER, "login for {email}: {}", r.body);
        b
    }

    pub fn session(&self) -> Option<&String> {
        self.cookies.get("slopsearch_session")
    }

    pub async fn get(&mut self, path: &str) -> Resp {
        self.send(Request::get(path), Body::empty(), None).await
    }

    /// A GET as HTMX sends it, aimed at `target`.
    pub async fn htmx_get(&mut self, path: &str, target: &str) -> Resp {
        self.send(Request::get(path).header("hx-request", "true").header("hx-target", target), Body::empty(), None)
            .await
    }

    pub async fn post(&mut self, path: &str, form: &[(&str, &str)]) -> Resp {
        let body = form.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect::<Vec<_>>().join("&");
        self.send(
            Request::post(path).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded"),
            Body::from(body),
            None,
        )
        .await
    }

    pub async fn send(&mut self, mut req: axum::http::request::Builder, body: Body, origin: Option<&str>) -> Resp {
        req = req.header(header::HOST, "search.test");
        if let Some(o) = origin {
            req = req.header(header::ORIGIN, o);
        }
        if !self.cookies.is_empty() {
            let c = self.cookies.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ");
            req = req.header(header::COOKIE, c);
        }
        let resp = self.app.clone().oneshot(req.body(body).unwrap()).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        for sc in headers.get_all(header::SET_COOKIE).iter().filter_map(|v| v.to_str().ok()) {
            let (pair, attrs) = sc.split_once(';').unwrap_or((sc, ""));
            let (k, v) = pair.split_once('=').unwrap();
            if attrs.contains("Max-Age=0") {
                self.cookies.remove(k);
            } else {
                self.cookies.insert(k.to_string(), v.to_string());
            }
        }
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        Resp { status, headers, body: String::from_utf8_lossy(&bytes).into_owned() }
    }
}

fn encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The stats panel's row for a source (M8), up to the end of its item.
#[allow(dead_code)]
pub fn stats_row<'a>(page: &'a str, name: &str) -> &'a str {
    let needle = format!("<span class=\"stats-source\">{name}</span>");
    let start = page.find(&needle).unwrap_or_else(|| panic!("a stats row for {name}: {page}"));
    let end = start + page[start..].find("</li>").expect("the row ends");
    &page[start..end]
}
