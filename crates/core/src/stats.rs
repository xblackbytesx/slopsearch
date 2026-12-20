//! Search stats (M8): the pure parts. Fixed-bucket histograms (so a day's
//! counts add up with any other day's), percentiles read back from them,
//! what each provider brought to the top of a page, and the time axis of
//! the results-page panel. Counts only: nothing here sees a query.

use std::collections::HashMap;

use crate::merge::Merged;
use crate::provider::Kind;

/// How many results "the top" of a page is.
pub const TOP: usize = 10;

/// Provider and search times: upper bounds of each bucket in ms; the last
/// bucket takes everything above the last bound. Provider deadlines are
/// capped at 3 s, so answered calls land in a bounded bucket.
pub const SEARCH_BOUNDS: &[u32] = &[50, 100, 150, 200, 300, 400, 500, 750, 1000, 1500, 2000, 3000];

/// AI answer times (first words, whole answer), up to the 120 s cap.
pub const AI_BOUNDS: &[u32] = &[250, 500, 1000, 2000, 3000, 5000, 8000, 13_000, 20_000, 30_000, 60_000, 120_000];

/// A histogram's counts: one more than its bounds (the overflow bucket).
pub fn empty(bounds: &[u32]) -> Vec<i32> {
    vec![0; bounds.len() + 1]
}

/// The bucket `ms` falls in.
pub fn bucket(bounds: &[u32], ms: u64) -> usize {
    bounds.iter().position(|b| ms <= u64::from(*b)).unwrap_or(bounds.len())
}

/// Adds `ms` to `counts` (sized by `empty`; resized when it is not).
pub fn add(bounds: &[u32], counts: &mut Vec<i32>, ms: u64) {
    counts.resize(bounds.len() + 1, 0);
    counts[bucket(bounds, ms)] += 1;
}

/// Adds `other` into `into`, bucket by bucket.
pub fn add_all(into: &mut Vec<i32>, other: &[i32]) {
    if into.len() < other.len() {
        into.resize(other.len(), 0);
    }
    for (a, b) in into.iter_mut().zip(other) {
        *a += *b;
    }
}

/// The `p`-th percentile (0 to 100) in ms, interpolated inside its bucket
/// and rounded to 10 ms; None without data. The overflow bucket reports
/// its lower edge (the last bound): "at least this".
pub fn percentile(bounds: &[u32], counts: &[i32], p: f64) -> Option<u32> {
    let total: i64 = counts.iter().map(|c| i64::from((*c).max(0))).sum();
    if total == 0 || bounds.is_empty() {
        return None;
    }
    let rank = (p.clamp(0.0, 100.0) / 100.0 * total as f64).max(1.0);
    let mut seen = 0f64;
    for (i, c) in counts.iter().enumerate() {
        let c = f64::from((*c).max(0));
        if c > 0.0 && seen + c >= rank {
            if i >= bounds.len() {
                return Some(*bounds.last().expect("bounds"));
            }
            let lo = if i == 0 { 0.0 } else { f64::from(bounds[i - 1]) };
            let hi = f64::from(bounds[i]);
            let v = lo + (hi - lo) * ((rank - seen) / c);
            return Some(((v / 10.0).round() * 10.0) as u32);
        }
        seen += c;
    }
    bounds.last().copied()
}

/// What one provider brought to the top of a page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Contribution {
    /// Top results it found (alone or with others).
    pub in_top: u32,
    /// Top results nobody else found.
    pub only_here: u32,
}

/// Per provider, over the first `TOP` merged results.
pub fn contribution(results: &[Merged]) -> HashMap<Kind, Contribution> {
    let mut out: HashMap<Kind, Contribution> = HashMap::new();
    for m in results.iter().take(TOP) {
        for k in &m.sources {
            out.entry(*k).or_default().in_top += 1;
        }
        if let [only] = m.sources.as_slice() {
            out.entry(*only).or_default().only_here += 1;
        }
    }
    out
}

/// Top results found by two or more providers.
pub fn agreed(results: &[Merged]) -> usize {
    results.iter().take(TOP).filter(|m| m.sources.len() > 1).count()
}

/// The panel's time axis: its end in ms, a round number above the longest
/// deadline or time shown (never below 500 ms). Strictly above, so a
/// deadline mark never sits on the bar's rounded end.
pub fn axis_end(longest_ms: u64) -> u64 {
    const STEPS: &[u64] = &[500, 1000, 1500, 2000, 3000, 4000, 5000];
    STEPS.iter().copied().find(|s| *s > longest_ms).unwrap_or(longest_ms / 1000 * 1000 + 1000)
}

/// `ms` as a share of `end`, 0 to 100, for bar widths. A tiny but real
/// time still shows as a sliver.
pub fn share(ms: u64, end: u64) -> f64 {
    if end == 0 {
        return 0.0;
    }
    let s = (ms as f64 / end as f64 * 100.0).clamp(0.0, 100.0);
    if ms > 0 { s.max(1.0) } else { s }
}

