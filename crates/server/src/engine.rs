//! The search engine (M2 plan steps 5 to 7): every enabled provider at
//! once, each under its own deadline, merged into one page, cached in
//! memory. Provider health (backoff, "spent", monthly budget) lives here so
//! a struggling provider is skipped without a database read.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arc_swap::ArcSwap;
use jiff::Timestamp;
use jiff::civil::Date;
use slopsearch_core::merge::{self, Merged, Ranked};
use slopsearch_core::prefs::SafeSearch;
use slopsearch_core::provider::{self, HttpRequest, Kind, Outcome};
use sqlx::PgPool;
use tokio::task::JoinSet;

use crate::crypto::Secrets;
use crate::providers::{self, ProviderRow};
use crate::stats::Stats;

/// Result pages stay this long.
pub const CACHE_TTL: Duration = Duration::from_secs(600);
/// About this much memory for cached pages (weighed by their text).
const CACHE_BYTES: u64 = 64 * 1024 * 1024;
/// Provider bodies above this are refused, whatever the provider says.
const MAX_BODY: usize = 2 * 1024 * 1024;
/// Rest a provider this long after it says "slow down", or after
/// `FAILS_BEFORE_REST` failures in a row.
pub const REST: Duration = Duration::from_secs(60);
const FAILS_BEFORE_REST: u32 = 3;
/// A bot check rests a scraped source this long, doubling with each further
/// one up to `CHALLENGE_REST_MAX` (M5 plan step 4). Never retried sooner.
pub const CHALLENGE_REST: Duration = Duration::from_secs(15 * 60);
pub const CHALLENGE_REST_MAX: Duration = Duration::from_secs(6 * 60 * 60);

/// The rest after the `streak`-th bot check in a row (1-based).
pub fn challenge_rest(streak: u32) -> Duration {
    let doubled = CHALLENGE_REST.saturating_mul(1u32 << streak.saturating_sub(1).min(10));
    doubled.min(CHALLENGE_REST_MAX)
}

/// The default contact in the User-Agent (owner decision, M2 plan).
pub const DEFAULT_CONTACT: &str = "https://github.com/xblackbytesx/slopsearch-server";

pub fn user_agent(contact: &str) -> String {
    format!("slopsearch/{} (+{contact})", env!("CARGO_PKG_VERSION"))
}

/// What happened to one provider for one page.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Answered {
        results: usize,
        ms: u64,
    },
    TimedOut,
    Busy(String),
    Spent(String),
    Failed(String),
    /// It asked for a bot check: resting (scraped sources).
    Challenged(String),
    /// Not asked: its monthly budget is used up.
    OverBudget,
    /// Not asked: resting after errors.
    Resting,
    /// Not asked: it was spent earlier this month.
    StillSpent,
}

impl Status {
    /// Words for the quiet line under the results; None when all is well
    /// (or the provider simply has nothing for this page).
    pub fn problem(&self) -> Option<&'static str> {
        Some(match self {
            Status::Answered { .. } => return None,
            Status::TimedOut => "too slow",
            Status::Busy(_) | Status::Resting => "busy",
            Status::Spent(_) | Status::StillSpent | Status::OverBudget => "monthly limit reached",
            Status::Failed(_) => "unavailable",
            Status::Challenged(_) => "asked for a bot check",
        })
    }
}

/// One results page.
#[derive(Debug)]
pub struct Page {
    pub results: Vec<Merged>,
    pub statuses: Vec<(Kind, Status)>,
    /// Whether a next page is worth offering.
    pub more: bool,
    /// Every asked provider's time until it answered, failed or was cut
    /// off, and its deadline (the stats panel, M8).
    pub elapsed: HashMap<Kind, u64>,
    pub deadlines: HashMap<Kind, u64>,
    /// The whole fan-out and merge, and when it ran: a cached page keeps
    /// the numbers of the search that built it.
    pub took_ms: u64,
    pub at: Timestamp,
}

impl Page {
    /// Anything in the cache was answered by someone: a page every provider
    /// failed on is retried next time instead.
    fn cacheable(&self) -> bool {
        self.statuses.iter().any(|(_, s)| matches!(s, Status::Answered { .. }))
    }

