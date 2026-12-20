//! The providers table: settings, sealed keys, the "spent until" mark and
//! monthly usage counts (M2 plan steps 4 and 9). The engine reads it through
//! `Engine::reload`; admin handlers write it.

use std::collections::HashMap;

use anyhow::{Result, bail};
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use slopsearch_core::provider::{KeyRule, Kind};
use sqlx::PgPool;

use crate::clock::{self, Ts};
use crate::crypto::Secrets;

pub const MIN_DEADLINE_MS: i32 = 200;
pub const MAX_DEADLINE_MS: i32 = 3000;

#[derive(Debug, Clone)]
pub struct ProviderRow {
    pub kind: Kind,
    pub enabled: bool,
    pub weight: f64,
    pub deadline_ms: i32,
    /// The decrypted key, when one is saved and readable.
    pub key: Option<String>,
    pub key_saved: bool,
    /// A key is saved but cannot be opened (the secret key changed).
    pub key_unreadable: bool,
    pub monthly_budget: Option<i32>,
    pub spent_until: Option<Timestamp>,
    pub spent_reason: Option<String>,
    /// The decrypted egress proxy URL, when one is saved and readable.
    pub proxy: Option<String>,
    /// A proxy is saved but cannot be opened: the provider is not used
    /// (never a silent fallback to the direct route).
    pub proxy_unreadable: bool,
}

fn aad(kind: Kind) -> Vec<u8> {
    format!("provider:{}:key", kind.slug()).into_bytes()
}

fn proxy_aad(kind: Kind) -> Vec<u8> {
    format!("provider:{}:proxy", kind.slug()).into_bytes()
}

type RowDb = (String, bool, f64, i32, Option<Vec<u8>>, Option<i32>, Option<Ts>, Option<String>, Option<Vec<u8>>);

pub async fn load(pool: &PgPool, secrets: &Secrets) -> Result<Vec<ProviderRow>> {
    let rows: Vec<RowDb> = sqlx::query_as(
        "SELECT kind, enabled, weight, deadline_ms, key_sealed, monthly_budget, spent_until, spent_reason, proxy_sealed
           FROM providers",
    )
    .fetch_all(pool)
    .await?;
    let mut out: Vec<ProviderRow> = rows
        .into_iter()
        .filter_map(|(kind, enabled, weight, deadline_ms, sealed, monthly_budget, spent_until, spent_reason, proxy)| {
            let kind = Kind::from_slug(&kind)?;
            let key = sealed.as_deref().map(|s| secrets.open(s, &aad(kind)));
            let proxy = proxy.as_deref().map(|s| secrets.open(s, &proxy_aad(kind)));
            Some(ProviderRow {
                kind,
                enabled,
                weight,
                deadline_ms,
                key_saved: key.is_some(),
                key_unreadable: matches!(key, Some(Err(_))),
                key: key.and_then(Result::ok),
                monthly_budget,
                spent_until: spent_until.map(|t| t.to_jiff()),
                spent_reason,
                proxy_unreadable: matches!(proxy, Some(Err(_))),
                proxy: proxy.and_then(Result::ok),
            })
        })
        .collect();
    out.sort_by_key(|r| Kind::ALL.iter().position(|k| *k == r.kind));
    Ok(out)
}

pub struct Settings {
    pub enabled: bool,
    pub weight: f64,
    pub deadline_ms: i32,
    pub monthly_budget: Option<i32>,
}

pub async fn save_settings(pool: &PgPool, kind: Kind, s: &Settings) -> Result<()> {
    if !(s.weight > 0.0 && s.weight <= 5.0) {
        bail!("weight must be above 0 and at most 5");
    }
    if !(MIN_DEADLINE_MS..=MAX_DEADLINE_MS).contains(&s.deadline_ms) {
        bail!("the time limit must be between {MIN_DEADLINE_MS} and {MAX_DEADLINE_MS} ms");
    }
    if s.monthly_budget.is_some_and(|b| b < 0) {
        bail!("the monthly budget cannot be negative");
    }
    if s.enabled && kind.key_rule() == KeyRule::Required {
        let has_key: bool = sqlx::query_scalar("SELECT key_sealed IS NOT NULL FROM providers WHERE kind = $1")
            .bind(kind.slug())
            .fetch_one(pool)
            .await?;
        if !has_key {
            bail!("{} needs a key: save one first", kind.name());
        }
    }
    sqlx::query(
        "UPDATE providers SET enabled = $2, weight = $3, deadline_ms = $4, monthly_budget = $5, updated_at = now()
          WHERE kind = $1",
    )
    .bind(kind.slug())
    .bind(s.enabled)
    .bind(s.weight)
    .bind(s.deadline_ms)
    .bind(s.monthly_budget)
    .execute(pool)
    .await?;
    Ok(())
}

