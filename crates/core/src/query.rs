//! What a typed query becomes before anything uses it: the search page, the
//! providers (M2) and the caches (M2, M4) all start from [`normalize`].

/// Longer queries are cut here (on a character boundary). Providers refuse
/// far shorter ones than any person types; this only bounds the work.
pub const MAX_CHARS: usize = 400;

/// Trims, turns every run of whitespace or control characters into one
/// space and caps the length. None when nothing is left.
pub fn normalize(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len().min(MAX_CHARS * 4));
    let mut count = 0;
    let mut gap = false;
    for c in raw.chars() {
        if c.is_whitespace() || c.is_control() {
            gap = !out.is_empty();
            continue;
        }
        if count == MAX_CHARS {
            break;
        }
        if gap {
            if count + 1 == MAX_CHARS {
                break;
            }
            out.push(' ');
            count += 1;
            gap = false;
        }
        out.push(c);
        count += 1;
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whitespace_collapses_and_ends_are_trimmed() {
        assert_eq!(normalize("  rust \t axum\n\nhtmx  ").as_deref(), Some("rust axum htmx"));
        assert_eq!(normalize("a\u{0}b").as_deref(), Some("a b"), "control characters count as gaps");
        assert_eq!(normalize("   "), None);
        assert_eq!(normalize(""), None);
        assert_eq!(normalize("\u{3000}東京\u{3000}").as_deref(), Some("東京"), "ideographic space is whitespace");
    }

    #[test]
    fn length_is_capped_on_characters_without_a_trailing_space() {
        let long = "é".repeat(MAX_CHARS + 50);
        let n = normalize(&long).unwrap();
        assert_eq!(n.chars().count(), MAX_CHARS);
        let words = "ab ".repeat(MAX_CHARS);
        let n = normalize(&words).unwrap();
        assert!(n.chars().count() <= MAX_CHARS && !n.ends_with(' '), "{n:?}");
    }
}
