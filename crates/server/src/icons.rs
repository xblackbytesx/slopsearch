//! Site icons beside results (M3 plan step 4), off unless the admin turns
//! them on. The server fetches `https://<host>/favicon.ico` itself so the
//! browser never talks to result sites; the guards keep that fetcher from
//! becoming an open proxy or a way into the LAN:
//! - only hosts from a results page served in the last hour;
//! - plain domain names only, resolved to public addresses only, and
//!   redirects (at most 3) only to https on a domain name;
//! - 64 KB, raster formats by magic bytes (no SVG: it can carry script);
//! - anything else gets our own letter tile.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use slopsearch_core::net;

const MAX_BYTES: usize = 64 * 1024;
const CACHE_BYTES: u64 = 16 * 1024 * 1024;
pub const CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
/// How long a host from a results page may be asked for.
const SEEN_TTL: Duration = Duration::from_secs(3600);
const FETCH_TIMEOUT: Duration = Duration::from_secs(3);

pub struct Icon {
    pub content_type: &'static str,
    pub bytes: Vec<u8>,
}

pub struct Icons {
    enabled: AtomicBool,
    seen: moka::sync::Cache<String, ()>,
    cache: moka::future::Cache<String, Arc<Icon>>,
    http: reqwest::Client,
    /// Tests: fetch `<base>/<host>` instead, without the address guard.
    base: Option<String>,
}

/// Resolves names to public addresses only.
struct PublicOnly;

impl Resolve for PublicOnly {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> =
                tokio::net::lookup_host((host.as_str(), 0)).await?.filter(|a| net::is_public(a.ip())).collect();
            if addrs.is_empty() {
                return Err("no public address".into());
            }
            Ok(Box::new(addrs.into_iter()) as Addrs)
        })
    }
}

impl Icons {
    /// `base`: tests only (see the field).
    #[allow(deprecated)] // ring, as in `engine::client_builder`
    pub fn new(user_agent: &str, base: Option<String>) -> Self {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let redirects = reqwest::redirect::Policy::custom(|a| {
            let ok = a.previous().len() <= 3
                && a.url().scheme() == "https"
                && a.url().host_str().and_then(net::domain).is_some();
            if ok { a.follow() } else { a.stop() }
        });
        let http = reqwest::Client::builder()
            .dns_resolver(Arc::new(PublicOnly))
            .redirect(redirects)
            .timeout(FETCH_TIMEOUT)
            .connect_timeout(Duration::from_secs(2))
            .no_proxy()
            .user_agent(user_agent)
            .build()
            .expect("reqwest client");
        Icons {
            enabled: AtomicBool::new(false),
            seen: moka::sync::Cache::builder().max_capacity(50_000).time_to_live(SEEN_TTL).build(),
            cache: moka::future::Cache::builder()
                .max_capacity(CACHE_BYTES)
                .weigher(|k: &String, v: &Arc<Icon>| u32::try_from(k.len() + v.bytes.len() + 64).unwrap_or(u32::MAX))
                .time_to_live(CACHE_TTL)
                .build(),
            http,
            base,
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
        if !on {
            self.seen.invalidate_all();
        }
    }

    /// A results page names `host`: it may be asked for during the next
    /// hour. Returns the name to put in the icon URL, if it is a plain domain.
    pub fn allow(&self, host: &str) -> Option<String> {
        let d = net::domain(host)?;
        self.seen.insert(d.clone(), ());
        Some(d)
    }

    /// The icon for `host`, or None when the host may not be asked for.
    pub async fn get(&self, host: &str) -> Option<Arc<Icon>> {
        if !self.enabled() {
            return None;
        }
        let d = net::domain(host)?;
        if !self.seen.contains_key(&d) {
            return None;
        }
        let me_http = self.http.clone();
        let url = match &self.base {
            Some(b) => format!("{}/{d}", b.trim_end_matches('/')),
            None => format!("https://{d}/favicon.ico"),
        };
        let key = d.clone();
        Some(
            self.cache
                .get_with(key, async move {
                    let fetched = fetch(&me_http, &url).await;
                    Arc::new(fetched.unwrap_or_else(|| tile(&d)))
                })
                .await,
        )
    }
}

async fn fetch(http: &reqwest::Client, url: &str) -> Option<Icon> {
    let mut resp = http.get(url).send().await.ok()?;
    if !resp.status().is_success() || resp.content_length().is_some_and(|n| n > MAX_BYTES as u64) {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await.ok()? {
        if bytes.len() + chunk.len() > MAX_BYTES {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let content_type = sniff(&bytes)?;
    Some(Icon { content_type, bytes })
}

/// The image type by its first bytes; None for anything else (SVG, HTML).
pub fn sniff(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if b.starts_with(&[0, 0, 1, 0]) && b.len() > 6 {
        Some("image/x-icon")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if b.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if b.len() > 12 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// Our own stand-in: the site's first letter on a tint picked from its
/// name. Built only from `[A-Z0-9]` and numbers, so nothing from the site
/// reaches the SVG.
pub fn tile(host: &str) -> Icon {
    let name = host.strip_prefix("www.").unwrap_or(host);
    let letter = name.chars().next().filter(char::is_ascii_alphanumeric).map_or('?', |c| c.to_ascii_uppercase());
    let hue = name.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b))) % 360;
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect width="32" height="32" rx="7" fill="hsl({hue} 45% 52%)"/><text x="16" y="22" text-anchor="middle" font-family="system-ui,sans-serif" font-size="18" font-weight="700" fill="#fff">{letter}</text></svg>"##
    );
    Icon { content_type: "image/svg+xml", bytes: svg.into_bytes() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_raster_images_pass() {
        assert_eq!(sniff(b"\x89PNG\r\n\x1a\n...."), Some("image/png"));
        assert_eq!(sniff(&[0, 0, 1, 0, 1, 0, 16]), Some("image/x-icon"));
        assert_eq!(sniff(b"GIF89a..."), Some("image/gif"));
        assert_eq!(sniff(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
        for bad in [&b"<svg onload=alert(1)>"[..], b"<!doctype html>", b"", b"\x89PN"] {
            assert_eq!(sniff(bad), None);
        }
    }

    #[test]
    fn tiles_hold_only_a_letter() {
        let t = String::from_utf8(tile("www.example.org").bytes).unwrap();
        assert!(t.contains(">E</text>"));
        let t = String::from_utf8(tile("xn--bcher-kva.example").bytes).unwrap();
        assert!(t.contains(">X</text>"));
        let t = String::from_utf8(tile("-weird").bytes).unwrap();
        assert!(t.contains(">?</text>"));
    }

    #[tokio::test]
    async fn unseen_or_off_hosts_are_refused() {
        let i = Icons::new("t", Some("http://127.0.0.1:9".into()));
        i.allow("example.org");
        assert!(i.get("example.org").await.is_none(), "off");
        i.set_enabled(true);
        assert!(i.get("other.org").await.is_none(), "not in a results page");
        assert!(i.allow("127.0.0.1").is_none() && i.allow("localhost").is_none());
        i.allow("example.org");
        let icon = i.get("Example.org").await.expect("seen");
        assert_eq!(icon.content_type, "image/svg+xml", "unreachable: the tile");
    }
}
