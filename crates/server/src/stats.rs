//! Search stats collector (M8 plan step 5). Counts per UTC day, kept in
//! memory and added into Postgres every minute (and before the Stats page
//! reads), never on a request's path. Counts only (decision 5): no query,
//! address or person ever reaches this module.

use std::collections::HashMap;
use std::sync::Mutex;

use anyhow::Result;
use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use slopsearch_core::provider::Kind;
use slopsearch_core::stats::{self, AI_BOUNDS, SEARCH_BOUNDS};
use sqlx::PgPool;

use crate::engine::{Page, Status};

/// Days kept.
pub const KEEP_DAYS: i32 = 90;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProviderDay {
    pub asked: i32,
    pub answered: i32,
    pub timed_out: i32,
    pub failed: i32,
    pub limited: i32,
    pub challenged: i32,
    pub skipped: i32,
    pub results: i64,
    pub top_hits: i32,
    pub only_hits: i32,
    pub latency: Vec<i32>,
}

impl ProviderDay {
    fn add(&mut self, o: &ProviderDay) {
        self.asked += o.asked;
        self.answered += o.answered;
        self.timed_out += o.timed_out;
        self.failed += o.failed;
        self.limited += o.limited;
        self.challenged += o.challenged;
        self.skipped += o.skipped;
        self.results += o.results;
        self.top_hits += o.top_hits;
        self.only_hits += o.only_hits;
        stats::add_all(&mut self.latency, &o.latency);
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchDay {
    pub fresh: i32,
    pub cached: i32,
    pub unanswered: i32,
    pub top_slots: i32,
    pub took: Vec<i32>,
}

impl SearchDay {
    fn add(&mut self, o: &SearchDay) {
        self.fresh += o.fresh;
        self.cached += o.cached;
        self.unanswered += o.unanswered;
        self.top_slots += o.top_slots;
        stats::add_all(&mut self.took, &o.took);
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct AiDay {
    pub fresh: i32,
    pub failed: i32,
    pub cached: i32,
    pub joined: i32,
    pub first_ms: Vec<i32>,
    pub total_ms: Vec<i32>,
}

impl AiDay {
    fn add(&mut self, o: &AiDay) {
        self.fresh += o.fresh;
        self.failed += o.failed;
        self.cached += o.cached;
        self.joined += o.joined;
        stats::add_all(&mut self.first_ms, &o.first_ms);
        stats::add_all(&mut self.total_ms, &o.total_ms);
    }
}

#[derive(Default)]
struct Pending {
    providers: HashMap<(Date, Kind), ProviderDay>,
    searches: HashMap<Date, SearchDay>,
    ai: HashMap<(Date, String), AiDay>,
}

impl Pending {
    fn is_empty(&self) -> bool {
        self.providers.is_empty() && self.searches.is_empty() && self.ai.is_empty()
    }

    /// Puts counts that could not be written back, so the next flush tries
    /// again.
    fn restore(&mut self, old: Pending) {
        for (k, v) in old.providers {
            self.providers.entry(k).or_default().add(&v);
        }
        for (k, v) in old.searches {
            self.searches.entry(k).or_default().add(&v);
        }
        for (k, v) in old.ai {
            self.ai.entry(k).or_default().add(&v);
        }
    }
}

pub fn today() -> Date {
    Timestamp::now().to_zoned_datetime(TimeZone::UTC).date()
}

pub struct Stats {
    pool: PgPool,
    pending: Mutex<Pending>,
    /// One flush at a time (the minute tick and the Stats page).
    flushing: tokio::sync::Mutex<()>,
}

impl Stats {
    pub fn new(pool: PgPool) -> Self {
        Stats { pool, pending: Mutex::default(), flushing: tokio::sync::Mutex::new(()) }
    }

    /// One fresh fan-out (once per fan-out, however many people waited on it).
    pub fn search_fresh(&self, page: &Page) {
        let day = today();
        let contribution = stats::contribution(&page.results);
        let mut p = self.pending.lock().expect("lock");
        let s = p.searches.entry(day).or_default();
        s.fresh += 1;
        s.top_slots += page.results.len().min(stats::TOP) as i32;
        stats::add(SEARCH_BOUNDS, &mut s.took, page.took_ms);
        if !page.statuses.iter().any(|(_, st)| matches!(st, Status::Answered { .. })) {
            s.unanswered += 1;
        }
        for (kind, status) in &page.statuses {
            let d = p.providers.entry((day, *kind)).or_default();
            match status {
                Status::Answered { results, ms } => {
                    d.asked += 1;
                    d.answered += 1;
                    d.results += *results as i64;
                    stats::add(SEARCH_BOUNDS, &mut d.latency, *ms);
                }
                Status::TimedOut => {
                    d.asked += 1;
                    d.timed_out += 1;
                }
                Status::Failed(_) => {
                    d.asked += 1;
                    d.failed += 1;
                }
                Status::Busy(_) | Status::Spent(_) => {
                    d.asked += 1;
                    d.limited += 1;
                }
                Status::Challenged(_) => {
                    d.asked += 1;
                    d.challenged += 1;
                }
                Status::OverBudget | Status::Resting | Status::StillSpent => d.skipped += 1,
            }
            if let Some(c) = contribution.get(kind) {
                d.top_hits += c.in_top as i32;
                d.only_hits += c.only_here as i32;
            }
        }
    }

    /// A page served from the result cache.
    pub fn search_cached(&self) {
        self.pending.lock().expect("lock").searches.entry(today()).or_default().cached += 1;
    }

    /// A fresh AI answer finished (or failed). `first_ms`: time to the
    /// first words, when any came.
    pub fn ai_fresh(&self, model: &str, failed: bool, first_ms: Option<u64>, total_ms: u64) {
        let mut p = self.pending.lock().expect("lock");
        let d = p.ai.entry((today(), model.to_string())).or_default();
        d.fresh += 1;
        if failed {
            d.failed += 1;
        } else {
            stats::add(AI_BOUNDS, &mut d.total_ms, total_ms);
        }
        if let Some(f) = first_ms {
            stats::add(AI_BOUNDS, &mut d.first_ms, f);
        }
    }

    pub fn ai_cached(&self, model: &str) {
        self.pending.lock().expect("lock").ai.entry((today(), model.to_string())).or_default().cached += 1;
    }

    pub fn ai_joined(&self, model: &str) {
        self.pending.lock().expect("lock").ai.entry((today(), model.to_string())).or_default().joined += 1;
    }

    /// Adds everything pending into the daily rows, in one transaction. On
    /// failure the counts stay pending for the next try.
    pub async fn flush(&self) -> Result<()> {
        let _one = self.flushing.lock().await;
        let taken = std::mem::take(&mut *self.pending.lock().expect("lock"));
        if taken.is_empty() {
            return Ok(());
        }
        match self.write(&taken).await {
            Ok(()) => Ok(()),
            Err(e) => {
                self.pending.lock().expect("lock").restore(taken);
                Err(e)
            }
        }
    }

    async fn write(&self, p: &Pending) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        for ((day, kind), d) in &p.providers {
            sqlx::query(
                "INSERT INTO stats_provider_daily AS t (day, kind, asked, answered, timed_out, failed, limited,
                        challenged, skipped, results, top_hits, only_hits, latency)
                 VALUES ($1::date, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
                 ON CONFLICT (day, kind) DO UPDATE SET
                    asked = t.asked + EXCLUDED.asked, answered = t.answered + EXCLUDED.answered,
                    timed_out = t.timed_out + EXCLUDED.timed_out, failed = t.failed + EXCLUDED.failed,
                    limited = t.limited + EXCLUDED.limited, challenged = t.challenged + EXCLUDED.challenged,
                    skipped = t.skipped + EXCLUDED.skipped, results = t.results + EXCLUDED.results,
                    top_hits = t.top_hits + EXCLUDED.top_hits, only_hits = t.only_hits + EXCLUDED.only_hits,
                    latency = stats_add(t.latency, EXCLUDED.latency)",
            )
            .bind(day.to_string())
            .bind(kind.slug())
            .bind(d.asked)
            .bind(d.answered)
            .bind(d.timed_out)
            .bind(d.failed)
            .bind(d.limited)
            .bind(d.challenged)
            .bind(d.skipped)
            .bind(d.results)
            .bind(d.top_hits)
            .bind(d.only_hits)
            .bind(&d.latency)
            .execute(&mut *tx)
            .await?;
        }
        for (day, d) in &p.searches {
            sqlx::query(
                "INSERT INTO stats_search_daily AS t (day, fresh, cached, unanswered, top_slots, took)
                 VALUES ($1::date, $2, $3, $4, $5, $6)
                 ON CONFLICT (day) DO UPDATE SET
                    fresh = t.fresh + EXCLUDED.fresh, cached = t.cached + EXCLUDED.cached,
                    unanswered = t.unanswered + EXCLUDED.unanswered, top_slots = t.top_slots + EXCLUDED.top_slots,
                    took = stats_add(t.took, EXCLUDED.took)",
            )
            .bind(day.to_string())
            .bind(d.fresh)
            .bind(d.cached)
            .bind(d.unanswered)
            .bind(d.top_slots)
            .bind(&d.took)
            .execute(&mut *tx)
            .await?;
        }
        for ((day, model), d) in &p.ai {
            sqlx::query(
                "INSERT INTO stats_ai_daily AS t (day, model, fresh, failed, cached, joined, first_ms, total_ms)
                 VALUES ($1::date, $2, $3, $4, $5, $6, $7, $8)
                 ON CONFLICT (day, model) DO UPDATE SET
                    fresh = t.fresh + EXCLUDED.fresh, failed = t.failed + EXCLUDED.failed,
                    cached = t.cached + EXCLUDED.cached, joined = t.joined + EXCLUDED.joined,
                    first_ms = stats_add(t.first_ms, EXCLUDED.first_ms),
                    total_ms = stats_add(t.total_ms, EXCLUDED.total_ms)",
            )
            .bind(day.to_string())
            .bind(model.chars().take(300).collect::<String>())
            .bind(d.fresh)
            .bind(d.failed)
            .bind(d.cached)
            .bind(d.joined)
            .bind(&d.first_ms)
            .bind(&d.total_ms)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Deletes days older than `KEEP_DAYS` (hourly, from `main`).
    pub async fn sweep(&self) -> Result<u64> {
        let mut n = 0;
        for q in [
            "DELETE FROM stats_provider_daily WHERE day < (now() AT TIME ZONE 'UTC')::date - $1",
            "DELETE FROM stats_search_daily WHERE day < (now() AT TIME ZONE 'UTC')::date - $1",
            "DELETE FROM stats_ai_daily WHERE day < (now() AT TIME ZONE 'UTC')::date - $1",
        ] {
            n += sqlx::query(q).bind(KEEP_DAYS).execute(&self.pool).await?.rows_affected();
        }
        Ok(n)
    }

    /// The last `days` UTC days, today included, summed (after a flush).
    pub async fn report(&self, days: i32) -> Result<Report> {
        if let Err(e) = self.flush().await {
            tracing::warn!(error = %e, "stats flush before the report failed");
        }
        let from = today().checked_sub(jiff::Span::new().days(i64::from(days.max(1) - 1)))?.to_string();
        let mut search = SearchDay::default();
        let rows: Vec<(i32, i32, i32, i32, Vec<i32>)> = sqlx::query_as(
            "SELECT fresh, cached, unanswered, top_slots, took FROM stats_search_daily WHERE day >= $1::date",
        )
        .bind(&from)
        .fetch_all(&self.pool)
        .await?;
        for (fresh, cached, unanswered, top_slots, took) in rows {
            search.add(&SearchDay { fresh, cached, unanswered, top_slots, took });
        }

        type Row = (String, String, i32, i32, i32, i32, i32, i32, i32, i64, i32, i32, Vec<i32>);
        let rows: Vec<Row> = sqlx::query_as(
            "SELECT day::text, kind, asked, answered, timed_out, failed, limited, challenged, skipped, results,
                    top_hits, only_hits, latency
               FROM stats_provider_daily WHERE day >= $1::date ORDER BY day",
        )
        .bind(&from)
        .fetch_all(&self.pool)
        .await?;
        let mut providers: Vec<ProviderReport> = Vec::new();
        for r in rows {
            let Some(kind) = Kind::from_slug(&r.1) else { continue };
            let d = ProviderDay {
                asked: r.2,
                answered: r.3,
                timed_out: r.4,
                failed: r.5,
                limited: r.6,
                challenged: r.7,
                skipped: r.8,
                results: r.9,
                top_hits: r.10,
                only_hits: r.11,
                latency: r.12,
            };
            let median = stats::percentile(SEARCH_BOUNDS, &d.latency, 50.0);
            let i = match providers.iter().position(|p| p.kind == kind) {
                Some(i) => i,
                None => {
                    providers.push(ProviderReport { kind, total: ProviderDay::default(), daily: Vec::new() });
                    providers.len() - 1
                }
            };
            providers[i].total.add(&d);
            providers[i].daily.push((r.0, median));
        }
        providers.sort_by_key(|p| Kind::ALL.iter().position(|k| *k == p.kind));

        type AiRow = (String, i32, i32, i32, i32, Vec<i32>, Vec<i32>);
        let rows: Vec<AiRow> = sqlx::query_as(
            "SELECT model, fresh, failed, cached, joined, first_ms, total_ms FROM stats_ai_daily WHERE day >= $1::date",
        )
        .bind(&from)
        .fetch_all(&self.pool)
        .await?;
        let mut ai: Vec<(String, AiDay)> = Vec::new();
        for (model, fresh, failed, cached, joined, first_ms, total_ms) in rows {
            let d = AiDay { fresh, failed, cached, joined, first_ms, total_ms };
            match ai.iter_mut().find(|(m, _)| *m == model) {
                Some((_, t)) => t.add(&d),
                None => ai.push((model, d)),
            }
        }
        ai.sort_by_key(|(_, d)| std::cmp::Reverse(d.fresh + d.cached + d.joined));
        Ok(Report { search, providers, ai })
    }
}

pub struct ProviderReport {
    pub kind: Kind,
    pub total: ProviderDay,
    /// Per day with data (`YYYY-MM-DD`, oldest first): the median latency.
    pub daily: Vec<(String, Option<u32>)>,
}

pub struct Report {
    pub search: SearchDay,
    pub providers: Vec<ProviderReport>,
    pub ai: Vec<(String, AiDay)>,
}
