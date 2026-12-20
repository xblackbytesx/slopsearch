//! Bangs (decision 10, M6 plan step 1): `!w rust` or `rust !w` sends the
//! browser straight to another site's search. The server redirects before
//! any provider is asked. Admin bangs (server) replace a built-in of the
//! same name.

use url::Url;

/// One bang: what people type after `!`, a name for lists, and the target
/// with `{q}` for the encoded words (and `{lang}` for the region's
/// Wikipedia language).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bang {
    pub trigger: String,
    pub name: String,
    pub url: String,
}

/// The built-in list (trigger, name, target).
pub const BUILT_IN: &[(&str, &str, &str)] = &[
    ("w", "Wikipedia (your region's language)", "https://{lang}.wikipedia.org/wiki/Special:Search?search={q}"),
    ("wen", "Wikipedia in English", "https://en.wikipedia.org/wiki/Special:Search?search={q}"),
    ("wnl", "Wikipedia in Dutch", "https://nl.wikipedia.org/wiki/Special:Search?search={q}"),
    ("wt", "Wiktionary", "https://en.wiktionary.org/wiki/Special:Search?search={q}"),
    ("wd", "Wikidata", "https://www.wikidata.org/w/index.php?search={q}"),
    ("osm", "OpenStreetMap", "https://www.openstreetmap.org/search?query={q}"),
    ("gm", "Google Maps", "https://www.google.com/maps/search/{q}"),
    ("g", "Google", "https://www.google.com/search?q={q}"),
    ("gi", "Google Images", "https://www.google.com/search?tbm=isch&q={q}"),
    ("ddg", "DuckDuckGo", "https://duckduckgo.com/?q={q}"),
    ("b", "Bing", "https://www.bing.com/search?q={q}"),
    ("sp", "Startpage", "https://www.startpage.com/do/search?q={q}"),
    ("brave", "Brave Search", "https://search.brave.com/search?q={q}"),
    ("mj", "Mojeek", "https://www.mojeek.com/search?q={q}"),
    ("yt", "YouTube", "https://www.youtube.com/results?search_query={q}"),
    ("r", "Reddit", "https://www.reddit.com/search/?q={q}"),
    ("hn", "Hacker News", "https://hn.algolia.com/?q={q}"),
    ("so", "Stack Overflow", "https://stackoverflow.com/search?q={q}"),
    ("gh", "GitHub", "https://github.com/search?q={q}"),
    ("gl", "GitLab", "https://gitlab.com/search?search={q}"),
    ("cb", "Codeberg", "https://codeberg.org/explore/repos?q={q}"),
    ("mdn", "MDN Web Docs", "https://developer.mozilla.org/search?q={q}"),
    ("caniuse", "Can I use", "https://caniuse.com/?search={q}"),
    ("crates", "crates.io", "https://crates.io/search?q={q}"),
    ("docs", "docs.rs", "https://docs.rs/releases/search?query={q}"),
    ("rs", "Rust standard library", "https://doc.rust-lang.org/std/?search={q}"),
    ("npm", "npm", "https://www.npmjs.com/search?q={q}"),
    ("pypi", "PyPI", "https://pypi.org/search/?q={q}"),
    ("go", "Go packages", "https://pkg.go.dev/search?q={q}"),
    ("dh", "Docker Hub", "https://hub.docker.com/search?q={q}"),
    ("arch", "ArchWiki", "https://wiki.archlinux.org/index.php?search={q}"),
    ("ap", "Arch packages", "https://archlinux.org/packages/?q={q}"),
    ("aur", "AUR", "https://aur.archlinux.org/packages?K={q}"),
    ("man", "Arch manual pages", "https://man.archlinux.org/search?q={q}"),
    ("deb", "Debian packages", "https://packages.debian.org/search?keywords={q}"),
    ("nix", "NixOS packages", "https://search.nixos.org/packages?query={q}"),
    ("flathub", "Flathub", "https://flathub.org/apps/search?q={q}"),
    ("fd", "F-Droid", "https://search.f-droid.org/?q={q}"),
    ("steam", "Steam", "https://store.steampowered.com/search/?term={q}"),
    ("pdb", "ProtonDB", "https://www.protondb.com/search?q={q}"),
    ("imdb", "IMDb", "https://www.imdb.com/find/?q={q}"),
    ("mb", "MusicBrainz", "https://musicbrainz.org/search?query={q}&type=artist"),
    ("arxiv", "arXiv", "https://arxiv.org/search/?query={q}&searchtype=all"),
    ("scholar", "Google Scholar", "https://scholar.google.com/scholar?q={q}"),
    ("wa", "Wolfram Alpha", "https://www.wolframalpha.com/input?i={q}"),
    ("ia", "Wayback Machine", "https://web.archive.org/web/*/{q}"),
    ("gt", "Google Translate", "https://translate.google.com/?sl=auto&tl=en&text={q}"),
    ("bol", "bol.com", "https://www.bol.com/nl/nl/s/?searchtext={q}"),
    ("mp", "Marktplaats", "https://www.marktplaats.nl/q/{q}/"),
];

