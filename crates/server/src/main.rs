use std::net::SocketAddr;

use anyhow::{Result, bail};
use slopsearch_server::auth::Role;
use slopsearch_server::config::Config;
use slopsearch_server::{AppState, MIGRATOR, router, users};
use sqlx::postgres::PgPoolOptions;
use tracing_subscriber::EnvFilter;

const USAGE: &str = "usage:
  slopsearch [serve]
  slopsearch create-admin <email>   (then set its password)
  slopsearch set-password <email>   (reads the password from stdin)";

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")))
        .init();
    let cfg = Config::from_env()?;
    let pool = PgPoolOptions::new().max_connections(10).connect(&cfg.database_url).await?;
    MIGRATOR.run(&pool).await?;

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] | ["serve"] => {
            let state = AppState {
                access: cfg.access,
                cookie_secure: cfg.cookie_secure,
                public_url: cfg.public_url.clone(),
                behind_proxy: cfg.behind_proxy,
                ..AppState::with_engine(pool, &cfg.secret_key, &cfg.contact, Default::default())
            };
            state.start().await?;
            // Expired AI answers go hourly.
            let answers = state.answers.clone();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(3600));
                loop {
                    tick.tick().await;
                    match answers.sweep().await {
                        Ok(n) if n > 0 => tracing::info!(deleted = n, "expired AI answers swept"),
                        Ok(_) => {}
                        Err(e) => tracing::warn!(error = %e, "AI answer sweep failed"),
                    }
                }
            });
            // Search stats: counts go to Postgres every minute, old days hourly.
            let stats = state.stats.clone();
            tokio::spawn(async move {
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
                let mut minutes = 0u32;
                loop {
                    tick.tick().await;
                    if let Err(e) = stats.flush().await {
                        tracing::warn!(error = %e, "stats flush failed; kept for the next minute");
                    }
                    if minutes.is_multiple_of(60)
                        && let Err(e) = stats.sweep().await
                    {
                        tracing::warn!(error = %e, "stats sweep failed");
                    }
                    minutes = minutes.wrapping_add(1);
                }
            });
            let stats = state.stats.clone();
            let app = router(state);
            let listener = tokio::net::TcpListener::bind(&cfg.bind).await?;
            tracing::info!(bind = %cfg.bind, access = ?cfg.access, "listening");
            axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>())
                .with_graceful_shutdown(shutdown())
                .await?;
            // The last minute's counts.
            if let Err(e) = stats.flush().await {
                tracing::warn!(error = %e, "stats flush at shutdown failed");
            }
        }
        ["create-admin", email] => {
            let id = users::create(&pool, email, Role::Admin).await?;
            println!("created admin {email} ({id}); now run set-password {email}");
        }
        ["set-password", email] => {
            // stdin, never argv: argv lands in shell history and `ps`.
            eprint!("New password for {email}: ");
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            users::set_password(&pool, email, line.trim_end_matches(['\r', '\n'])).await?;
            println!("password set; web sessions for {email} were ended");
        }
        _ => bail!("{USAGE}"),
    }
    Ok(())
}

/// Ctrl-C, or SIGTERM from `docker stop`: in-flight requests finish first.
async fn shutdown() {
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term => {}
    }
}
