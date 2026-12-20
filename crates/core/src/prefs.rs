//! Search preferences. Anonymous people keep them in a cookie (AGENTS.md
//! decision 11), signed-in people in their account; both use this one type
//! and the same strict parsing, so a hand-edited cookie can never put a
//! value on the page that the settings form could not.
//!
//! Cookie format: base64url (no padding) of compact JSON. Anything that
//! does not decode is ignored as a whole: the person gets the defaults.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};

use crate::rules::{self, Rules};

/// Bigger cookies are not even decoded.
/// Room for 30 site rules and the longest model id, under the browsers'
/// 4 KB cookie limit (M6).
pub const MAX_COOKIE_LEN: usize = 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    Auto,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafeSearch {
    Off,
    #[default]
    Moderate,
    Strict,
}

/// When the AI answer appears (decision 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiTrigger {
    /// Question-like queries only.
    #[default]
    Auto,
    Always,
    /// Only after pressing Ask.
    OnRequest,
}

/// Regions offered in settings: `(code, label)`. `all` means no region.
/// Codes are `country-language`, the shape the providers use.
pub const REGIONS: &[(&str, &str)] = &[
    ("all", "No region"),
    ("au-en", "Australia"),
    ("at-de", "Austria"),
    ("be-nl", "Belgium (Dutch)"),
    ("be-fr", "Belgium (French)"),
    ("br-pt", "Brazil"),
    ("ca-en", "Canada (English)"),
    ("ca-fr", "Canada (French)"),
    ("dk-da", "Denmark"),
    ("fi-fi", "Finland"),
    ("fr-fr", "France"),
    ("de-de", "Germany"),
    ("in-en", "India"),
    ("ie-en", "Ireland"),
    ("it-it", "Italy"),
    ("jp-ja", "Japan"),
    ("mx-es", "Mexico"),
    ("nl-nl", "Netherlands"),
    ("nz-en", "New Zealand"),
    ("no-no", "Norway"),
    ("pl-pl", "Poland"),
    ("pt-pt", "Portugal"),
    ("es-es", "Spain"),
    ("se-sv", "Sweden"),
    ("ch-de", "Switzerland (German)"),
    ("ch-fr", "Switzerland (French)"),
    ("gb-en", "United Kingdom"),
    ("us-en", "United States"),
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Prefs {
    #[serde(rename = "t")]
    pub theme: Theme,
    #[serde(rename = "s")]
    pub safe_search: SafeSearch,
    #[serde(rename = "r")]
    pub region: String,
    /// Open results in a new tab.
    #[serde(rename = "n")]
    pub new_tab: bool,
    #[serde(rename = "a")]
    pub ai: AiTrigger,
    /// The privacy card was dismissed (decision 4, amended in M3).
    #[serde(rename = "o", skip_serializing_if = "std::ops::Not::not")]
    pub notice_seen: bool,
    /// The AI model picked in Settings (`<connection id>:<model>`), empty
    /// for the instance default. The server checks it against the enabled
    /// models on every use.
    #[serde(rename = "m", skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Personal site rules (decision 6, M6): at most `rules::MAX_PERSONAL`,
    /// each domain at most `MAX_RULE_DOMAIN` characters.
    #[serde(rename = "d", skip_serializing_if = "Rules::is_empty")]
    pub sites: Rules,
    /// The search stats line is hidden (M8; shown by default).
    #[serde(rename = "x", skip_serializing_if = "std::ops::Not::not")]
    pub hide_stats: bool,
    /// The stats panel was left open (M8; closed by default).
    #[serde(rename = "w", skip_serializing_if = "std::ops::Not::not")]
    pub stats_open: bool,
}

/// Personal rule domains are capped so 30 of them fit the cookie.
pub const MAX_RULE_DOMAIN: usize = 63;

/// Whether `d` may be kept as a personal rule.
pub fn is_personal_rule_domain(d: &str) -> bool {
    d.len() <= MAX_RULE_DOMAIN && rules::is_rule_domain(d)
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            theme: Theme::Auto,
            safe_search: SafeSearch::Moderate,
            region: "all".into(),
            new_tab: false,
            ai: AiTrigger::Auto,
            notice_seen: false,
            model: String::new(),
            sites: Rules::new(),
            hide_stats: false,
            stats_open: false,
        }
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("unknown {0}")]
pub struct Invalid(pub &'static str);

impl Prefs {
    /// From a cookie value; the defaults for anything unreadable.
    pub fn from_cookie(value: &str) -> Prefs {
        if value.len() > MAX_COOKIE_LEN {
            return Prefs::default();
        }
        URL_SAFE_NO_PAD
            .decode(value)
            .ok()
            .and_then(|b| serde_json::from_slice::<Prefs>(&b).ok())
            .filter(Prefs::is_valid)
            .unwrap_or_default()
    }

    pub fn to_cookie(&self) -> String {
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(self).expect("prefs serialize"))
    }

    /// From an account's stored JSON; the defaults for anything unreadable.
    pub fn from_json(v: &serde_json::Value) -> Prefs {
        serde_json::from_value::<Prefs>(v.clone()).ok().filter(Prefs::is_valid).unwrap_or_default()
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self).expect("prefs serialize")
    }

    /// From the settings form's strings. Unlike the cookie, a bad value is
    /// an error: the form only offers valid ones.
    pub fn from_form(
        theme: &str,
        safe_search: &str,
        region: &str,
        new_tab: bool,
        ai: &str,
        show_stats: bool,
    ) -> Result<Prefs, Invalid> {
        let theme = match theme {
            "auto" => Theme::Auto,
            "light" => Theme::Light,
            "dark" => Theme::Dark,
            _ => return Err(Invalid("theme")),
        };
        let safe_search = match safe_search {
            "off" => SafeSearch::Off,
            "moderate" => SafeSearch::Moderate,
            "strict" => SafeSearch::Strict,
            _ => return Err(Invalid("safe search level")),
        };
        if !is_region(region) {
            return Err(Invalid("region"));
        }
        let ai = match ai {
            "auto" => AiTrigger::Auto,
            "always" => AiTrigger::Always,
            "on_request" => AiTrigger::OnRequest,
            _ => return Err(Invalid("AI answer setting")),
        };
        Ok(Prefs {
            theme,
            safe_search,
            region: region.into(),
            new_tab,
            ai,
            hide_stats: !show_stats,
            ..Prefs::default()
        })
    }

    fn is_valid(&self) -> bool {
        is_region(&self.region)
            && is_model_id(&self.model)
            && self.sites.len() <= rules::MAX_PERSONAL
            && self.sites.keys().all(|d| is_personal_rule_domain(d))
    }

    /// For templates: `auto`, `light` or `dark`.
    pub fn theme_str(&self) -> &'static str {
        match self.theme {
            Theme::Auto => "auto",
            Theme::Light => "light",
            Theme::Dark => "dark",
        }
    }

    pub fn safe_search_str(&self) -> &'static str {
        match self.safe_search {
            SafeSearch::Off => "off",
            SafeSearch::Moderate => "moderate",
            SafeSearch::Strict => "strict",
        }
    }

    pub fn ai_str(&self) -> &'static str {
        match self.ai {
            AiTrigger::Auto => "auto",
            AiTrigger::Always => "always",
            AiTrigger::OnRequest => "on_request",
        }
    }
}

