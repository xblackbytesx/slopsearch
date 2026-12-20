//! AI answers (M4 plan steps 4 to 9). A results page registers a job (query,
//! region, model, the top results) under the answer's cache key; the card's
//! event stream then serves it from Postgres, joins an answer already being
//! written, or starts one, within the limits.

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use jiff::Timestamp;
use slopsearch_core::ai::{self, Chunk, Source};
use sqlx::PgPool;
use tokio::sync::watch;
use uuid::Uuid;

use crate::ai::{Connection, Model};
use crate::clock::{self, Ts};
use crate::crypto::Secrets;
use crate::stats::Stats;

/// The whole answer must arrive within this, whatever the model.
pub const TOTAL: Duration = Duration::from_secs(120);
/// A results page's job waits this long for its card to connect.
const JOB_TTL: Duration = Duration::from_secs(15 * 60);

/// A model people can be answered by.
#[derive(Debug, Clone)]
pub struct Resolved {
    pub connection: Arc<Connection>,
    pub model: String,
}

impl Resolved {
    pub fn pref_id(&self) -> String {
        format!("{}:{}", self.connection.id, self.model)
    }

    /// The server's host, for the privacy text.
    pub fn host(&self) -> String {
        url::Url::parse(&self.connection.base_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default()
    }
}

#[derive(Default)]
struct Config {
    default: Option<Resolved>,
    /// The models people may pick, default included.
    enabled: Vec<Resolved>,
    per_ip_hour: i32,
    daily_cap: i32,
    salt: String,
}

pub struct Job {
    pub query: String,
    pub region: String,
    pub model: Resolved,
    pub sources: Vec<Source>,
    /// One-time Regenerate tokens (handed out by a POST, spent by the stream).
    fresh: Mutex<HashSet<String>>,
}

/// The answer so far, as every listener sees it.
#[derive(Clone, Default)]
pub struct Snap {
    pub text: Arc<String>,
    pub thinking: bool,
    pub end: Option<End>,
    /// Time to the first words, and to the end (M8 plan step 7).
    pub first_ms: Option<u64>,
    pub total_ms: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum End {
    Done,
    Failed(String),
}

pub struct Cached {
    pub answer: String,
    pub sources: Vec<Source>,
    pub created_at: Timestamp,
}

/// Who is starting an answer (decision 11).
pub enum Gate {
    /// Signed in (or a closed instance): counted, not limited.
    Account,
    /// Anonymous on an open instance: the daily cap and the per-address limit.
    Anonymous { addr: Option<IpAddr>, cap_reached: bool },
}

pub enum Start {
    Join(watch::Receiver<Snap>),
    Started(watch::Receiver<Snap>),
    Denied(&'static str),
}

pub struct Answers {
    pool: PgPool,
    secrets: Arc<Secrets>,
    http: reqwest::Client,
    config: ArcSwap<Config>,
    jobs: moka::sync::Cache<String, Arc<Job>>,
    flights: Mutex<HashMap<String, watch::Receiver<Snap>>>,
    per_ip: Mutex<HashMap<Option<IpAddr>, (f64, Instant)>>,
    stats: Arc<Stats>,
}

impl Answers {
    pub fn new(pool: PgPool, secrets: Arc<Secrets>, user_agent: &str, stats: Arc<Stats>) -> Self {
        Answers {
            pool,
            secrets,
            // No overall timeout here: answers stream; deadlines are per call.
            http: crate::engine::http_client(user_agent),
            config: ArcSwap::from_pointee(Config::default()),
            jobs: moka::sync::Cache::builder().max_capacity(20_000).time_to_live(JOB_TTL).build(),
            flights: Mutex::new(HashMap::new()),
            per_ip: Mutex::new(HashMap::new()),
            stats,
        }
    }

