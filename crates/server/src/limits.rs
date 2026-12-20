//! Login throttling, in memory (one instance, AGENTS.md decision 8).
//!
//! Only failures count. More than `PER_ADDR` failures from one address, or
//! `PER_ACCOUNT` for one email, within `WINDOW` blocks that address or email
//! for `BLOCK`. Accounts are never locked for good: the cost of guessing goes
//! up, and the owner can always get in again after five minutes.
//!
//! [`SearchLimiter`]: anonymous fresh searches per client address on an
//! open instance (decision 11, M2 plan step 7). The AI answer limits come
//! in M4.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const WINDOW: Duration = Duration::from_secs(60);
pub const BLOCK: Duration = Duration::from_secs(300);
pub const PER_ADDR: u32 = 10;
pub const PER_ACCOUNT: u32 = 5;
/// Past this many tracked keys, expired entries are swept on the next write.
const SWEEP_AT: usize = 10_000;

#[derive(Clone, Copy)]
struct Entry {
    window_start: Instant,
    failures: u32,
    blocked_until: Option<Instant>,
}

#[derive(Default)]
pub struct LoginLimiter {
    entries: Mutex<HashMap<String, Entry>>,
}

fn addr_key(addr: Option<IpAddr>) -> Option<String> {
    addr.map(|a| format!("ip:{a}"))
}

fn account_key(email: &str) -> String {
    format!("email:{}", email.trim().to_lowercase())
}

impl LoginLimiter {
    /// Whether a login attempt may go ahead at all.
    pub fn allowed(&self, addr: Option<IpAddr>, email: &str, now: Instant) -> bool {
        let map = self.entries.lock().expect("limiter lock");
        let blocked = |k: &str| map.get(k).and_then(|e| e.blocked_until).is_some_and(|t| now < t);
        !(addr_key(addr).is_some_and(|k| blocked(&k)) || blocked(&account_key(email)))
    }

    pub fn failed(&self, addr: Option<IpAddr>, email: &str, now: Instant) {
        let mut map = self.entries.lock().expect("limiter lock");
        if map.len() > SWEEP_AT {
            map.retain(|_, e| now.duration_since(e.window_start) < WINDOW || e.blocked_until.is_some_and(|t| now < t));
        }
        let mut bump = |key: String, limit: u32| {
            let e = map.entry(key).or_insert(Entry { window_start: now, failures: 0, blocked_until: None });
            if now.duration_since(e.window_start) >= WINDOW {
                *e = Entry { window_start: now, failures: 0, blocked_until: e.blocked_until };
            }
            e.failures += 1;
            if e.failures > limit {
                e.blocked_until = Some(now + BLOCK);
            }
        };
        if let Some(k) = addr_key(addr) {
            bump(k, PER_ADDR);
        }
        bump(account_key(email), PER_ACCOUNT);
    }

    /// A successful login clears the account's failures (not the address's:
    /// one right password must not reset a spray across many accounts).
    pub fn succeeded(&self, email: &str) {
        self.entries.lock().expect("limiter lock").remove(&account_key(email));
    }
}

/// Fresh (uncached) searches per minute for one anonymous address.
pub const SEARCHES_PER_MINUTE: f64 = 30.0;

/// A token bucket per address: up to `SEARCHES_PER_MINUTE` at once, refilled
/// at the same rate. Addresses live in memory only, for the refill window.
#[derive(Default)]
pub struct SearchLimiter {
    buckets: Mutex<HashMap<Option<IpAddr>, (f64, Instant)>>,
}

impl SearchLimiter {
    /// Takes one token for `addr`; false when its bucket is empty.
    pub fn allow(&self, addr: Option<IpAddr>, now: Instant) -> bool {
        let rate = SEARCHES_PER_MINUTE / 60.0;
        let mut map = self.buckets.lock().expect("limiter lock");
        if map.len() > SWEEP_AT {
            // A full bucket carries no state worth keeping.
            map.retain(|_, (tokens, at)| *tokens + now.duration_since(*at).as_secs_f64() * rate < SEARCHES_PER_MINUTE);
        }
        let (tokens, at) = map.entry(addr).or_insert((SEARCHES_PER_MINUTE, now));
        *tokens = (*tokens + now.duration_since(*at).as_secs_f64() * rate).min(SEARCHES_PER_MINUTE);
        *at = now;
        if *tokens >= 1.0 {
            *tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_bucket_refills() {
        let l = SearchLimiter::default();
        let t0 = Instant::now();
        let a: Option<IpAddr> = "192.0.2.5".parse().ok();
        for _ in 0..SEARCHES_PER_MINUTE as u32 {
            assert!(l.allow(a, t0));
        }
        assert!(!l.allow(a, t0), "empty");
        assert!(l.allow("192.0.2.6".parse().ok(), t0), "per address");
        assert!(l.allow(a, t0 + Duration::from_secs(2)), "one token per two seconds");
        assert!(!l.allow(a, t0 + Duration::from_secs(2)));
    }

    #[test]
    fn account_blocks_after_limit_and_recovers() {
        let l = LoginLimiter::default();
        let t0 = Instant::now();
        let ip: Option<IpAddr> = "192.0.2.1".parse().ok();
        for _ in 0..=PER_ACCOUNT {
            assert!(l.allowed(ip, "a@example.com", t0));
            l.failed(ip, "a@example.com", t0);
        }
        assert!(!l.allowed(ip, "A@example.com ", t0), "same account, any spelling");
        assert!(l.allowed(None, "b@example.com", t0), "other accounts unaffected");
        assert!(l.allowed(ip, "a@example.com", t0 + BLOCK + Duration::from_secs(1)), "never locked for good");
    }

    #[test]
    fn address_blocks_a_spray() {
        let l = LoginLimiter::default();
        let t0 = Instant::now();
        let ip: Option<IpAddr> = "192.0.2.9".parse().ok();
        for i in 0..=PER_ADDR {
            l.failed(ip, &format!("u{i}@example.com"), t0);
        }
        assert!(!l.allowed(ip, "fresh@example.com", t0));
        l.succeeded("fresh@example.com");
        assert!(!l.allowed(ip, "fresh@example.com", t0), "a success does not clear the address");
    }
}
