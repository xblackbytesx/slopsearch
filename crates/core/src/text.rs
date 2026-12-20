//! Provider text to plain text. Snippets arrive with markup (Wikipedia's
//! `<span class="searchmatch">`, Brave's `<strong>`), entities and stray
//! whitespace; the page escapes whatever comes out of here, so this only has
//! to make it readable, never safe.

/// Snippets longer than this are cut on a word boundary with an ellipsis.
pub const SNIPPET_CHARS: usize = 320;
pub const TITLE_CHARS: usize = 160;

/// Tags stripped, entities decoded, whitespace collapsed, capped at `max`
/// characters.
pub fn plain(raw: &str, max: usize) -> String {
    let decoded = decode_entities(&strip_tags(raw));
    let mut out = String::with_capacity(decoded.len());
    for word in decoded.split(|c: char| c.is_whitespace() || c.is_control()) {
        if word.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    cap(out, max)
}

fn strip_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest[1..].find(';').map(|e| e + 1).filter(|&e| e <= 10);
        let decoded = end.and_then(|e| entity(&rest[1..e]).map(|c| (c, e)));
        match decoded {
            Some((c, e)) => {
                out.push(c);
                rest = &rest[e + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    if let Some(num) = name.strip_prefix('#') {
        let code = match num.strip_prefix(['x', 'X']) {
            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
            None => num.parse().ok()?,
        };
        return char::from_u32(code).filter(|c| !c.is_control() || c.is_whitespace());
    }
    Some(match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "hellip" => '…',
        "mdash" => '\u{2014}',
        "ndash" => '\u{2013}',
        "lsquo" => '‘',
        "rsquo" => '’',
        "ldquo" => '“',
        "rdquo" => '”',
        "middot" => '·',
        _ => return None,
    })
}

/// At most `max` characters; a cut text ends on a word boundary with "…".
fn cap(s: String, max: usize) -> String {
    if s.chars().count() <= max {
        return s;
    }
    let cut: String = s.chars().take(max.saturating_sub(1)).collect();
    let cut = match cut.rfind(' ') {
        Some(i) if i > cut.len() / 2 => &cut[..i],
        _ => cut.as_str(),
    };
    format!("{}…", cut.trim_end_matches([' ', ',', ';', ':', '.', '…']))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_and_entities_become_text() {
        assert_eq!(
            plain(r#"<span class="searchmatch">Rust</span> is &quot;fast&quot; &amp; safe&#33; &#x263A;"#, 100),
            "Rust is \"fast\" & safe! ☺"
        );
        assert_eq!(plain("a &unknown; b &amp c", 100), "a &unknown; b &amp c", "unknown entities stay");
        assert_eq!(plain("x &#0; y", 100), "x &#0; y", "control characters are not decoded");
        assert_eq!(plain("  line\none\t\ttwo  ", 100), "line one two");
        assert_eq!(plain("<b>", 100), "");
    }

    #[test]
    fn long_text_is_cut_on_a_word() {
        let s = plain(&"word ".repeat(100), 30);
        assert!(s.ends_with('…') && s.chars().count() <= 30, "{s}");
        assert!(!s.contains("wor…"), "{s}");
        let one = plain(&"x".repeat(50), 10);
        assert_eq!(one.chars().count(), 10, "{one}");
    }
}
