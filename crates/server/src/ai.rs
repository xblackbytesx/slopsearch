//! AI connections, models and settings (M4 plan step 1). Connections are
//! OpenAI-compatible servers (Converge, llama-swap, OpenRouter); the base URL
//! is the API root, `/v1` included, as those servers document it.

use anyhow::{Result, bail};
use serde::Deserialize;
use sqlx::PgPool;
use uuid::Uuid;

use crate::crypto::Secrets;

#[derive(Debug, Clone)]
pub struct Connection {
    pub id: Uuid,
    pub name: String,
    pub base_url: String,
    pub key: Option<String>,
    pub key_saved: bool,
    pub key_unreadable: bool,
    pub first_token_secs: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub connection_id: Uuid,
    pub model: String,
    pub enabled: bool,
}

impl Model {
    /// The id people's preferences store: `<connection id>:<model>`.
    pub fn pref_id(&self) -> String {
        format!("{}:{}", self.connection_id, self.model)
    }
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub default: Option<(Uuid, String)>,
    pub per_ip_hour: i32,
    pub daily_cap: i32,
    pub salt: String,
}

fn aad(id: Uuid) -> Vec<u8> {
    format!("ai:{id}:key").into_bytes()
}

/// An API root: http(s), a host, no query; trailing slash dropped.
pub fn check_base(raw: &str) -> Result<String> {
    let u = url::Url::parse(raw.trim()).map_err(|_| anyhow::anyhow!("that is not a URL"))?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none_or(str::is_empty) {
        bail!("the base URL must start with http:// or https:// and name a host");
    }
    if u.query().is_some() || u.fragment().is_some() || !u.username().is_empty() || u.password().is_some() {
        bail!("the base URL takes no query, fragment or credentials (put the key in the key field)");
    }
    Ok(u.as_str().trim_end_matches('/').to_string())
}

pub async fn connections(pool: &PgPool, secrets: &Secrets) -> Result<Vec<Connection>> {
    type Row = (Uuid, String, String, Option<Vec<u8>>, i32);
    let rows: Vec<Row> =
        sqlx::query_as("SELECT id, name, base_url, key_sealed, first_token_secs FROM ai_connections ORDER BY name")
            .fetch_all(pool)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(id, name, base_url, sealed, first_token_secs)| {
            let key = sealed.as_deref().map(|s| secrets.open(s, &aad(id)));
            Connection {
                id,
                name,
                base_url,
                key_saved: key.is_some(),
                key_unreadable: matches!(key, Some(Err(_))),
                key: key.and_then(Result::ok),
                first_token_secs,
            }
        })
        .collect())
}

pub async fn create_connection(
    pool: &PgPool,
    secrets: &Secrets,
    name: &str,
    base_url: &str,
    key: Option<&str>,
    first_token_secs: i32,
) -> Result<Uuid> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 60 {
        bail!("give the connection a name of at most 60 characters");
    }
    if !(5..=300).contains(&first_token_secs) {
        bail!("the first-text wait must be 5 to 300 seconds");
    }
    let base = check_base(base_url)?;
    let id = Uuid::new_v4();
    let sealed = match key.map(str::trim).filter(|k| !k.is_empty()) {
        Some(k) => Some(secrets.seal(crate::providers::check_key(k)?, &aad(id))),
        None => None,
    };
    let r = sqlx::query(
        "INSERT INTO ai_connections (id, name, base_url, key_sealed, first_token_secs) VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(id)
    .bind(name)
    .bind(&base)
    .bind(sealed)
    .bind(first_token_secs)
    .execute(pool)
    .await;
    match r {
        Ok(_) => Ok(id),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => bail!("a connection with that name exists"),
        Err(e) => Err(e.into()),
    }
}

pub async fn delete_connection(pool: &PgPool, id: Uuid) -> Result<()> {
    sqlx::query("DELETE FROM ai_connections WHERE id = $1").bind(id).execute(pool).await?;
    // The default pointed at it: ON DELETE SET NULL cleared the connection;
    // clear the model name with it.
    sqlx::query("UPDATE instance_settings SET ai_model = NULL WHERE ai_connection_id IS NULL").execute(pool).await?;
    Ok(())
}

pub async fn models(pool: &PgPool) -> Result<Vec<Model>> {
    let rows: Vec<(Uuid, String, bool)> =
        sqlx::query_as("SELECT connection_id, model, enabled FROM ai_models ORDER BY model").fetch_all(pool).await?;
    Ok(rows.into_iter().map(|(connection_id, model, enabled)| Model { connection_id, model, enabled }).collect())
}

#[derive(Deserialize)]
struct ModelList {
    data: Vec<ModelEntry>,
}
#[derive(Deserialize)]
struct ModelEntry {
    id: String,
}