/// Keys are opaque tokens: printable ASCII, no spaces.
pub fn check_key(key: &str) -> Result<&str> {
    let k = key.trim();
    if k.is_empty() || k.len() > 512 || !k.bytes().all(|b| b.is_ascii_graphic()) {
        bail!("that does not look like an API key");
    }
    Ok(k)
}

/// Saves (`Some`) or removes (`None`) the key. Removing a required key also
/// turns the provider off.
pub async fn save_key(pool: &PgPool, secrets: &Secrets, kind: Kind, key: Option<&str>) -> Result<()> {
    if kind.key_rule() == KeyRule::NotUsed {
        bail!("{} uses no key", kind.name());
    }
    match key {
        Some(k) => {
            let k = check_key(k)?;
            sqlx::query("UPDATE providers SET key_sealed = $2, updated_at = now() WHERE kind = $1")
                .bind(kind.slug())
                .bind(secrets.seal(k, &aad(kind)))
                .execute(pool)
                .await?;
        }
        None => {
            let off = kind.key_rule() == KeyRule::Required;
            sqlx::query(
                "UPDATE providers SET key_sealed = NULL, enabled = enabled AND NOT $2, updated_at = now() WHERE kind = $1",
            )
            .bind(kind.slug())
            .bind(off)
            .execute(pool)
            .await?;
        }
    }
    Ok(())
}

/// Accepted egress proxy schemes. `socks5h` resolves names at the proxy,
/// so not even DNS leaves from here.
pub const PROXY_SCHEMES: &[&str] = &["socks5h", "socks5", "http", "https"];

/// A proxy URL as the admin typed it: a known scheme, a host, nothing after
/// the authority. Returns it normalized.
pub fn check_proxy(raw: &str) -> Result<String> {
    let u = url::Url::parse(raw.trim()).map_err(|_| anyhow::anyhow!("that is not a proxy URL"))?;
    if !PROXY_SCHEMES.contains(&u.scheme()) {
        bail!("the proxy must start with socks5h://, socks5://, http:// or https://");
    }
    if u.host_str().is_none_or(str::is_empty) {
        bail!("the proxy URL needs a host");
    }
    if u.path() != "/" && !u.path().is_empty() || u.query().is_some() || u.fragment().is_some() {
        bail!("the proxy URL takes only a host and port (and optionally a user and password)");
    }
    let s = u.as_str().trim_end_matches('/').to_string();
    reqwest::Proxy::all(&s).map_err(|_| anyhow::anyhow!("that proxy URL is not usable"))?;
    Ok(s)
}

/// What the admin page shows of a proxy: scheme, host and port, never the
/// credentials.
pub fn proxy_label(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(u) => match (u.host_str(), u.port_or_known_default()) {
            (Some(h), Some(p)) => format!("{}://{h}:{p}", u.scheme()),
            (Some(h), None) => format!("{}://{h}", u.scheme()),
            _ => "(unreadable)".into(),
        },
        Err(_) => "(unreadable)".into(),
    }
}

/// Saves (`Some`) or removes (`None`) the provider's egress proxy.
pub async fn save_proxy(pool: &PgPool, secrets: &Secrets, kind: Kind, proxy: Option<&str>) -> Result<()> {
    let sealed = match proxy {
        Some(p) => Some(secrets.seal(&check_proxy(p)?, &proxy_aad(kind))),
        None => None,
    };
    sqlx::query("UPDATE providers SET proxy_sealed = $2, updated_at = now() WHERE kind = $1")
        .bind(kind.slug())
        .bind(sealed)
        .execute(pool)
        .await?;
    Ok(())
}

/// Instance-wide privacy switches.
pub async fn favicons(pool: &PgPool) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT favicons FROM instance_settings").fetch_one(pool).await?)
}

pub async fn set_favicons(pool: &PgPool, on: bool) -> Result<()> {
    sqlx::query("UPDATE instance_settings SET favicons = $1").bind(on).execute(pool).await?;
    Ok(())
}