/// "412 ms" below a second, "1.5 s" above.
pub fn duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 10_000 {
        let tenths = (ms + 50) / 100;
        if tenths.is_multiple_of(10) {
            format!("{} s", tenths / 10)
        } else {
            format!("{}.{} s", tenths / 10, tenths % 10)
        }
    } else {
        format!("{} s", (ms + 500) / 1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use url::Url;

    fn m(url: &str, sources: &[Kind]) -> Merged {
        Merged {
            url: Url::parse(url).unwrap(),
            title: String::new(),
            snippet: String::new(),
            extra: Vec::new(),
            age: None,
            sources: sources.to_vec(),
            score: 0.0,
        }
    }

    #[test]
    fn buckets_take_their_upper_bound_and_overflow() {
        assert_eq!(bucket(SEARCH_BOUNDS, 0), 0);
        assert_eq!(bucket(SEARCH_BOUNDS, 50), 0);
        assert_eq!(bucket(SEARCH_BOUNDS, 51), 1);
        assert_eq!(bucket(SEARCH_BOUNDS, 3000), SEARCH_BOUNDS.len() - 1);
        assert_eq!(bucket(SEARCH_BOUNDS, 3001), SEARCH_BOUNDS.len());
        let mut c = Vec::new();
        add(SEARCH_BOUNDS, &mut c, 120);
        assert_eq!(c.len(), SEARCH_BOUNDS.len() + 1);
        assert_eq!(c[2], 1);
    }

    #[test]
    fn percentiles_interpolate_inside_buckets() {
        assert_eq!(percentile(SEARCH_BOUNDS, &empty(SEARCH_BOUNDS), 50.0), None);
        // Ten calls, all in the 200-300 ms bucket: the median is mid-bucket.
        let mut c = empty(SEARCH_BOUNDS);
        for _ in 0..10 {
            add(SEARCH_BOUNDS, &mut c, 250);
        }
        assert_eq!(percentile(SEARCH_BOUNDS, &c, 50.0), Some(250));
        assert_eq!(percentile(SEARCH_BOUNDS, &c, 100.0), Some(300));
        // Nine fast and one slow: p50 fast, p95 in the slow bucket.
        let mut c = empty(SEARCH_BOUNDS);
        for _ in 0..9 {
            add(SEARCH_BOUNDS, &mut c, 80);
        }
        add(SEARCH_BOUNDS, &mut c, 1800);
        assert!(percentile(SEARCH_BOUNDS, &c, 50.0).unwrap() <= 100);
        let p95 = percentile(SEARCH_BOUNDS, &c, 95.0).unwrap();
        assert!((1500..=2000).contains(&p95), "{p95}");
        // Overflow reports "at least the last bound".
        let mut c = empty(AI_BOUNDS);
        add(AI_BOUNDS, &mut c, 500_000);
        assert_eq!(percentile(AI_BOUNDS, &c, 50.0), Some(120_000));
    }

    #[test]
    fn histograms_add_up_across_days() {
        let mut a = empty(SEARCH_BOUNDS);
        add(SEARCH_BOUNDS, &mut a, 10);
        let mut b = empty(SEARCH_BOUNDS);
        add(SEARCH_BOUNDS, &mut b, 10);
        add(SEARCH_BOUNDS, &mut b, 2500);
        add_all(&mut a, &b);
        assert_eq!(a.iter().sum::<i32>(), 3);
        assert_eq!(a[0], 2);
        // A short stored array (older bounds) still adds.
        let mut short = vec![1, 2];
        add_all(&mut short, &b);
        assert_eq!(short.len(), b.len());
        assert_eq!(short[0], 2);
    }

    #[test]
    fn contribution_counts_the_top_ten_only() {
        let (b, w, mw) = (Kind::Brave, Kind::Wikipedia, Kind::Mwmbl);
        let mut page = vec![
            m("https://a.org/", &[b, w]),
            m("https://b.org/", &[b]),
            m("https://c.org/", &[w]),
            m("https://d.org/", &[b, mw]),
        ];
        for i in 0..10 {
            page.push(m(&format!("https://late{i}.org/"), &[mw]));
        }
        let c = contribution(&page);
        assert_eq!(c[&b], Contribution { in_top: 3, only_here: 1 });
        assert_eq!(c[&w], Contribution { in_top: 2, only_here: 1 });
        // Six of Mwmbl's ten late results made the top ten.
        assert_eq!(c[&mw], Contribution { in_top: 7, only_here: 6 });
        assert_eq!(agreed(&page), 2);
        assert!(contribution(&[]).is_empty());
    }

    #[test]
    fn axis_ends_on_round_numbers() {
        assert_eq!(axis_end(0), 500);
        assert_eq!(axis_end(412), 500);
        assert_eq!(axis_end(1499), 1500);
        assert_eq!(axis_end(1500), 2000, "a 1.5 s deadline sits at 75%, not on the end");
        assert_eq!(axis_end(3000), 4000);
        assert_eq!(axis_end(7200), 8000);
        assert_eq!(axis_end(8000), 9000);
        assert_eq!(share(0, 1500), 0.0);
        assert_eq!(share(3, 1500), 1.0);
        assert_eq!(share(750, 1500), 50.0);
        assert_eq!(share(9000, 1500), 100.0);
        assert_eq!(share(10, 0), 0.0);
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration(0), "0 ms");
        assert_eq!(duration(412), "412 ms");
        assert_eq!(duration(999), "999 ms");
        assert_eq!(duration(1000), "1 s");
        assert_eq!(duration(1460), "1.5 s");
        assert_eq!(duration(1950), "2 s");
        assert_eq!(duration(8400), "8.4 s");
        assert_eq!(duration(42_400), "42 s");
    }
}
