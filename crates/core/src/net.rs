//! Address and host checks for fetches made on a visitor's behalf (site
//! icons, M3): only public addresses and plain domain names, so the server
//! cannot be pointed at itself, the LAN or cloud metadata.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Whether `ip` is a public unicast address on the internet.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => is_public_v6(v6),
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0                                  // "this" network
        || a == 10                            // private
        || a == 127                           // loopback
        || (a == 100 && (64..128).contains(&b)) // CGNAT
        || (a == 169 && b == 254)             // link-local, cloud metadata
        || (a == 172 && (16..32).contains(&b)) // private
        || (a == 192 && b == 0 && c == 0)     // IETF protocol assignments
        || (a == 192 && b == 0 && c == 2)     // documentation
        || (a == 192 && b == 88 && c == 99)   // 6to4 relay
        || (a == 192 && b == 168)             // private
        || (a == 198 && (18..20).contains(&b)) // benchmarking
        || (a == 198 && b == 51 && c == 100)  // documentation
        || (a == 203 && b == 0 && c == 113)   // documentation
        || a >= 224) // multicast, reserved, broadcast
}

fn is_public_v6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_v4(v4);
    }
    let s = ip.segments();
    // Global unicast is 2000::/3; everything else (loopback, unspecified,
    // ULA fc00::/7, link-local fe80::/10, multicast ff00::/8, the
    // deprecated v4-compatible range) is refused.
    if s[0] & 0xe000 != 0x2000 {
        return false;
    }
    !((s[0] == 0x2001 && s[1] == 0x0db8)      // documentation
        || (s[0] == 0x2001 && s[1] < 0x0200)  // IETF protocol assignments, Teredo
        || s[0] == 0x2002) // 6to4: carries an arbitrary v4 address
}

/// A plain public domain name as a fetch target: lowercase letters, digits,
/// hyphens and dots, at least one dot, no IP literal, at most 253 bytes.
/// Returns it lowercased.
pub fn domain(host: &str) -> Option<String> {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty() || h.len() > 253 || !h.contains('.') || h.parse::<IpAddr>().is_ok() {
        return None;
    }
    let labels_ok = h.split('.').all(|l| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    });
    // An all-numeric last label is no domain (`1.2.3.4` caught above, but
    // also `10.0.0` or `0x7f.1` style tricks).
    let tld_ok = h.rsplit('.').next().is_some_and(|t| t.bytes().any(|b| b.is_ascii_lowercase()));
    let local = h == "localhost" || h.ends_with(".localhost") || h.ends_with(".local") || h.ends_with(".internal");
    (labels_ok && tld_ok && !local).then_some(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn private_and_special_addresses_are_refused() {
        for s in [
            "0.0.0.0",
            "10.1.2.3",
            "127.0.0.1",
            "100.64.0.1",
            "169.254.169.254",
            "172.16.0.1",
            "172.31.255.255",
            "192.168.1.1",
            "192.0.2.10",
            "198.18.0.1",
            "198.51.100.7",
            "203.0.113.9",
            "224.0.0.1",
            "255.255.255.255",
            "::",
            "::1",
            "fc00::1",
            "fd12::1",
            "fe80::1",
            "ff02::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "2001:db8::1",
            "2002:7f00:1::1",
            "::127.0.0.1",
            "64:ff9b::7f00:1",
        ] {
            assert!(!is_public(ip(s)), "{s} must be refused");
        }
    }

    #[test]
    fn public_addresses_pass() {
        for s in [
            "1.1.1.1",
            "8.8.8.8",
            "172.32.0.1",
            "100.128.0.1",
            "93.184.216.34",
            "2606:4700::1111",
            "2a00:1450::1",
            "::ffff:8.8.8.8",
        ] {
            assert!(is_public(ip(s)), "{s}");
        }
    }

    #[test]
    fn only_plain_domains_are_fetch_targets() {
        assert_eq!(domain("Example.ORG.").as_deref(), Some("example.org"));
        assert_eq!(domain("en.wikipedia.org").as_deref(), Some("en.wikipedia.org"));
        assert_eq!(domain("xn--bcher-kva.example").as_deref(), Some("xn--bcher-kva.example"));
        for bad in [
            "",
            "localhost",
            "intranet",
            "127.0.0.1",
            "[::1]",
            "::1",
            "10.0.0",
            "0x7f.1",
            "a..b",
            "-a.com",
            "a-.com",
            "host.local",
            "x.localhost",
            "db.internal",
            "evil.com/path",
            "evil.com:8080",
            "user@evil.com",
            "a b.com",
        ] {
            assert_eq!(domain(bad), None, "{bad:?}");
        }
        assert_eq!(domain(&format!("{}.com", "a".repeat(64))), None);
    }
}