    fn weight(&self) -> u32 {
        let text: usize =
            self.results.iter().map(|r| r.url.as_str().len() + r.title.len() + r.snippet.len() + 64).sum();
        u32::try_from(text + 256).unwrap_or(u32::MAX)
    }
}

/// An owned search request (the core `Query` borrows).
#[derive(Debug, Clone)]
pub struct SearchQuery {
    pub text: String,
    pub region: String,
    pub safe: SafeSearch,
    pub page: u32,
}

impl SearchQuery {
    pub fn core(&self) -> provider::Query<'_> {
        provider::Query { text: &self.text, region: &self.region, safe: self.safe, page: self.page }
    }
}

#[derive(Debug, Clone)]
struct Live {
    kind: Kind,
    /// The shared client, or one that goes through this provider's proxy.
    http: reqwest::Client,
    proxied: bool,
    weight: f64,
    deadline: Duration,
    key: Option<String>,
    budget: Option<u32>,
}

#[derive(Debug, Default)]
struct Health {
    month: Option<Date>,
    requests: u32,
    fails_in_row: u32,
    resting_until: Option<Instant>,
    spent_until: Option<Timestamp>,
    /// Bot checks in a row, and when the current rest ends (for the admin).
    challenges: u32,
    challenged_until: Option<Timestamp>,
}

pub struct Engine {
    http: reqwest::Client,
    user_agent: String,
    bases: HashMap<Kind, String>,
    live: ArcSwap<Vec<Live>>,
    health: HashMap<Kind, Mutex<Health>>,
    cache: moka::future::Cache<String, Arc<Page>>,
    /// Bumped on every reload: cache keys from before never match again.
    generation: AtomicU64,
    pool: PgPool,
    secrets: Arc<Secrets>,
    stats: Arc<Stats>,
}

pub fn http_client(user_agent: &str) -> reqwest::Client {
    client_builder(user_agent).build().expect("reqwest client")
}

/// The provider client's settings; a proxied provider adds its proxy.
// rustls 0.23.48 deprecated the ring provider only because it lacks
// post-quantum key exchange; aws-lc would add cmake to every build image.
#[allow(deprecated)]
fn client_builder(user_agent: &str) -> reqwest::ClientBuilder {
    // reqwest is built without a default crypto provider; ring is installed
    // once, here, before any client exists.
    let _ = rustls::crypto::ring::default_provider().install_default();
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .pool_idle_timeout(Duration::from_secs(90))
        .tcp_nodelay(true)
        .user_agent(user_agent)
        // Never the environment's HTTP_PROXY: proxies are declared per
        // provider (decision 5), and a stray variable would move traffic
        // without the admin seeing it.
        .no_proxy()
}

impl Engine {
    /// `bases` overrides provider endpoints (tests); the rest use the real
    /// ones. Empty until `reload`.
    pub fn new(
        pool: PgPool,
        secrets: Arc<Secrets>,
        contact: &str,
        bases: HashMap<Kind, String>,
        stats: Arc<Stats>,
    ) -> Self {
        Engine {
            http: http_client(&user_agent(contact)),
            user_agent: user_agent(contact),
            bases,
            live: ArcSwap::from_pointee(Vec::new()),
            health: Kind::ALL.into_iter().map(|k| (k, Mutex::new(Health::default()))).collect(),
            cache: moka::future::Cache::builder()
                .max_capacity(CACHE_BYTES)
                .weigher(|_k: &String, v: &Arc<Page>| v.weight())
                .time_to_live(CACHE_TTL)
                .build(),
            generation: AtomicU64::new(0),
            pool,
            secrets,
            stats,
        }
    }

    fn base(&self, kind: Kind) -> &str {
        self.bases.get(&kind).map_or(kind.default_base(), String::as_str)
    }