/// `GET <base>/models`: adds new models (off for people), keeps the rest.
/// Returns how many the server listed.
pub async fn import_models(pool: &PgPool, http: &reqwest::Client, c: &Connection) -> Result<usize> {
    if c.key_unreadable {
        bail!("the saved key cannot be decrypted; save the connection again");
    }
    let mut req = http.get(format!("{}/models", c.base_url)).timeout(std::time::Duration::from_secs(15));
    if let Some(k) = &c.key {
        req = req.bearer_auth(k);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| anyhow::anyhow!(if e.is_connect() { "could not connect" } else { "the request failed" }))?;
    if !resp.status().is_success() {
        bail!("the server answered HTTP {}", resp.status().as_u16());
    }
    let list: ModelList = resp.json().await.map_err(|_| anyhow::anyhow!("the model list was unreadable"))?;
    let ids: Vec<String> =
        list.data.into_iter().map(|m| m.id).filter(|m| !m.is_empty() && m.chars().count() <= 200).collect();
    for m in &ids {
        sqlx::query("INSERT INTO ai_models (connection_id, model) VALUES ($1, $2) ON CONFLICT DO NOTHING")
            .bind(c.id)
            .bind(m)
            .execute(pool)
            .await?;
    }
    Ok(ids.len())
}

pub async fn set_model_enabled(pool: &PgPool, connection: Uuid, model: &str, enabled: bool) -> Result<()> {
    sqlx::query("UPDATE ai_models SET enabled = $3 WHERE connection_id = $1 AND model = $2")
        .bind(connection)
        .bind(model)
        .bind(enabled)
        .execute(pool)
        .await?;
    Ok(())
}

/// Makes `(connection, model)` the default (and lets people use it), or
/// turns AI answers off with `None`.
pub async fn set_default(pool: &PgPool, default: Option<(Uuid, &str)>) -> Result<()> {
    if let Some((c, m)) = default {
        let n = sqlx::query("UPDATE ai_models SET enabled = true WHERE connection_id = $1 AND model = $2")
            .bind(c)
            .bind(m)
            .execute(pool)
            .await?
            .rows_affected();
        if n == 0 {
            bail!("import the model first");
        }
    }
    sqlx::query("UPDATE instance_settings SET ai_connection_id = $1, ai_model = $2")
        .bind(default.map(|d| d.0))
        .bind(default.map(|d| d.1))
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn settings(pool: &PgPool) -> Result<Settings> {
    let (c, m, per_ip_hour, daily_cap, salt): (Option<Uuid>, Option<String>, i32, i32, String) = sqlx::query_as(
        "SELECT ai_connection_id, ai_model, ai_per_ip_hour, ai_daily_cap, ai_salt FROM instance_settings",
    )
    .fetch_one(pool)
    .await?;
    Ok(Settings { default: c.zip(m), per_ip_hour, daily_cap, salt })
}

pub async fn set_limits(pool: &PgPool, per_ip_hour: i32, daily_cap: i32) -> Result<()> {
    if per_ip_hour < 0 || daily_cap < 0 || per_ip_hour > 10_000 || daily_cap > 1_000_000 {
        bail!("limits must be whole numbers from 0");
    }
    sqlx::query("UPDATE instance_settings SET ai_per_ip_hour = $1, ai_daily_cap = $2")
        .bind(per_ip_hour)
        .bind(daily_cap)
        .execute(pool)
        .await?;
    Ok(())
}

/// Fresh answers started today (UTC), and failures.
pub async fn today(pool: &PgPool) -> Result<(i32, i32)> {
    Ok(sqlx::query_as("SELECT answers, failures FROM ai_usage WHERE day = (now() AT TIME ZONE 'utc')::date")
        .fetch_optional(pool)
        .await?
        .unwrap_or((0, 0)))
}

pub async fn count_answer(pool: &PgPool, failed: bool) -> Result<()> {
    let col = if failed { "failures" } else { "answers" };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO ai_usage (day, {col}) VALUES ((now() AT TIME ZONE 'utc')::date, 1)
         ON CONFLICT (day) DO UPDATE SET {col} = ai_usage.{col} + 1"
    )))
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_urls_are_checked() {
        assert_eq!(check_base(" https://converge.example.org/v1/ ").unwrap(), "https://converge.example.org/v1");
        assert_eq!(check_base("http://llama-swap:8080/v1").unwrap(), "http://llama-swap:8080/v1");
        for bad in ["", "converge/v1", "ftp://x/v1", "https://x/v1?key=1", "https://user:pw@x/v1", "http://"] {
            assert!(check_base(bad).is_err(), "{bad:?}");
        }
    }
}
