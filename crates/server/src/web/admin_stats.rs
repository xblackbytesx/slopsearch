//! Admin > Stats (M8 plan step 6): how the providers and AI models did over
//! today, 7 or 30 days, to keep them healthy. Counts only (decision 5).

use askama::Template;
use axum::extract::{Query, State};
use axum::response::Response;
use serde::Deserialize;
use slopsearch_core::stats::{self, AI_BOUNDS, SEARCH_BOUNDS};

use super::session::AdminUser;
use super::{Chrome, html};
use crate::AppState;
use crate::error::{AppError, WebError};
use crate::stats::{AiDay, ProviderDay};

type Page = Result<Response, WebError>;

/// Timeouts above this share of calls get a hint.
const TIMEOUT_HINT: f64 = 0.10;

/// The latency chart's axis: the 3 s deadline cap.
const AXIS_MS: u64 = 3000;

struct SearchView {
    searches: i32,
    fresh: i32,
    cached: i32,
    hit_rate: String,
    median: Option<String>,
    p95: Option<String>,
    unanswered: i32,
}

struct ProviderView {
    name: &'static str,
    asked: i32,
    answered: i32,
    answer_rate: String,
    /// Width of the answered bar, 0 to 100.
    answer_bar: String,
    /// "4% timed out · 1% errors", empty when none.
    failures: String,
    skipped: i32,
    median: Option<String>,
    p95: Option<String>,
    /// Positions on the 0 to 3 s axis, in the chart's 0 to 400 units.
    median_x: Option<String>,
    p95_x: Option<String>,
    deadline_x: Option<String>,
    deadline: Option<String>,
    avg_results: String,
    top_share: String,
    top_bar: String,
    only_share: String,
    /// Sparkline points (`x,y` pairs in a 100 by 24 box) and its words.
    spark: Option<String>,
    spark_label: String,
    hint: Option<String>,
}

struct AiView {
    model: String,
    fresh: i32,
    cached: i32,
    joined: i32,
    failed: i32,
    first: String,
    total: String,
}

#[derive(Template)]
#[template(path = "admin_stats.html")]
struct StatsPage {
    chrome: Chrome,
    days: i32,
    search: SearchView,
    providers: Vec<ProviderView>,
    ai: Vec<AiView>,
}

#[derive(Deserialize)]
pub struct Period {
    days: Option<i32>,
}

fn percent(part: i64, whole: i64) -> String {
    if whole <= 0 {
        return "0%".into();
    }
    let p = part as f64 / whole as f64 * 100.0;
    if p > 0.0 && p < 1.0 { "<1%".into() } else { format!("{}%", p.round() as i64) }
}

fn bar(part: i64, whole: i64) -> String {
    if whole <= 0 { "0.0".into() } else { format!("{:.1}", (part as f64 / whole as f64 * 100.0).clamp(0.0, 100.0)) }
}

fn ms(v: Option<u32>) -> Option<String> {
    v.map(|m| stats::duration(u64::from(m)))
}

/// A time on the latency chart (0 to 400 units for 0 to 3 s).
fn x(v: Option<u32>) -> Option<String> {
    v.map(|m| format!("{:.1}", stats::share(u64::from(m), AXIS_MS) * 4.0))
}

/// "median 1.2 s, p95 3.4 s", or a dash without data.
fn spread(counts: &[i32]) -> String {
    match (stats::percentile(AI_BOUNDS, counts, 50.0), stats::percentile(AI_BOUNDS, counts, 95.0)) {
        (Some(a), Some(b)) => {
            format!("{} · {}", stats::duration(u64::from(a)), stats::duration(u64::from(b)))
        }
        _ => "–".into(),
    }
}

/// A sparkline of daily medians: None with fewer than two days of data.
fn spark(daily: &[(String, Option<u32>)]) -> (Option<String>, String) {
    let pts: Vec<(usize, u32)> = daily.iter().enumerate().filter_map(|(i, (_, m))| m.map(|m| (i, m))).collect();
    if pts.len() < 2 {
        return (None, String::new());
    }
    let hi = pts.iter().map(|(_, m)| *m).max().unwrap_or(1).max(1) as f64;
    let last = (daily.len() - 1).max(1) as f64;
    let points = pts
        .iter()
        .map(|(i, m)| format!("{:.1},{:.1}", *i as f64 / last * 100.0, 22.0 - (f64::from(*m) / hi) * 20.0))
        .collect::<Vec<_>>()
        .join(" ");
    let (first, latest) = (pts[0].1, pts[pts.len() - 1].1);
    let label = format!(
        "Daily median from {} to {}, between {} and {}",
        stats::duration(u64::from(first)),
        stats::duration(u64::from(latest)),
        stats::duration(u64::from(pts.iter().map(|(_, m)| *m).min().unwrap_or(0))),
        stats::duration(hi as u64)
    );
    (Some(points), label)
}

