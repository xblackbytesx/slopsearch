//! slopsearch server library: the router and stores, split from `main` so
//! integration tests drive the real app.

pub mod ai;
pub mod answers;
pub mod auth;
pub mod clock;
pub mod config;
pub mod crypto;
pub mod engine;
pub mod error;
pub mod icons;
pub mod infobox;
pub mod limits;
pub mod providers;
pub mod sites;
pub mod stats;
pub mod users;
pub mod web;

use std::sync::Arc;

use axum::Router;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::get;
use sqlx::PgPool;
use tower_http::compression::CompressionLayer;
use tower_http::trace::TraceLayer;

pub use config::Access;

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    /// `SLOPSEARCH_ACCESS`: open (anyone searches) or closed (accounts only).
    pub access: Access,
    /// `Secure` on cookies (and https in invite links).
    pub cookie_secure: bool,
    /// `SLOPSEARCH_PUBLIC_URL`, for invite links and OpenSearch.
    pub public_url: Option<String>,
    /// Trust the right-most `X-Forwarded-For` entry (see `Config`).
    pub behind_proxy: bool,
    /// Login throttling, shared by every request.
    pub logins: Arc<limits::LoginLimiter>,
    /// Provider and LLM keys at rest.
    pub secrets: Arc<crypto::Secrets>,
    /// Providers, fan-out and the result cache. Call `start` before serving.
    pub engine: Arc<engine::Engine>,
    /// Anonymous fresh searches per address (open mode).
    pub searches: Arc<limits::SearchLimiter>,
    /// Site icons beside results (off unless the admin turns them on).
    pub icons: Arc<icons::Icons>,
    /// AI answers: connections, the answer cache, streams, limits.
    pub answers: Arc<answers::Answers>,
    /// Instance-wide site rules and bangs.
    pub sites: Arc<sites::Sites>,
    /// Wikipedia summaries beside the results.
    pub infobox: Arc<infobox::Infobox>,
    /// Search and AI answer counts per day (M8).
    pub stats: Arc<stats::Stats>,
}

impl AppState {
    pub fn new(pool: PgPool, secret_key: &[u8; 32]) -> Self {
        Self::with_engine(pool, secret_key, engine::DEFAULT_CONTACT, Default::default())
    }

    /// `contact` goes in the providers' User-Agent; `bases` points
    /// providers elsewhere (tests).
    pub fn with_engine(
        pool: PgPool,
        secret_key: &[u8; 32],
        contact: &str,
        bases: std::collections::HashMap<slopsearch_core::provider::Kind, String>,
    ) -> Self {
        let secrets = Arc::new(crypto::Secrets::new(secret_key));
        let stats = Arc::new(stats::Stats::new(pool.clone()));
        Self {
            engine: Arc::new(engine::Engine::new(pool.clone(), secrets.clone(), contact, bases, stats.clone())),
            searches: Arc::new(limits::SearchLimiter::default()),
            icons: Arc::new(icons::Icons::new(&engine::user_agent(contact), None)),
            answers: Arc::new(answers::Answers::new(
                pool.clone(),
                secrets.clone(),
                &engine::user_agent(contact),
                stats.clone(),
            )),
            stats,
            sites: Arc::new(sites::Sites::new(pool.clone())),
            infobox: Arc::new(infobox::Infobox::default()),
            pool,
            access: Access::Open,
            cookie_secure: true,
            public_url: None,
            behind_proxy: false,
            logins: Arc::new(limits::LoginLimiter::default()),
            secrets,
        }
    }

    /// Loads the providers and privacy switches before serving.
    pub async fn start(&self) -> anyhow::Result<()> {
        self.icons.set_enabled(providers::favicons(&self.pool).await?);
        self.answers.reload().await?;
        self.sites.reload().await?;
        self.engine.reload().await
    }

    /// This server as browsers reach it.
    pub fn public_base(&self, headers: &HeaderMap) -> String {
        self.public_url.clone().unwrap_or_else(|| web::base_url(headers, self.cookie_secure))
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/healthz", get(healthz))
        .merge(web::routes())
        .layer(CompressionLayer::new())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn healthz(State(st): State<AppState>) -> Result<&'static str, error::WebError> {
    sqlx::query("SELECT 1").execute(&st.pool).await?;
    Ok("ok")
}