    /// Reads the providers table and this month's usage; drops the cache.
    /// Call before serving and after every admin write.
    pub async fn reload(&self) -> anyhow::Result<()> {
        let rows = providers::load(&self.pool, &self.secrets).await?;
        let usage = providers::month_usage(&self.pool).await?;
        let month = providers::month_of(Timestamp::now());
        let mut live = Vec::new();
        for r in &rows {
            if let Ok(mut h) = self.health[&r.kind].lock() {
                h.spent_until = r.spent_until;
                if h.month != Some(month) {
                    h.month = Some(month);
                    h.requests = 0;
                }
                let counted = usage.get(&r.kind).map_or(0, |u| u.requests.max(0) as u32);
                h.requests = h.requests.max(counted);
            }
            if r.enabled {
                match self.live_of(r) {
                    Ok(l) => live.push(l),
                    Err(e) => tracing::warn!(provider = r.kind.slug(), error = %e, "provider not used"),
                }
            }
        }
        self.live.store(Arc::new(live));
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.cache.invalidate_all();
        Ok(())
    }

    /// Clears a provider's rest and spent state (admin "Reset").
    pub async fn reset(&self, kind: Kind) -> anyhow::Result<()> {
        providers::clear_spent(&self.pool, kind).await?;
        if let Ok(mut h) = self.health[&kind].lock() {
            h.fails_in_row = 0;
            h.resting_until = None;
            h.challenges = 0;
            h.challenged_until = None;
        }
        self.reload().await
    }

    /// When a challenged source will be asked again, while it rests.
    pub fn challenged_until(&self, kind: Kind) -> Option<Timestamp> {
        let h = self.health.get(&kind)?.lock().ok()?;
        h.challenged_until.filter(|t| Timestamp::now() < *t)
    }

    /// The Wikipedia provider's client and base, when it is on: the infobox
    /// uses them, so its proxy and User-Agent apply there too.
    pub fn wikipedia(&self) -> Option<(reqwest::Client, String)> {
        let live = self.live.load();
        let l = live.iter().find(|l| l.kind == Kind::Wikipedia)?;
        Some((l.http.clone(), self.base(Kind::Wikipedia).to_string()))
    }

    /// Each enabled provider's deadline in ms (Admin > Stats).
    pub fn deadlines(&self) -> HashMap<Kind, u64> {
        self.live.load().iter().map(|l| (l.kind, l.deadline.as_millis() as u64)).collect()
    }

    /// Whether any provider is switched on.
    pub fn has_providers(&self) -> bool {
        !self.live.load().is_empty()
    }

    /// The providers searches go to, and whether each goes through a proxy
    /// (for the privacy card), in the usual order.
    pub fn sources(&self) -> Vec<(Kind, bool)> {
        self.live.load().iter().map(|l| (l.kind, l.proxied)).collect()
    }

    /// The live entry for a row: its own client when it has a proxy. A
    /// proxy that cannot be read or built keeps the provider out entirely.
    fn live_of(&self, r: &ProviderRow) -> anyhow::Result<Live> {
        if r.proxy_unreadable {
            anyhow::bail!("its proxy cannot be decrypted");
        }
        let http = match &r.proxy {
            Some(p) => client_builder(&self.user_agent).proxy(reqwest::Proxy::all(p)?).build()?,
            None => self.http.clone(),
        };
        Ok(Live {
            kind: r.kind,
            http,
            proxied: r.proxy.is_some(),
            weight: r.weight,
            deadline: Duration::from_millis(
                r.deadline_ms.clamp(providers::MIN_DEADLINE_MS, providers::MAX_DEADLINE_MS) as u64,
            ),
            key: r.key.clone(),
            budget: r.monthly_budget.map(|b| b.max(0) as u32),
        })
    }

    /// The cache key: generation, page, region, safe search and the case-
    /// folded query.
    pub fn cache_key(&self, q: &SearchQuery) -> String {
        format!(
            "{}|{}|{}|{:?}|{}",
            self.generation.load(Ordering::Relaxed),
            q.page,
            q.region,
            q.safe,
            q.text.to_lowercase()
        )
    }

    pub async fn cached(&self, key: &str) -> Option<Arc<Page>> {
        self.cache.get(key).await
    }

    /// The page for `q`, from the cache or a fresh fan-out. Identical
    /// searches running at the same moment share one fan-out.
    pub async fn search(self: &Arc<Self>, key: String, q: SearchQuery) -> Arc<Page> {
        let me = self.clone();
        let r = self
            .cache
            .try_get_with(key, async move {
                let page = me.fan_out(&q).await;
                if page.cacheable() { Ok(Arc::new(page)) } else { Err(page) }
            })
            .await;
        // Not cached, but everyone who waited on this fan-out gets it.
        r.unwrap_or_else(|e| e)
    }

