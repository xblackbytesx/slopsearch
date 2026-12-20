//! The search stats panel beside the results (M8 plan steps 1 to 3): what
//! each provider did for this page, on one time axis. Everything the panel
//! says is text; the bars only repeat it (shape and pattern, not only
//! color, tell the states apart).

use jiff::Timestamp;
use slopsearch_core::provider::Kind;
use slopsearch_core::stats::{self, Contribution};

use crate::engine::{Page, Status};

pub struct StatsPanel {
    /// "Answered in 0.42 s" or "Cached 3 min ago".
    pub headline: String,
    /// "4 of 5 sources answered".
    pub answered: String,
    /// Some source timed out, failed or was not asked.
    pub trouble: bool,
    pub open: bool,
    pub rows: Vec<PanelRow>,
    /// Axis labels: the middle and the end ("750 ms", "1.5 s").
    pub axis_mid: String,
    pub axis_end: String,
    /// "7 of the top 10 were found by two or more sources".
    pub agreed: Option<String>,
    /// Server time, and for a cached page when and how fast it was built.
    pub server: String,
    pub admin: bool,
}

pub struct PanelRow {
    pub name: &'static str,
    /// CSS state: `ok`, `slow`, `error` or `skipped`.
    pub state: &'static str,
    /// The state in words (for the glyph's label).
    pub state_label: &'static str,
    /// Bar width on the axis, 0 to 100 ("42.5"); None when not asked.
    pub bar: Option<String>,
    /// Where this provider's deadline sits on the axis.
    pub deadline: Option<String>,
    /// "412 ms", "timed out", "not asked".
    pub time: String,
    /// "20 results · 6 in top 10, 3 only here", or why it did not answer.
    pub detail: String,
}

fn pct(v: f64) -> String {
    format!("{v:.1}")
}

/// Sort order: fastest answers first, then timeouts, errors, not asked.
fn rank(s: &Status, ms: u64) -> (u8, u64) {
    match s {
        Status::Answered { .. } => (0, ms),
        Status::TimedOut => (1, 0),
        Status::Busy(_) | Status::Spent(_) | Status::Failed(_) | Status::Challenged(_) => (2, ms),
        Status::OverBudget | Status::Resting | Status::StillSpent => (3, 0),
    }
}

/// `top`: how many results the top holds on this page (at most 10).
fn top_words(c: Contribution, top: usize) -> String {
    match (c.in_top, c.only_here) {
        (0, _) => format!("none in the top {top}"),
        (n, 0) => format!("{n} in the top {top}"),
        (n, o) => format!("{n} in the top {top}, {o} only here"),
    }
}

