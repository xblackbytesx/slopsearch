//! Many providers' hits into one ranked list (M2 plan step 3): weighted
//! reciprocal rank fusion, duplicates merged by `links::dedupe_key`.

use std::collections::HashMap;

use url::Url;

use crate::links;
use crate::provider::{Hit, Kind};

/// The usual RRF constant: damps the gap between rank 1 and rank 2.
const K: f64 = 60.0;

/// One provider's ranked hits.
#[derive(Debug, Clone)]
pub struct Ranked {
    pub kind: Kind,
    pub weight: f64,
    pub hits: Vec<Hit>,
}

/// One result on the page.
#[derive(Debug, Clone, PartialEq)]
pub struct Merged {
    pub url: Url,
    pub title: String,
    pub snippet: String,
    pub extra: Vec<String>,
    pub age: Option<String>,
    /// Every provider that found it, in the order they are listed.
    pub sources: Vec<Kind>,
    pub score: f64,
}

struct Acc {
    merged: Merged,
    title_weight: f64,
    snippet_weight: f64,
}

/// Highest score first; ties keep the order results were first seen in
/// (lists in the given order, then rank), so the outcome is deterministic.
pub fn merge(lists: &[Ranked]) -> Vec<Merged> {
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<Acc> = Vec::new();
    for list in lists {
        let mut seen_here = std::collections::HashSet::new();
        for (rank, h) in list.hits.iter().enumerate() {
            let key = links::dedupe_key(&h.url);
            // A provider repeating a result counts once, at its best rank.
            if !seen_here.insert(key.clone()) {
                continue;
            }
            let gain = list.weight / (K + rank as f64 + 1.0);
            match index.get(&key) {
                Some(&i) => {
                    let a = &mut out[i];
                    a.merged.score += gain;
                    a.merged.sources.push(list.kind);
                    if list.weight > a.title_weight && !h.title.is_empty() {
                        a.merged.title = h.title.clone();
                        a.title_weight = list.weight;
                    }
                    if !h.snippet.is_empty() && (a.merged.snippet.is_empty() || list.weight > a.snippet_weight) {
                        a.merged.snippet = h.snippet.clone();
                        a.snippet_weight = list.weight;
                    }
                    if a.merged.extra.is_empty() {
                        a.merged.extra = h.extra.clone();
                    }
                    if a.merged.age.is_none() {
                        a.merged.age = h.age.clone();
                    }
                }
                None => {
                    index.insert(key, out.len());
                    out.push(Acc {
                        merged: Merged {
                            url: h.url.clone(),
                            title: h.title.clone(),
                            snippet: h.snippet.clone(),
                            extra: h.extra.clone(),
                            age: h.age.clone(),
                            sources: vec![list.kind],
                            score: gain,
                        },
                        title_weight: list.weight,
                        snippet_weight: if h.snippet.is_empty() { f64::MIN } else { list.weight },
                    });
                }
            }
        }
    }
    let mut merged: Vec<Merged> = out.into_iter().map(|a| a.merged).collect();
    // Stable: equal scores keep first-seen order.
    merged.sort_by(|a, b| b.score.total_cmp(&a.score));
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(url: &str, title: &str, snippet: &str) -> Hit {
        Hit { url: links::clean(url).unwrap(), title: title.into(), snippet: snippet.into(), extra: vec![], age: None }
    }

    #[test]
    fn agreement_lifts_a_result_and_duplicates_merge() {
        let lists = [
            Ranked {
                kind: Kind::Brave,
                weight: 1.0,
                hits: vec![h("https://a.org/", "A from Brave", ""), h("https://b.org/", "B", "b snippet")],
            },
            Ranked {
                kind: Kind::Mwmbl,
                weight: 0.4,
                hits: vec![h("http://www.b.org", "B mwmbl", "other"), h("https://a.org/?utm_source=x", "A", "a text")],
            },
        ];
        let m = merge(&lists);
        assert_eq!(m.len(), 2);
        // a: 1/61 + 0.4/62; b: 1/62 + 0.4/61. a wins narrowly.
        assert_eq!(m[0].url.as_str(), "https://a.org/");
        assert_eq!(m[0].sources, vec![Kind::Brave, Kind::Mwmbl]);
        assert_eq!(m[0].title, "A from Brave", "the heavier provider's title");
        assert_eq!(m[0].snippet, "a text", "any snippet beats none");
        assert_eq!(m[1].snippet, "b snippet", "the heavier provider's snippet");
    }

    #[test]
    fn weights_order_single_sources_and_ties_are_stable() {
        let lists = [
            Ranked { kind: Kind::Mwmbl, weight: 0.4, hits: vec![h("https://low.org/", "low", "")] },
            Ranked { kind: Kind::Brave, weight: 1.0, hits: vec![h("https://high.org/", "high", "")] },
            Ranked { kind: Kind::Marginalia, weight: 0.4, hits: vec![h("https://tie.org/", "tie", "")] },
        ];
        let m = merge(&lists);
        let order: Vec<_> = m.iter().map(|x| x.title.as_str()).collect();
        assert_eq!(order, ["high", "low", "tie"]);
        assert_eq!(merge(&lists), m, "deterministic");
    }

    #[test]
    fn a_provider_repeating_itself_counts_once() {
        let lists = [Ranked {
            kind: Kind::Brave,
            weight: 1.0,
            hits: vec![h("https://a.org/", "A", ""), h("https://a.org", "A again", "")],
        }];
        let m = merge(&lists);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].sources, vec![Kind::Brave]);
        assert!((m[0].score - 1.0 / 61.0).abs() < 1e-12);
        assert!(merge(&[]).is_empty());
    }
}