    async fn fan_out(&self, q: &SearchQuery) -> Page {
        let started = Instant::now();
        let at = Timestamp::now();
        let live = self.live.load_full();
        let mut statuses: Vec<(Kind, Status)> = Vec::new();
        let mut elapsed: HashMap<Kind, u64> = HashMap::new();
        let mut deadlines: HashMap<Kind, u64> = HashMap::new();
        let mut set = JoinSet::new();
        for l in live.iter() {
            let core = q.core();
            let Some(req) = provider::request(l.kind, &core, l.key.as_deref(), self.base(l.kind)) else {
                continue;
            };
            if let Some(skip) = self.admit(l) {
                statuses.push((l.kind, skip));
                continue;
            }
            deadlines.insert(l.kind, l.deadline.as_millis() as u64);
            let http = l.http.clone();
            let (kind, deadline, q) = (l.kind, l.deadline, q.clone());
            set.spawn(async move {
                let started = Instant::now();
                let r = tokio::time::timeout(deadline, call(&http, &req)).await;
                let ms = started.elapsed().as_millis() as u64;
                let outcome = match r {
                    Err(_) => None,
                    Ok(Err(e)) => Some(Outcome::Failed(e)),
                    Ok(Ok((status, body))) => Some(provider::parse(kind, &q.core(), status, &body)),
                };
                (kind, outcome, ms)
            });
        }
        let mut answered: HashMap<Kind, Vec<provider::Hit>> = HashMap::new();
        while let Some(joined) = set.join_next().await {
            let Ok((kind, outcome, ms)) = joined else { continue };
            elapsed.insert(kind, ms);
            let status = self.settle(kind, outcome, ms, &mut answered).await;
            statuses.push((kind, status));
        }
        let lists: Vec<Ranked> = live
            .iter()
            .filter_map(|l| answered.remove(&l.kind).map(|hits| Ranked { kind: l.kind, weight: l.weight, hits }))
            .collect();
        statuses.sort_by_key(|(k, _)| Kind::ALL.iter().position(|x| x == k));
        let results = merge::merge(&lists);
        let more = !results.is_empty() && q.page < 10;
        let took_ms = started.elapsed().as_millis() as u64;
        let page = Page { results, statuses, more, elapsed, deadlines, took_ms, at };
        self.stats.search_fresh(&page);
        page
    }

    /// Whether `l` may be asked now; counts the request against its budget
    /// when it may.
    fn admit(&self, l: &Live) -> Option<Status> {
        let mut h = self.health[&l.kind].lock().ok()?;
        let now = Timestamp::now();
        let month = providers::month_of(now);
        if h.month != Some(month) {
            h.month = Some(month);
            h.requests = 0;
        }
        if h.spent_until.is_some_and(|t| now < t) {
            return Some(Status::StillSpent);
        }
        if h.resting_until.is_some_and(|t| Instant::now() < t) {
            return Some(Status::Resting);
        }
        if l.budget.is_some_and(|b| h.requests >= b) {
            return Some(Status::OverBudget);
        }
        h.requests += 1;
        None
    }