/// The panel for `page`. `cached`: served from the result cache (the
/// numbers are the original search's); `server_ms`: this request so far.
pub fn panel(page: &Page, cached: bool, server_ms: u64, open: bool, admin: bool, now: Timestamp) -> StatsPanel {
    let contribution = stats::contribution(&page.results);
    let top = page.results.len().min(stats::TOP);
    let longest = page.deadlines.values().chain(page.elapsed.values()).copied().max().unwrap_or(0);
    let end = stats::axis_end(longest);
    let mut statuses: Vec<&(Kind, Status)> = page.statuses.iter().collect();
    statuses.sort_by_key(|(k, s)| rank(s, page.elapsed.get(k).copied().unwrap_or(0)));
    let rows: Vec<PanelRow> = statuses
        .into_iter()
        .map(|(kind, status)| {
            let ms = page.elapsed.get(kind).copied();
            let deadline = page.deadlines.get(kind).map(|d| pct(stats::share(*d, end)));
            let bar = |m: u64| Some(pct(stats::share(m, end)));
            match status {
                Status::Answered { results, ms } => {
                    let found = match results {
                        0 => "no results".to_string(),
                        1 => "1 result".to_string(),
                        n => format!("{n} results"),
                    };
                    let detail = if *results == 0 {
                        found
                    } else {
                        format!("{found} · {}", top_words(contribution.get(kind).copied().unwrap_or_default(), top))
                    };
                    PanelRow {
                        name: kind.name(),
                        state: "ok",
                        state_label: "Answered",
                        bar: bar(*ms),
                        deadline,
                        time: stats::duration(*ms),
                        detail,
                    }
                }
                Status::TimedOut => {
                    let d = page.deadlines.get(kind).copied().or(ms).unwrap_or(0);
                    PanelRow {
                        name: kind.name(),
                        state: "slow",
                        state_label: "Timed out",
                        bar: bar(d),
                        deadline,
                        time: "timed out".into(),
                        detail: format!("no answer within its {} deadline", stats::duration(d)),
                    }
                }
                s @ (Status::Busy(_) | Status::Spent(_) | Status::Failed(_) | Status::Challenged(_)) => {
                    let what = s.problem().unwrap_or("unavailable");
                    PanelRow {
                        name: kind.name(),
                        state: "error",
                        state_label: "Error",
                        bar: ms.and_then(bar),
                        deadline,
                        time: "error".into(),
                        detail: match ms {
                            Some(0) => format!("{what}, at once"),
                            Some(m) => format!("{what}, after {}", stats::duration(m)),
                            None => what.to_string(),
                        },
                    }
                }
                Status::OverBudget | Status::Resting | Status::StillSpent => PanelRow {
                    name: kind.name(),
                    state: "skipped",
                    state_label: "Not asked",
                    bar: None,
                    deadline: None,
                    time: "not asked".into(),
                    detail: match status {
                        Status::Resting => "resting after errors".into(),
                        Status::OverBudget => "its monthly budget is used up".into(),
                        _ => "monthly limit reached".into(),
                    },
                },
            }
        })
        .collect();
    let answered = page.statuses.iter().filter(|(_, s)| matches!(s, Status::Answered { .. })).count();
    let total = page.statuses.len();
    let headline = if cached {
        let age = crate::answers::age(page.at, now);
        let mut c = age.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or(age)
    } else {
        format!("Answered in {}", stats::duration(page.took_ms))
    };
    let agreed = (top > 0).then(|| {
        let n = stats::agreed(&page.results);
        let sources = if n == 1 { "was" } else { "were" };
        format!("{n} of the top {top} {sources} found by two or more sources")
    });
    let server = if cached {
        format!(
            "Served from the cache in {}; first searched in {}",
            stats::duration(server_ms),
            stats::duration(page.took_ms)
        )
    } else {
        format!("Server time {}", stats::duration(server_ms))
    };
    StatsPanel {
        headline,
        answered: format!("{answered} of {total} {} answered", if total == 1 { "source" } else { "sources" }),
        trouble: answered < total,
        open,
        rows,
        axis_mid: stats::duration(end / 2),
        axis_end: stats::duration(end),
        agreed,
        server,
        admin,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use slopsearch_core::merge::Merged;

    use super::*;

    fn page(statuses: Vec<(Kind, Status)>) -> Page {
        let mut elapsed = HashMap::new();
        let mut deadlines = HashMap::new();
        for (k, s) in &statuses {
            match s {
                Status::Answered { ms, .. } => {
                    elapsed.insert(*k, *ms);
                    deadlines.insert(*k, 1500);
                }
                Status::TimedOut => {
                    elapsed.insert(*k, 1500);
                    deadlines.insert(*k, 1500);
                }
                Status::Failed(_) => {
                    elapsed.insert(*k, 230);
                    deadlines.insert(*k, 1500);
                }
                _ => {}
            }
        }
        let results = vec![Merged {
            url: url::Url::parse("https://a.org/").unwrap(),
            title: "A".into(),
            snippet: String::new(),
            extra: Vec::new(),
            age: None,
            sources: vec![Kind::Brave, Kind::Wikipedia],
            score: 1.0,
        }];
        Page { results, statuses, more: false, elapsed, deadlines, took_ms: 420, at: Timestamp::now() }
    }

    #[test]
    fn rows_sort_by_outcome_and_speed_and_say_everything_in_words() {
        let p = page(vec![
            (Kind::Mojeek, Status::StillSpent),
            (Kind::Marginalia, Status::TimedOut),
            (Kind::Brave, Status::Answered { results: 20, ms: 412 }),
            (Kind::Mwmbl, Status::Failed("x".into())),
            (Kind::Wikipedia, Status::Answered { results: 1, ms: 160 }),
        ]);
        let v = panel(&p, false, 425, false, false, Timestamp::now());
        let names: Vec<_> = v.rows.iter().map(|r| r.name).collect();
        assert_eq!(names, ["Wikipedia", "Brave", "Marginalia", "Mwmbl", "Mojeek"]);
        assert_eq!(v.headline, "Answered in 420 ms");
        assert_eq!(v.answered, "2 of 5 sources answered");
        assert!(v.trouble);
        assert_eq!(v.axis_end, "2 s");
        assert_eq!(v.rows[0].detail, "1 result · 1 in the top 1");
        assert_eq!(v.rows[1].time, "412 ms");
        assert_eq!(v.rows[1].bar.as_deref(), Some("20.6"));
        assert_eq!(v.rows[1].deadline.as_deref(), Some("75.0"));
        assert_eq!(v.rows[2].state, "slow");
        assert_eq!(v.rows[2].detail, "no answer within its 1.5 s deadline");
        assert_eq!(v.rows[3].detail, "unavailable, after 230 ms");
        assert_eq!((v.rows[4].state, v.rows[4].bar.as_ref()), ("skipped", None));
        assert_eq!(v.rows[4].detail, "monthly limit reached");
        assert_eq!(v.agreed.as_deref(), Some("1 of the top 1 was found by two or more sources"));
        assert_eq!(v.server, "Server time 425 ms");
    }

    #[test]
    fn a_cached_page_keeps_its_first_numbers() {
        let mut p = page(vec![(Kind::Brave, Status::Answered { results: 3, ms: 300 })]);
        p.at = Timestamp::now() - jiff::SignedDuration::from_secs(180);
        let v = panel(&p, true, 2, true, true, Timestamp::now());
        assert_eq!(v.headline, "Cached 3 min ago");
        assert_eq!(v.answered, "1 of 1 source answered");
        assert!(!v.trouble);
        assert_eq!(v.server, "Served from the cache in 2 ms; first searched in 420 ms");
        assert!(v.open && v.admin);
    }
}