pub async fn mark_spent(pool: &PgPool, kind: Kind, until: Timestamp, reason: &str) -> Result<()> {
    sqlx::query("UPDATE providers SET spent_until = $2, spent_reason = $3 WHERE kind = $1")
        .bind(kind.slug())
        .bind(clock::ts(until))
        .bind(reason.chars().take(200).collect::<String>())
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn clear_spent(pool: &PgPool, kind: Kind) -> Result<()> {
    sqlx::query("UPDATE providers SET spent_until = NULL, spent_reason = NULL WHERE kind = $1")
        .bind(kind.slug())
        .execute(pool)
        .await?;
    Ok(())
}

/// The first day of `t`'s month in UTC: budgets and usage rows are monthly.
pub fn month_of(t: Timestamp) -> Date {
    let d = t.to_zoned_datetime(TimeZone::UTC).date();
    d.first_of_month()
}

/// When the month after `t` starts (UTC): how long "spent" lasts.
pub fn next_month_start(t: Timestamp) -> Timestamp {
    let next = month_of(t).last_of_month().tomorrow().unwrap_or(month_of(t));
    next.to_zoned_datetime(TimeZone::UTC).map(|z| z.timestamp()).unwrap_or(t)
}

/// One finished provider call: counted, and remembered when it failed.
pub async fn record(pool: &PgPool, kind: Kind, error: Option<&str>) -> Result<()> {
    sqlx::query(
        "INSERT INTO provider_usage (kind, month, requests, errors, last_error, last_error_at)
              VALUES ($1, $2, 1, $3, $4, CASE WHEN $4::text IS NULL THEN NULL ELSE now() END)
         ON CONFLICT (kind, month) DO UPDATE SET
              requests = provider_usage.requests + 1,
              errors = provider_usage.errors + EXCLUDED.errors,
              last_error = COALESCE(EXCLUDED.last_error, provider_usage.last_error),
              last_error_at = COALESCE(EXCLUDED.last_error_at, provider_usage.last_error_at)",
    )
    .bind(kind.slug())
    .bind(jiff_sqlx::Date::from(month_of(Timestamp::now())))
    .bind(i32::from(error.is_some()))
    .bind(error.map(|e| e.chars().take(200).collect::<String>()))
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct Usage {
    pub requests: i32,
    pub errors: i32,
    pub last_error: Option<String>,
    pub last_error_at: Option<Timestamp>,
}

/// This month's counts per provider.
pub async fn month_usage(pool: &PgPool) -> Result<HashMap<Kind, Usage>> {
    type UsageDb = (String, i32, i32, Option<String>, Option<Ts>);
    let rows: Vec<UsageDb> =
        sqlx::query_as("SELECT kind, requests, errors, last_error, last_error_at FROM provider_usage WHERE month = $1")
            .bind(jiff_sqlx::Date::from(month_of(Timestamp::now())))
            .fetch_all(pool)
            .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(k, requests, errors, last_error, at)| {
            Some((Kind::from_slug(&k)?, Usage { requests, errors, last_error, last_error_at: at.map(|t| t.to_jiff()) }))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn months_are_utc_calendar_months() {
        let t: Timestamp = "2026-12-31T23:30:00-02:00".parse().unwrap();
        assert_eq!(month_of(t).to_string(), "2027-01-01", "already January in UTC");
        let t: Timestamp = "2026-12-18T12:00:00Z".parse().unwrap();
        assert_eq!(month_of(t).to_string(), "2026-12-01");
        assert_eq!(next_month_start(t).to_string(), "2027-01-01T00:00:00Z");
        let feb: Timestamp = "2028-02-29T08:00:00Z".parse().unwrap();
        assert_eq!(next_month_start(feb).to_string(), "2028-03-01T00:00:00Z");
    }

    #[test]
    fn proxies_are_checked_and_labeled_without_credentials() {
        assert_eq!(check_proxy(" socks5h://gluetun:1080 ").unwrap(), "socks5h://gluetun:1080");
        assert_eq!(check_proxy("http://user:pw@proxy.lan:8888/").unwrap(), "http://user:pw@proxy.lan:8888");
        for bad in ["", "gluetun:1080", "ftp://x:21", "socks4://x:1", "http://x:1/path", "http://x:1/?a=b", "http://"] {
            assert!(check_proxy(bad).is_err(), "{bad:?}");
        }
        assert_eq!(proxy_label("http://user:pw@proxy.lan:8888"), "http://proxy.lan:8888");
        assert_eq!(proxy_label("socks5h://gluetun:1080"), "socks5h://gluetun:1080");
        assert_eq!(proxy_label("https://p.example"), "https://p.example:443");
    }

    #[test]
    fn keys_are_checked() {
        assert_eq!(check_key("  BSAabc-123_x  ").unwrap(), "BSAabc-123_x");
        for bad in ["", "   ", "has space", "tab\tkey", "é"] {
            assert!(check_key(bad).is_err(), "{bad:?}");
        }
        assert!(check_key(&"k".repeat(513)).is_err());
    }
}