fn provider_view(
    kind: slopsearch_core::provider::Kind,
    t: &ProviderDay,
    daily: &[(String, Option<u32>)],
    deadline: Option<u64>,
    top_slots: i32,
) -> ProviderView {
    let asked = i64::from(t.asked);
    let mut failures = Vec::new();
    for (n, what) in [
        (t.timed_out, "timed out"),
        (t.failed, "errors"),
        (t.limited, "busy or out of credit"),
        (t.challenged, "bot checks"),
    ] {
        if n > 0 {
            failures.push(format!("{} {what}", percent(i64::from(n), asked)));
        }
    }
    let median = stats::percentile(SEARCH_BOUNDS, &t.latency, 50.0);
    let p95 = stats::percentile(SEARCH_BOUNDS, &t.latency, 95.0);
    let hint = (asked >= 10 && f64::from(t.timed_out) / asked as f64 > TIMEOUT_HINT).then(|| match deadline {
        Some(d) if d < AXIS_MS => format!(
            "{} of calls timed out: raise its deadline above {} on the Providers page, or check its proxy.",
            percent(i64::from(t.timed_out), asked),
            stats::duration(d)
        ),
        _ => format!("{} of calls timed out, even at the longest deadline.", percent(i64::from(t.timed_out), asked)),
    });
    let (spark, spark_label) = spark(daily);
    ProviderView {
        name: kind.name(),
        asked: t.asked,
        answered: t.answered,
        answer_rate: percent(i64::from(t.answered), asked),
        answer_bar: bar(i64::from(t.answered), asked),
        failures: failures.join(" · "),
        skipped: t.skipped,
        median: ms(median),
        p95: ms(p95),
        median_x: x(median),
        p95_x: x(p95),
        deadline_x: deadline.map(|d| format!("{:.1}", stats::share(d, AXIS_MS) * 4.0)),
        deadline: deadline.map(stats::duration),
        avg_results: if t.answered > 0 {
            format!("{:.1}", t.results as f64 / f64::from(t.answered))
        } else {
            "–".into()
        },
        top_share: percent(i64::from(t.top_hits), i64::from(top_slots)),
        top_bar: bar(i64::from(t.top_hits), i64::from(top_slots)),
        only_share: percent(i64::from(t.only_hits), i64::from(top_slots)),
        spark,
        spark_label,
        hint,
    }
}

fn ai_view(model: &str, d: &AiDay) -> AiView {
    AiView {
        model: model.to_string(),
        fresh: d.fresh,
        cached: d.cached,
        joined: d.joined,
        failed: d.failed,
        first: spread(&d.first_ms),
        total: spread(&d.total_ms),
    }
}

pub async fn page(State(st): State<AppState>, AdminUser(me): AdminUser, Query(p): Query<Period>) -> Page {
    let days = match p.days {
        Some(7) => 7,
        Some(30) => 30,
        _ => 1,
    };
    let r = st.stats.report(days).await.map_err(AppError::Internal)?;
    let deadlines = st.engine.deadlines();
    let s = &r.search;
    let searches = s.fresh + s.cached;
    let search = SearchView {
        searches,
        fresh: s.fresh,
        cached: s.cached,
        hit_rate: percent(i64::from(s.cached), i64::from(searches)),
        median: ms(stats::percentile(SEARCH_BOUNDS, &s.took, 50.0)),
        p95: ms(stats::percentile(SEARCH_BOUNDS, &s.took, 95.0)),
        unanswered: s.unanswered,
    };
    let providers = r
        .providers
        .iter()
        .map(|p| provider_view(p.kind, &p.total, &p.daily, deadlines.get(&p.kind).copied(), s.top_slots))
        .collect();
    let ai = r.ai.iter().map(|(m, d)| ai_view(m, d)).collect();
    html(StatsPage { chrome: Chrome::signed_in(&me, &st), days, search, providers, ai })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percents_and_bars_stay_sane() {
        assert_eq!(percent(0, 0), "0%");
        assert_eq!(percent(1, 300), "<1%");
        assert_eq!(percent(46, 50), "92%");
        assert_eq!(bar(3, 4), "75.0");
        assert_eq!(bar(9, 4), "100.0");
    }

    #[test]
    fn sparklines_need_two_days_and_scale_to_the_slowest() {
        assert_eq!(spark(&[("2026-12-19".into(), Some(200))]).0, None);
        let (pts, label) = spark(&[("a".into(), Some(200)), ("b".into(), None), ("c".into(), Some(400))]);
        assert_eq!(pts.as_deref(), Some("0.0,12.0 100.0,2.0"));
        assert!(label.contains("200 ms") && label.contains("400 ms"), "{label}");
    }

    #[test]
    fn many_timeouts_get_a_hint() {
        let t = ProviderDay { asked: 20, answered: 15, timed_out: 5, ..Default::default() };
        let v = provider_view(slopsearch_core::provider::Kind::Mojeek, &t, &[], Some(1500), 0);
        assert_eq!(v.failures, "25% timed out");
        assert!(v.hint.as_deref().is_some_and(|h| h.contains("above 1.5 s")), "{:?}", v.hint);
        let calm = ProviderDay { asked: 20, answered: 19, timed_out: 1, ..Default::default() };
        assert!(provider_view(slopsearch_core::provider::Kind::Mojeek, &calm, &[], Some(1500), 0).hint.is_none());
    }
}