    /// Counts a cached answer served (the stream handler serves it).
    pub fn count_cached(&self, job: &Job) {
        self.stats.ai_cached(&job.model.model);
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    /// Reads connections, models and settings; call after every admin write.
    pub async fn reload(&self) -> anyhow::Result<()> {
        let conns: HashMap<Uuid, Arc<Connection>> = crate::ai::connections(&self.pool, &self.secrets)
            .await?
            .into_iter()
            .filter(|c| !c.key_unreadable)
            .map(|c| (c.id, Arc::new(c)))
            .collect();
        let models = crate::ai::models(&self.pool).await?;
        let s = crate::ai::settings(&self.pool).await?;
        let resolve =
            |m: &Model| conns.get(&m.connection_id).map(|c| Resolved { connection: c.clone(), model: m.model.clone() });
        let default = s
            .default
            .as_ref()
            .and_then(|(c, m)| conns.get(c).map(|c| Resolved { connection: c.clone(), model: m.clone() }));
        let enabled = models.iter().filter(|m| m.enabled).filter_map(resolve).collect();
        self.config.store(Arc::new(Config {
            default,
            enabled,
            per_ip_hour: s.per_ip_hour,
            daily_cap: s.daily_cap,
            salt: s.salt,
        }));
        Ok(())
    }

    /// The default model, when AI answers are on.
    pub fn default_model(&self) -> Option<Resolved> {
        self.config.load().default.clone()
    }

    /// The models people may pick (for Settings).
    pub fn choices(&self) -> Vec<Resolved> {
        self.config.load().enabled.clone()
    }

    /// The model for someone whose preference is `pref` (`<connection>:<model>`
    /// or empty); the default when it is unknown or no longer enabled.
    pub fn resolve(&self, pref: &str) -> Option<Resolved> {
        let c = self.config.load();
        c.default.as_ref()?;
        c.enabled.iter().find(|r| !pref.is_empty() && r.pref_id() == pref).cloned().or_else(|| c.default.clone())
    }

    /// Registers the answer job for a results page; returns its key.
    pub fn prepare(&self, query: &str, region: &str, model: Resolved, sources: Vec<Source>) -> String {
        let key = ai::cache_key(&self.config.load().salt, query, region, &model.pref_id());
        self.jobs.insert(
            key.clone(),
            Arc::new(Job { query: query.into(), region: region.into(), model, sources, fresh: Mutex::default() }),
        );
        key
    }

    pub fn job(&self, key: &str) -> Option<Arc<Job>> {
        self.jobs.get(key)
    }

    /// A Regenerate token for `key`'s next stream.
    pub fn regenerate_token(&self, job: &Job) -> String {
        let t = crate::auth::new_secret("");
        job.fresh.lock().expect("lock").insert(t.clone());
        t
    }

    /// Spends a Regenerate token.
    pub fn take_token(&self, job: &Job, token: &str) -> bool {
        job.fresh.lock().expect("lock").remove(token)
    }

    pub async fn cached(&self, key: &str) -> anyhow::Result<Option<Cached>> {
        let row: Option<(String, serde_json::Value, Ts)> =
            sqlx::query_as("SELECT answer, sources, created_at FROM ai_answers WHERE key = $1 AND expires_at > now()")
                .bind(key)
                .fetch_optional(&self.pool)
                .await?;
        Ok(row.map(|(answer, sources, created)| Cached {
            answer,
            sources: serde_json::from_value(sources).unwrap_or_default(),
            created_at: created.to_jiff(),
        }))
    }

    /// Whether the instance's daily number of fresh answers is used up
    /// (decision 11; it stops anonymous visitors only).
    pub async fn cap_reached(&self) -> anyhow::Result<bool> {
        let cap = self.config.load().daily_cap;
        let (today, _) = crate::ai::today(&self.pool).await?;
        Ok(today >= cap)
    }

    fn take_ip_token(&self, addr: Option<IpAddr>) -> bool {
        let per_hour = f64::from(self.config.load().per_ip_hour);
        if per_hour <= 0.0 {
            return false;
        }
        let rate = per_hour / 3600.0;
        let now = Instant::now();
        let mut map = self.per_ip.lock().expect("lock");
        if map.len() > 10_000 {
            map.retain(|_, (t, at)| *t + now.duration_since(*at).as_secs_f64() * rate < per_hour);
        }
        let (tokens, at) = map.entry(addr).or_insert((per_hour, now));
        *tokens = (*tokens + now.duration_since(*at).as_secs_f64() * rate).min(per_hour);
        *at = now;
        if *tokens >= 1.0 {
            *tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// Joins the answer being written for `key` (always free), or starts
    /// one within the limits.
    pub fn start_or_join(self: &Arc<Self>, key: &str, job: Arc<Job>, gate: Gate) -> Start {
        let mut flights = self.flights.lock().expect("lock");
        if let Some(rx) = flights.get(key) {
            self.stats.ai_joined(&job.model.model);
            return Start::Join(rx.clone());
        }
        if let Gate::Anonymous { addr, cap_reached } = gate {
            if cap_reached {
                return Start::Denied("AI answers are resting for today; the results are unaffected.");
            }
            if !self.take_ip_token(addr) {
                return Start::Denied("You have asked for many AI answers in the last hour; try again later.");
            }
        }
        let (tx, rx) = watch::channel(Snap::default());
        flights.insert(key.to_string(), rx.clone());
        drop(flights);
        let me = self.clone();
        let key = key.to_string();
        tokio::spawn(async move {
            let started = Instant::now();
            let end = me.generate(&job, &tx, started).await;
            let failed = end.is_err();
            let total_ms = started.elapsed().as_millis() as u64;
            let first_ms = tx.borrow().first_ms;
            me.stats.ai_fresh(&job.model.model, failed, first_ms, total_ms);
            let text = tx.borrow().text.clone();
            if let Ok(()) = end
                && let Some(ttl) =
                    ai::freshness(&job.query, Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::UTC).year().into())
                        .ttl_secs()
                && let Err(e) = me.store(&key, &job, &text, ttl).await
            {
                tracing::warn!(error = %e, "could not cache the answer");
            }
            if let Err(e) = crate::ai::count_answer(&me.pool, failed).await {
                tracing::warn!(error = %e, "could not count the answer");
            }
            // Listeners see the end before the flight disappears.
            tx.send_modify(|s| {
                s.total_ms = Some(total_ms);
                s.end = Some(end.err().map_or(End::Done, End::Failed));
            });
            me.flights.lock().expect("lock").remove(&key);
        });
        Start::Started(rx)
    }

    async fn store(&self, key: &str, job: &Job, text: &str, ttl: u64) -> anyhow::Result<()> {
        let expires = Timestamp::now() + Duration::from_secs(ttl);
        let sources: Vec<serde_json::Value> =
            job.sources.iter().map(|s| serde_json::json!({"url": s.url, "title": s.title})).collect();
        sqlx::query(
            "INSERT INTO ai_answers (key, model, answer, sources, created_at, expires_at)
                  VALUES ($1, $2, $3, $4, now(), $5)
             ON CONFLICT (key) DO UPDATE SET model = EXCLUDED.model, answer = EXCLUDED.answer,
                  sources = EXCLUDED.sources, created_at = now(), expires_at = EXCLUDED.expires_at",
        )
        .bind(key)
        .bind(&job.model.model)
        .bind(text)
        .bind(serde_json::Value::Array(sources))
        .bind(clock::ts(expires))
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Deletes expired answers (hourly, from `main`).
    pub async fn sweep(&self) -> anyhow::Result<u64> {
        Ok(sqlx::query("DELETE FROM ai_answers WHERE expires_at <= now()").execute(&self.pool).await?.rows_affected())
    }

    /// Writes one answer into `tx`. Errors are worded for the card.
    async fn generate(&self, job: &Job, tx: &watch::Sender<Snap>, began: Instant) -> Result<(), String> {
        let (system, user) = ai::prompt(&job.query, &job.region, &job.sources);
        let body = serde_json::json!({
            "model": job.model.model,
            "stream": true,
            "max_tokens": ai::MAX_TOKENS,
            "temperature": ai::TEMPERATURE,
            "messages": [{"role": "system", "content": system}, {"role": "user", "content": user}],
        });
        let c = &job.model.connection;
        let started = tokio::time::Instant::now();
        let first_deadline = started + Duration::from_secs(c.first_token_secs.max(1) as u64);
        let total_deadline = started + TOTAL;
        let mut req = self.http.post(format!("{}/chat/completions", c.base_url)).json(&body);
        if let Some(k) = &c.key {
            req = req.bearer_auth(k);
        }
        let slow = || "The model took too long to answer.".to_string();
        let mut resp = match tokio::time::timeout_at(first_deadline, req.send()).await {
            Err(_) => return Err(slow()),
            Ok(Err(e)) if e.is_connect() => return Err("The AI server could not be reached.".into()),
            Ok(Err(_)) => return Err("The request to the AI server failed.".into()),
            Ok(Ok(r)) => r,
        };
        match resp.status().as_u16() {
            200..=299 => {}
            429 => return Err("The AI server is busy; try again in a minute.".into()),
            s => return Err(format!("The AI server answered HTTP {s}.")),
        }
        let mut buf: Vec<u8> = Vec::new();
        let mut text = String::new();
        loop {
            let deadline = if text.is_empty() { first_deadline } else { total_deadline };
            let chunk = match tokio::time::timeout_at(deadline, resp.chunk()).await {
                Err(_) => return Err(slow()),
                Ok(Err(_)) => return Err("The answer broke off.".into()),
                Ok(Ok(None)) => break,
                Ok(Ok(Some(c))) => c,
            };
            buf.extend_from_slice(&chunk);
            let mut finished = false;
            while let Some(nl) = buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buf.drain(..=nl).collect();
                let line = String::from_utf8_lossy(&line);
                let Some(data) = line.trim_end().strip_prefix("data:") else { continue };
                match ai::parse_chunk(data) {
                    Chunk::Text(t) => {
                        text.push_str(&t);
                        if text.len() > 32 * 1024 {
                            return Err("The answer was far too long.".into());
                        }
                        let snapshot = Arc::new(text.clone());
                        tx.send_modify(|s| {
                            s.text = snapshot;
                            s.first_ms.get_or_insert(began.elapsed().as_millis() as u64);
                        });
                    }
                    Chunk::Thinking => {
                        if !tx.borrow().thinking {
                            tx.send_modify(|s| s.thinking = true);
                        }
                    }
                    Chunk::Done => finished = true,
                    Chunk::Error(m) => {
                        return Err(format!("The model failed: {}", m.chars().take(160).collect::<String>()));
                    }
                    Chunk::Nothing => {}
                }
            }
            if finished {
                break;
            }
        }
        if text.trim().is_empty() { Err("The model gave no answer.".into()) } else { Ok(()) }
    }
}

/// "just now", "cached 5 min ago", "cached 2 h ago", "cached 3 days ago".
pub fn age(created: Timestamp, now: Timestamp) -> String {
    let secs = now.duration_since(created).as_secs().max(0);
    match secs {
        0..60 => "cached just now".into(),
        60..3600 => format!("cached {} min ago", secs / 60),
        3600..86_400 => format!("cached {} h ago", secs / 3600),
        _ => match secs / 86_400 {
            1 => "cached 1 day ago".into(),
            d => format!("cached {d} days ago"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages_read_naturally() {
        let now: Timestamp = "2026-12-19T12:00:00Z".parse().unwrap();
        let ago = |s: i64| age(now - jiff::SignedDuration::from_secs(s), now);
        assert_eq!(ago(5), "cached just now");
        assert_eq!(ago(300), "cached 5 min ago");
        assert_eq!(ago(7300), "cached 2 h ago");
        assert_eq!(ago(90_000), "cached 1 day ago");
        assert_eq!(ago(3 * 86_400), "cached 3 days ago");
    }
}