pub fn built_in() -> Vec<Bang> {
    BUILT_IN.iter().map(|(t, n, u)| Bang { trigger: (*t).into(), name: (*n).into(), url: (*u).into() }).collect()
}

/// A bang in the query: its trigger (lowercase, without `!`) and the other
/// words. Only the first or the last word counts; a bare `!` is none.
pub fn parse(query: &str) -> Option<(String, String)> {
    let words: Vec<&str> = query.split_whitespace().collect();
    let pick = |i: usize| -> Option<(String, String)> {
        let t = words[i].strip_prefix('!')?;
        if !is_trigger(&t.to_ascii_lowercase()) {
            return None;
        }
        let rest: Vec<&str> = words.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, w)| *w).collect();
        Some((t.to_ascii_lowercase(), rest.join(" ")))
    };
    if words.is_empty() {
        return None;
    }
    pick(0).or_else(|| if words.len() > 1 { pick(words.len() - 1) } else { None })
}

/// 1 to 20 of `a-z 0-9 . _ -`.
pub fn is_trigger(t: &str) -> bool {
    (1..=20).contains(&t.len())
        && t.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-'))
}

/// Percent-encodes everything but the unreserved characters (spaces as
/// `%20`, which every target reads, in a path or a query).
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Where a bang sends the browser: the target with the words filled in, or
/// the target site's front page when there are no words.
pub fn target(bang: &Bang, words: &str, lang: &str) -> Option<String> {
    let lang = if lang.bytes().all(|b| b.is_ascii_lowercase()) && (2..=3).contains(&lang.len()) { lang } else { "en" };
    let template = bang.url.replace("{lang}", lang);
    let u = if words.trim().is_empty() {
        let t = Url::parse(&template.replace("{q}", "")).ok()?;
        format!("{}://{}/", t.scheme(), t.host_str()?)
    } else {
        template.replace("{q}", &encode(words.trim()))
    };
    let parsed = Url::parse(&u).ok()?;
    (parsed.scheme() == "https").then_some(u)
}

/// Checks an admin bang's target: https, a real domain, `{q}` in it.
pub fn check_url(template: &str) -> Result<(), &'static str> {
    if !template.contains("{q}") {
        return Err("The address needs {q} where the search words go.");
    }
    if template.len() > 500 {
        return Err("The address is too long.");
    }
    let u = Url::parse(&template.replace("{q}", "x").replace("{lang}", "en"))
        .map_err(|_| "That is not a valid address.")?;
    if u.scheme() != "https" {
        return Err("Bangs must go to an https:// address.");
    }
    if u.host_str().and_then(crate::net::domain).is_none() {
        return Err("The address needs a domain name, not an IP address.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(t: &str) -> Bang {
        built_in().into_iter().find(|b| b.trigger == t).unwrap()
    }

    #[test]
    fn bangs_are_the_first_or_last_word() {
        assert_eq!(parse("!w rust"), Some(("w".into(), "rust".into())));
        assert_eq!(parse("rust lang !GH"), Some(("gh".into(), "rust lang".into())));
        assert_eq!(parse("!w"), Some(("w".into(), String::new())));
        assert_eq!(parse("rust !w lang"), None);
        assert_eq!(parse("! rust"), None);
        assert_eq!(parse("rust!"), None);
        assert_eq!(parse("hello !$%"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn targets_encode_the_words_and_fill_the_language() {
        assert_eq!(
            target(&find("w"), "Gödel & Escher", "nl").as_deref(),
            Some("https://nl.wikipedia.org/wiki/Special:Search?search=G%C3%B6del%20%26%20Escher")
        );
        assert_eq!(
            target(&find("w"), "x", "../evil").as_deref(),
            Some("https://en.wikipedia.org/wiki/Special:Search?search=x")
        );
        assert_eq!(
            target(&find("mp"), "fiets bel", "nl").as_deref(),
            Some("https://www.marktplaats.nl/q/fiets%20bel/")
        );
        assert_eq!(target(&find("gh"), "", "en").as_deref(), Some("https://github.com/"));
        // A query can never smuggle in another host or a fragment.
        let t = target(&find("ddg"), "a#b?c=d/@evil.example", "en").unwrap();
        assert_eq!(Url::parse(&t).unwrap().host_str(), Some("duckduckgo.com"));
    }

    #[test]
    fn every_built_in_is_valid_and_unique() {
        let mut seen = std::collections::HashSet::new();
        for b in built_in() {
            assert!(is_trigger(&b.trigger), "{}", b.trigger);
            assert!(seen.insert(b.trigger.clone()), "duplicate {}", b.trigger);
            assert_eq!(check_url(&b.url), Ok(()), "{}", b.trigger);
        }
        assert!(seen.len() >= 45);
    }

    #[test]
    fn admin_targets_are_checked() {
        assert_eq!(check_url("https://example.org/search?q={q}"), Ok(()));
        assert!(check_url("https://example.org/").is_err());
        assert!(check_url("http://example.org/?q={q}").is_err());
        assert!(check_url("javascript:alert({q})").is_err());
        assert!(check_url("https://127.0.0.1/?q={q}").is_err());
    }
}