/// A plausible model preference: empty, or at most 300 printable characters.
pub fn is_model_id(m: &str) -> bool {
    m.len() <= 300 && !m.chars().any(char::is_control)
}

pub fn is_region(code: &str) -> bool {
    REGIONS.iter().any(|(c, _)| *c == code)
}

#[cfg(test)]
mod notice_tests {
    use super::*;

    #[test]
    fn notice_seen_round_trips_and_stays_out_of_fresh_cookies() {
        let fresh = Prefs::default();
        assert!(
            !URL_SAFE_NO_PAD
                .decode(fresh.to_cookie())
                .map(|b| String::from_utf8(b).unwrap())
                .unwrap()
                .contains("\"o\"")
        );
        let seen = Prefs { notice_seen: true, ..Prefs::default() };
        assert_eq!(Prefs::from_cookie(&seen.to_cookie()), seen);
        assert_eq!(Prefs::from_json(&seen.to_json()), seen);
        assert!(!Prefs::from_form("auto", "moderate", "all", false, "auto", true).unwrap().notice_seen);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn custom() -> Prefs {
        Prefs {
            theme: Theme::Dark,
            safe_search: SafeSearch::Off,
            region: "nl-nl".into(),
            new_tab: true,
            ai: AiTrigger::OnRequest,
            notice_seen: true,
            model: "0b9c6d2e-1111-4222-8333-944455556666:qwen3".into(),
            sites: Rules::new(),
            hide_stats: true,
            stats_open: true,
        }
    }

    #[test]
    fn cookie_round_trip_is_compact() {
        let p = custom();
        let c = p.to_cookie();
        assert_eq!(Prefs::from_cookie(&c), p);
        // Everything set, a model id included: still small.
        assert!(c.len() < 200, "{} bytes: {c}", c.len());
        let longest = Prefs { model: "m".repeat(300), ..custom() };
        assert_eq!(Prefs::from_cookie(&longest.to_cookie()), longest, "the longest model fits the cap");
        assert!(c.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'), "cookie-safe: {c}");
    }

    #[test]
    fn bad_cookies_give_the_defaults() {
        let enc = |s: &str| URL_SAFE_NO_PAD.encode(s);
        for bad in [
            "".to_string(),
            "not base64!".into(),
            enc("not json"),
            enc(r#"{"t":"neon"}"#),
            enc(r#"{"r":"xx-xx"}"#),
            enc(r#"{"t":"dark","evil":"<script>"}"#),
            "A".repeat(MAX_COOKIE_LEN + 1),
        ] {
            assert_eq!(Prefs::from_cookie(&bad), Prefs::default(), "{bad}");
        }
    }

    #[test]
    fn missing_fields_take_their_default() {
        let p = Prefs::from_cookie(&URL_SAFE_NO_PAD.encode(r#"{"t":"light"}"#));
        assert_eq!(p, Prefs { theme: Theme::Light, ..Prefs::default() });
    }

    #[test]
    fn json_round_trip_and_fallback() {
        let p = custom();
        assert_eq!(Prefs::from_json(&p.to_json()), p);
        assert_eq!(Prefs::from_json(&serde_json::json!({ "r": "mars" })), Prefs::default());
        assert_eq!(Prefs::from_json(&serde_json::json!({})), Prefs::default());
    }

    #[test]
    fn form_is_strict() {
        assert_eq!(
            Prefs::from_form("dark", "off", "nl-nl", true, "on_request", true),
            Ok(Prefs { notice_seen: false, model: String::new(), hide_stats: false, stats_open: false, ..custom() })
        );
        assert_eq!(Prefs::from_form("neon", "off", "nl-nl", true, "auto", true), Err(Invalid("theme")));
        assert_eq!(Prefs::from_form("dark", "off", "xx-xx", true, "auto", true), Err(Invalid("region")));
        assert_eq!(Prefs::from_form("dark", "spicy", "all", true, "auto", true), Err(Invalid("safe search level")));
        assert_eq!(Prefs::from_form("dark", "off", "all", true, "never", true), Err(Invalid("AI answer setting")));
    }

    #[test]
    fn regions_are_unique() {
        let mut codes: Vec<_> = REGIONS.iter().map(|(c, _)| *c).collect();
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), REGIONS.len());
    }
}

#[cfg(test)]
mod site_rule_tests {
    use super::*;
    use crate::rules::Rule;

    #[test]
    fn site_rules_round_trip_and_the_fullest_cookie_fits() {
        let mut p = Prefs::default();
        p.sites.insert("pinterest.com".into(), Rule::Block);
        p.sites.insert("docs.rs".into(), Rule::Raise);
        assert_eq!(Prefs::from_cookie(&p.to_cookie()), p);
        assert_eq!(Prefs::from_json(&p.to_json()), p);
        // 30 rules on the longest domains plus the longest model.
        let mut full =
            Prefs { model: "m".repeat(300), notice_seen: true, hide_stats: true, stats_open: true, ..Prefs::default() };
        for i in 0..rules::MAX_PERSONAL {
            let d = format!("{i:02}{}.org", "a".repeat(MAX_RULE_DOMAIN - 6));
            assert!(is_personal_rule_domain(&d), "{d}");
            full.sites.insert(d, Rule::Lower);
        }
        let c = full.to_cookie();
        assert!(c.len() <= MAX_COOKIE_LEN, "{} bytes", c.len());
        assert_eq!(Prefs::from_cookie(&c), full);
    }

    #[test]
    fn bad_site_rules_give_the_defaults() {
        let mut p = Prefs::default();
        p.sites.insert("www.example.org".into(), Rule::Block);
        assert_eq!(Prefs::from_cookie(&p.to_cookie()), Prefs::default());
        let mut many = Prefs::default();
        for i in 0..=rules::MAX_PERSONAL {
            many.sites.insert(format!("s{i}.org"), Rule::Block);
        }
        assert_eq!(Prefs::from_cookie(&many.to_cookie()), Prefs::default());
        let raw = URL_SAFE_NO_PAD.encode(br#"{"d":{"example.org":"x"}}"#);
        assert_eq!(Prefs::from_cookie(&raw), Prefs::default());
    }
}

#[cfg(test)]
mod stats_tests {
    use super::*;

    #[test]
    fn stats_prefs_default_off_round_trip_and_stay_out_of_fresh_cookies() {
        let fresh = Prefs::default();
        assert!(!fresh.hide_stats && !fresh.stats_open);
        let json = String::from_utf8(URL_SAFE_NO_PAD.decode(fresh.to_cookie()).unwrap()).unwrap();
        assert!(!json.contains("\"x\"") && !json.contains("\"w\""), "{json}");
        let set = Prefs { hide_stats: true, stats_open: true, ..Prefs::default() };
        assert_eq!(Prefs::from_cookie(&set.to_cookie()), set);
        assert_eq!(Prefs::from_json(&set.to_json()), set);
        assert!(Prefs::from_form("auto", "moderate", "all", false, "auto", false).unwrap().hide_stats);
        assert!(!Prefs::from_form("auto", "moderate", "all", false, "auto", true).unwrap().hide_stats);
    }
}