    /// Books one finished call: health, usage row, spent mark.
    async fn settle(
        &self,
        kind: Kind,
        outcome: Option<Outcome>,
        ms: u64,
        answered: &mut HashMap<Kind, Vec<provider::Hit>>,
    ) -> Status {
        let status = match outcome {
            None => Status::TimedOut,
            Some(Outcome::Hits(hits)) => {
                let n = hits.len();
                answered.insert(kind, hits);
                Status::Answered { results: n, ms }
            }
            Some(Outcome::Busy(m)) => Status::Busy(m),
            Some(Outcome::Spent(m)) => Status::Spent(m),
            Some(Outcome::Failed(m)) => Status::Failed(m),
            Some(Outcome::Challenged(m)) => Status::Challenged(m),
        };
        let mut spent_until = None;
        if let Ok(mut h) = self.health[&kind].lock() {
            match &status {
                Status::Answered { .. } => {
                    h.fails_in_row = 0;
                    h.challenges = 0;
                    h.challenged_until = None;
                }
                Status::Challenged(_) => {
                    h.challenges += 1;
                    let rest = challenge_rest(h.challenges);
                    h.resting_until = Some(Instant::now() + rest);
                    h.challenged_until = jiff::SignedDuration::try_from(rest).ok().map(|d| Timestamp::now() + d);
                }
                Status::Busy(_) => {
                    h.fails_in_row += 1;
                    h.resting_until = Some(Instant::now() + REST);
                }
                Status::Spent(_) => {
                    let until = providers::next_month_start(Timestamp::now());
                    h.spent_until = Some(until);
                    spent_until = Some(until);
                }
                _ => {
                    h.fails_in_row += 1;
                    if h.fails_in_row >= FAILS_BEFORE_REST {
                        h.resting_until = Some(Instant::now() + REST);
                    }
                }
            }
        }
        let error = match &status {
            Status::Answered { .. } => None,
            Status::TimedOut => Some("no answer in time".to_string()),
            Status::Busy(m) | Status::Spent(m) | Status::Failed(m) | Status::Challenged(m) => Some(m.clone()),
            _ => None,
        };
        if let (Some(until), Status::Spent(m)) = (spent_until, &status)
            && let Err(e) = providers::mark_spent(&self.pool, kind, until, m).await
        {
            tracing::warn!(provider = kind.slug(), error = %e, "could not store the spent mark");
        }
        // Counts only, off the request path.
        let pool = self.pool.clone();
        tokio::spawn(async move {
            if let Err(e) = providers::record(&pool, kind, error.as_deref()).await {
                tracing::warn!(provider = kind.slug(), error = %e, "could not record usage");
            }
        });
        status
    }

    /// The admin Test button: one provider, a fixed query, no cache, no
    /// skipping; counted like any other call.
    pub async fn test(&self, row: &ProviderRow) -> Status {
        let q = SearchQuery {
            text: "open source software".into(),
            region: "all".into(),
            safe: SafeSearch::Moderate,
            page: 1,
        };
        let l = match self.live_of(row) {
            Ok(l) => l,
            Err(e) => return Status::Failed(format!("not usable: {e}")),
        };
        let Some(req) = provider::request(l.kind, &q.core(), l.key.as_deref(), self.base(l.kind)) else {
            return Status::Failed("needs a key".into());
        };
        if let Ok(mut h) = self.health[&l.kind].lock() {
            h.requests += 1;
        }
        let started = Instant::now();
        let r =
            tokio::time::timeout(Duration::from_millis(providers::MAX_DEADLINE_MS as u64), call(&l.http, &req)).await;
        let ms = started.elapsed().as_millis() as u64;
        let outcome = match r {
            Err(_) => None,
            Ok(Err(e)) => Some(Outcome::Failed(e)),
            Ok(Ok((status, body))) => Some(provider::parse(l.kind, &q.core(), status, &body)),
        };
        self.settle(l.kind, outcome, ms, &mut HashMap::new()).await
    }
}

/// One GET; the status and at most `MAX_BODY` bytes. Errors are worded for
/// the admin page and never include the URL (it can hold a key).
async fn call(http: &reqwest::Client, req: &HttpRequest) -> Result<(u16, Vec<u8>), String> {
    let mut b = http.get(&req.url);
    for (name, value) in &req.headers {
        b = b.header(*name, value);
    }
    let mut resp = b
        .send()
        .await
        .map_err(|e| if e.is_connect() { "could not connect".to_string() } else { "request failed".to_string() })?;
    let status = resp.status().as_u16();
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|_| "answer broke off".to_string())? {
        if body.len() + chunk.len() > MAX_BODY {
            return Err("answer too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok((status, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_rest_doubles_up_to_six_hours() {
        let mins = |n| challenge_rest(n).as_secs() / 60;
        assert_eq!([mins(1), mins(2), mins(3), mins(4), mins(5), mins(6)], [15, 30, 60, 120, 240, 360]);
        assert_eq!(mins(7), 360);
        assert_eq!(mins(u32::MAX), 360);
    }
}
