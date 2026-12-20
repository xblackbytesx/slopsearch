//! Site rules (decision 6, amended in M6): raise, lower or block a site.
//! The instance has a list for everyone; a person's rule for the same
//! domain replaces it. Both apply after the shared result cache.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use url::Url;

use crate::merge::Merged;
use crate::net;

/// A person keeps at most this many, so the preference cookie stays small.
pub const MAX_PERSONAL: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rule {
    #[serde(rename = "r")]
    Raise,
    #[serde(rename = "l")]
    Lower,
    #[serde(rename = "b")]
    Block,
}

impl Rule {
    pub fn parse(s: &str) -> Option<Rule> {
        Some(match s {
            "raise" => Rule::Raise,
            "lower" => Rule::Lower,
            "block" => Rule::Block,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Rule::Raise => "raise",
            Rule::Lower => "lower",
            Rule::Block => "block",
        }
    }

    /// For lists: "Raised", "Lowered", "Blocked".
    pub fn label(self) -> &'static str {
        match self {
            Rule::Raise => "Raised",
            Rule::Lower => "Lowered",
            Rule::Block => "Blocked",
        }
    }

    fn factor(self) -> f64 {
        match self {
            Rule::Raise => 2.0,
            Rule::Lower => 0.5,
            Rule::Block => 0.0,
        }
    }
}

/// Domain (lowercase, no `www.`) to rule.
pub type Rules = BTreeMap<String, Rule>;

/// The domain a rule is kept under: from a bare host or a pasted URL,
/// lowercased, without `www.`. None for IP addresses and non-domains.
pub fn rule_domain(input: &str) -> Option<String> {
    let t = input.trim();
    let host = match Url::parse(t) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => u.host_str()?.to_string(),
        _ => t.split(['/', '?', '#']).next()?.rsplit('@').next()?.split(':').next()?.to_string(),
    };
    let d = net::domain(&host)?;
    let d = d.strip_prefix("www.").map(str::to_string).unwrap_or(d);
    net::domain(&d)
}

/// Whether a stored rule key is well formed (what `rule_domain` gives).
pub fn is_rule_domain(d: &str) -> bool {
    rule_domain(d).as_deref() == Some(d)
}

/// The rule for `host`: the most specific domain wins (`docs.example.org`
/// before `example.org`), a personal rule before the instance's.
pub fn rule_for(host: &str, instance: &Rules, personal: &Rules) -> Option<Rule> {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    let mut d = h.as_str();
    loop {
        if let Some(r) = personal.get(d).or_else(|| instance.get(d)) {
            return Some(*r);
        }
        match d.split_once('.') {
            // Never down to the bare top-level domain.
            Some((_, rest)) if rest.contains('.') => d = rest,
            _ => return None,
        }
    }
}

/// Blocks, raises and lowers, then re-ranks by score; ties keep their
/// order, so the outcome is deterministic.
pub fn apply(results: &[Merged], instance: &Rules, personal: &Rules) -> Vec<Merged> {
    if instance.is_empty() && personal.is_empty() {
        return results.to_vec();
    }
    let mut out: Vec<Merged> = results
        .iter()
        .filter_map(|m| {
            let rule = m.url.host_str().and_then(|h| rule_for(h, instance, personal));
            match rule {
                Some(Rule::Block) => None,
                Some(r) => {
                    let mut m = m.clone();
                    m.score *= r.factor();
                    Some(m)
                }
                None => Some(m.clone()),
            }
        })
        .collect();
    out.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(url: &str, score: f64) -> Merged {
        Merged {
            url: Url::parse(url).unwrap(),
            title: String::new(),
            snippet: String::new(),
            extra: Vec::new(),
            age: None,
            sources: Vec::new(),
            score,
        }
    }

    fn hosts(v: &[Merged]) -> Vec<&str> {
        v.iter().map(|m| m.url.host_str().unwrap()).collect()
    }

    #[test]
    fn domains_come_from_hosts_or_pasted_links() {
        assert_eq!(rule_domain("Example.org").as_deref(), Some("example.org"));
        assert_eq!(rule_domain("www.example.org").as_deref(), Some("example.org"));
        assert_eq!(rule_domain("https://www.Pinterest.com/pin/1?x=2").as_deref(), Some("pinterest.com"));
        assert_eq!(rule_domain("docs.rs/serde").as_deref(), Some("docs.rs"));
        assert_eq!(rule_domain("user@host.example.org:8080/x").as_deref(), Some("host.example.org"));
        for bad in ["", "localhost", "10.0.0.1", "http://[::1]/", "org", "javascript:alert(1)", "exa mple.org"] {
            assert_eq!(rule_domain(bad), None, "{bad}");
        }
        assert!(is_rule_domain("example.org") && !is_rule_domain("www.example.org") && !is_rule_domain("EX.org"));
    }

    #[test]
    fn the_most_specific_rule_wins_and_personal_beats_instance() {
        let instance: Rules = [("example.org".into(), Rule::Block), ("spam.test".into(), Rule::Block)].into();
        let personal: Rules = [("docs.example.org".into(), Rule::Raise), ("spam.test".into(), Rule::Lower)].into();
        assert_eq!(rule_for("www.example.org", &instance, &personal), Some(Rule::Block));
        assert_eq!(rule_for("docs.example.org", &instance, &personal), Some(Rule::Raise));
        assert_eq!(rule_for("a.docs.example.org", &instance, &personal), Some(Rule::Raise));
        assert_eq!(rule_for("spam.test", &instance, &personal), Some(Rule::Lower));
        assert_eq!(rule_for("notexample.org", &instance, &personal), None);
        // Never matched against the bare top-level domain.
        let tld: Rules = [("org".into(), Rule::Block)].into();
        assert_eq!(rule_for("example.org", &tld, &Rules::new()), None);
    }

    #[test]
    fn apply_blocks_raises_lowers_and_reranks_stably() {
        let r = vec![
            m("https://a.test/", 0.04),
            m("https://b.test/", 0.03),
            m("https://c.test/", 0.02),
            m("https://d.test/", 0.02),
        ];
        assert_eq!(hosts(&apply(&r, &Rules::new(), &Rules::new())), ["a.test", "b.test", "c.test", "d.test"]);
        let personal: Rules =
            [("a.test".into(), Rule::Lower), ("c.test".into(), Rule::Raise), ("b.test".into(), Rule::Block)].into();
        // c is raised to 0.04; a is lowered to 0.02, tying d, and stays ahead of it.
        assert_eq!(hosts(&apply(&r, &Rules::new(), &personal)), ["c.test", "a.test", "d.test"]);
    }
}
