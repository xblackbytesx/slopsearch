//! Shapes of the secrets slopsearch hands out. The prefix names the kind, so
//! a session cookie can never be mistaken for an invite token.

/// One-time invite links.
pub const INVITE_PREFIX: &str = "ssi_";
/// Browser session cookies.
pub const SESSION_PREFIX: &str = "sss_";

/// Length of the random part: 32 bytes, base64url without padding.
pub const BODY_LEN: usize = 43;

/// Whether `s` is `prefix` followed by exactly [`BODY_LEN`] base64url chars.
pub fn is_shaped(s: &str, prefix: &str) -> bool {
    s.strip_prefix(prefix).is_some_and(|body| {
        body.len() == BODY_LEN && body.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_checks_prefix_length_and_alphabet() {
        let ok = format!("{SESSION_PREFIX}{}", "A".repeat(BODY_LEN));
        assert!(is_shaped(&ok, SESSION_PREFIX));
        assert!(!is_shaped(&ok, INVITE_PREFIX), "prefix names the kind");
        assert!(!is_shaped(&format!("{SESSION_PREFIX}{}", "A".repeat(BODY_LEN - 1)), SESSION_PREFIX));
        assert!(!is_shaped(&format!("{SESSION_PREFIX}{}=", "A".repeat(BODY_LEN - 1)), SESSION_PREFIX), "no padding");
        assert!(!is_shaped(&format!("{SESSION_PREFIX}{}+", "A".repeat(BODY_LEN - 1)), SESSION_PREFIX), "url-safe only");
        assert!(!is_shaped("", SESSION_PREFIX));
    }
}
