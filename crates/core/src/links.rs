//! Result URLs: cleaned for showing, keyed for deduplication, and split
//! into the breadcrumb the results page shows (decision 5: no tracking
//! parameters ever reach a link we render).

use url::Url;

/// Query parameters that only track. Exact names; `utm_` is a prefix.
const TRACKING: &[&str] = &[
    "fbclid",
    "gclid",
    "gclsrc",
    "dclid",
    "gbraid",
    "wbraid",
    "msclkid",
    "yclid",
    "twclid",
    "igshid",
    "mc_cid",
    "mc_eid",
    "mkt_tok",
    "_hsenc",
    "_hsmi",
    "oly_anon_id",
    "oly_enc_id",
    "vero_id",
    "wickedid",
    "ref_src",
    "si",
    "spm",
    "s_cid",
    "_ga",
    "_gl",
];

fn is_tracking(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.starts_with("utm_") || TRACKING.contains(&n.as_str())
}

/// A provider's URL as we will show and link it: trimmed of stray quotes
/// and brackets (Mwmbl has sent `https://x.org/"`), http or https only, no
/// credentials, tracking parameters removed. None for anything else.
pub fn clean(raw: &str) -> Option<Url> {
    let t = raw.trim().trim_matches(|c: char| matches!(c, '"' | '\'' | '<' | '>' | '`') || c.is_whitespace());
    let mut u = Url::parse(t).ok()?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none_or(str::is_empty) {
        return None;
    }
    let _ = u.set_username("");
    let _ = u.set_password(None);
    if u.query().is_some() {
        let kept: Vec<(String, String)> =
            u.query_pairs().filter(|(k, _)| !is_tracking(k)).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        if kept.is_empty() {
            u.set_query(None);
        } else {
            u.query_pairs_mut().clear().extend_pairs(kept);
        }
    }
    Some(u)
}

/// Two URLs with the same key are the same result: scheme, `www.`, a
/// trailing slash, the fragment and the order of parameters do not count.
pub fn dedupe_key(u: &Url) -> String {
    let host = u.host_str().unwrap_or("").to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let port = u.port().map(|p| format!(":{p}")).unwrap_or_default();
    let path = u.path().trim_end_matches('/');
    let mut pairs: Vec<(String, String)> = u.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    pairs.sort();
    let query = pairs.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
    format!("{host}{port}{path}{}{query}", if query.is_empty() { "" } else { "?" })
}

/// What the results page shows above a title: the host without `www.` and
/// up to three readable path segments.
pub fn crumbs(u: &Url) -> (String, Vec<String>) {
    let host = u.host_str().unwrap_or("");
    let host = host.strip_prefix("www.").unwrap_or(host).to_string();
    let segs = u
        .path_segments()
        .map(|s| {
            s.filter(|p| !p.is_empty())
                .take(3)
                .map(|p| {
                    let d = percent_decode(p);
                    if d.chars().count() > 32 { format!("{}…", d.chars().take(31).collect::<String>()) } else { d }
                })
                .collect()
        })
        .unwrap_or_default();
    (host, segs)
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(b) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"), 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'_' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracking_is_removed_and_the_rest_kept() {
        let u = clean("https://ex.com/a?utm_source=x&id=7&UTM_Medium=y&fbclid=z&q=rust+lang").unwrap();
        assert_eq!(u.as_str(), "https://ex.com/a?id=7&q=rust+lang");
        let u = clean("https://ex.com/?utm_source=x&gclid=y").unwrap();
        assert_eq!(u.as_str(), "https://ex.com/", "no empty `?`");
        let u = clean("https://ex.com/p#section").unwrap();
        assert_eq!(u.as_str(), "https://ex.com/p#section", "fragments stay for links");
    }

    #[test]
    fn only_http_links_survive() {
        for bad in
            ["javascript:alert(1)", "data:text/html,x", "file:///etc/passwd", "ftp://x.org/", "not a url", "https://"]
        {
            assert!(clean(bad).is_none(), "{bad}");
        }
        assert_eq!(clean("  https://x.org/\" ").unwrap().as_str(), "https://x.org/", "stray quote from Mwmbl");
        assert_eq!(clean("https://user:pw@x.org/").unwrap().as_str(), "https://x.org/", "credentials dropped");
    }

    #[test]
    fn dedupe_ignores_cosmetics() {
        let k = |s| dedupe_key(&clean(s).unwrap());
        assert_eq!(k("http://www.Rust-Lang.org/"), k("https://rust-lang.org"));
        assert_eq!(k("https://x.org/a/?b=2&a=1#top"), k("https://x.org/a?a=1&b=2"));
        assert_ne!(k("https://x.org/a"), k("https://x.org/b"));
        assert_ne!(k("https://x.org:8443/a"), k("https://x.org/a"));
        assert_eq!(k("https://x.org/a?utm_source=feed"), k("https://x.org/a"));
    }

    #[test]
    fn crumbs_are_readable() {
        let (host, segs) = crumbs(&clean("https://www.en.wikipedia.org/wiki/Rust_(programming_language)").unwrap());
        assert_eq!(host, "en.wikipedia.org");
        assert_eq!(segs, vec!["wiki", "Rust (programming language)"]);
        let (_, segs) = crumbs(&clean("https://x.org/a/b/c/d/e").unwrap());
        assert_eq!(segs.len(), 3);
        let (_, segs) = crumbs(&clean(&format!("https://x.org/{}", "y".repeat(80))).unwrap());
        assert_eq!(segs[0].chars().count(), 32);
        let (_, segs) = crumbs(&clean("https://x.org/%E6%9D%B1%E4%BA%AC/%zz").unwrap());
        assert_eq!(segs, vec!["東京", "%zz"]);
    }
}
