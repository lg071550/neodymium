use std::collections::HashMap;
use std::hash::Hash;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

use axum::http::HeaderMap;

pub const ADMIN_FILE: &str = "admin-token";
pub const ADMIN_HEADER: &str = "x-nd-admin-token";

pub fn create_admin_token(data: &Path) -> std::io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(format!("os rng: {e}")))?;
    let token = hex::encode(bytes);
    let path = data.join(ADMIN_FILE);
    let _ = std::fs::remove_file(&path);
    crate::setup::write_private(&path, token.as_bytes())?;
    Ok(token)
}

pub fn read_admin_token(data: &Path) -> Option<String> {
    let t = std::fs::read_to_string(data.join(ADMIN_FILE)).ok()?;
    let t = t.trim();
    (t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())).then(|| t.to_string())
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

pub fn check_admin(expected: &str, peer: Option<SocketAddr>, headers: &HeaderMap) -> Result<(), &'static str> {
    if !peer.is_some_and(|p| p.ip().is_loopback()) {
        return Err("only accepted from localhost");
    }
    let given = headers.get(ADMIN_HEADER).map(|v| v.as_bytes()).unwrap_or_default();
    if !same(given, expected.as_bytes()) {
        return Err("missing or wrong x-nd-admin-token (the node writes it to <data>/admin-token at each start)");
    }
    Ok(())
}

const MAX_KEYS: usize = 65_536;

struct Bucket {
    tokens: f64,
    at: Instant,
}

pub struct RateLimit<K> {
    rate: f64,
    burst: f64,
    buckets: Mutex<HashMap<K, Bucket>>,
}

impl<K: Hash + Eq + Copy> RateLimit<K> {
    pub fn new(rate: f64, burst: f64) -> Self {
        Self {
            rate,
            burst: burst.max(1.0),
            buckets: Mutex::default(),
        }
    }

    pub fn allow(&self, key: K) -> bool {
        self.allow_at(key, Instant::now())
    }

    fn allow_at(&self, key: K, now: Instant) -> bool {
        if self.rate <= 0.0 {
            return true;
        }
        let Ok(mut b) = self.buckets.lock() else {
            return false;
        };
        if b.len() >= MAX_KEYS && !b.contains_key(&key) {
            let (rate, burst) = (self.rate, self.burst);
            b.retain(|_, x| x.tokens + now.duration_since(x.at).as_secs_f64() * rate < burst);
            if b.len() >= MAX_KEYS {
                return false;
            }
        }
        let e = b.entry(key).or_insert(Bucket {
            tokens: self.burst,
            at: now,
        });
        e.tokens = (e.tokens + now.duration_since(e.at).as_secs_f64() * self.rate).min(self.burst);
        e.at = now;
        if e.tokens < 1.0 {
            return false;
        }
        e.tokens -= 1.0;
        true
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TxLimits {
    pub per_account: f64,
    pub per_ip: f64,
}

impl Default for TxLimits {
    fn default() -> Self {
        Self {
            per_account: 100.0,
            per_ip: 1_000.0,
        }
    }
}

impl TxLimits {
    pub fn parse(s: &str) -> Result<Self, String> {
        let v: Vec<f64> = s
            .split(',')
            .map(|x| x.trim().parse::<f64>())
            .collect::<Result<_, _>>()
            .map_err(|e| format!("--tx-rate {s}: {e}"))?;
        match v.as_slice() {
            [a, i] if *a >= 0.0 && *i >= 0.0 => Ok(Self {
                per_account: *a,
                per_ip: *i,
            }),
            _ => Err(format!("--tx-rate {s}: expected ACCOUNT,IP per second")),
        }
    }
}

pub struct Admission {
    pub per_account: RateLimit<AccountKey>,
    pub per_ip: RateLimit<IpAddr>,

    pub verify: tokio::sync::Semaphore,

    pub disk: tokio::sync::Semaphore,
}

pub type AccountKey = (nd_types::AccountId, bool);

impl Admission {
    pub fn new(limits: TxLimits) -> Self {
        Self {
            per_account: RateLimit::new(limits.per_account, limits.per_account * 2.0),
            per_ip: RateLimit::new(limits.per_ip, limits.per_ip * 2.0),
            verify: tokio::sync::Semaphore::new(
                std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(2, 16),
            ),
            disk: tokio::sync::Semaphore::new(4),
        }
    }
}

impl Default for Admission {
    fn default() -> Self {
        Self::new(TxLimits::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use std::time::Duration;

    #[test]
    fn buckets_refill_at_the_rate_and_cap_at_the_burst() {
        let l = RateLimit::new(10.0, 3.0);
        let t0 = Instant::now();
        assert!((0..3).all(|_| l.allow_at(1u32, t0)));
        assert!(!l.allow_at(1, t0), "burst spent");
        assert!(l.allow_at(2, t0), "another key has its own bucket");
        assert!(!l.allow_at(1, t0 + Duration::from_millis(50)));
        assert!(l.allow_at(1, t0 + Duration::from_millis(110)));
        assert!((0..3).all(|_| l.allow_at(1, t0 + Duration::from_secs(60))));
        assert!(
            !l.allow_at(1, t0 + Duration::from_secs(60)),
            "never more than the burst"
        );
        let off = RateLimit::new(0.0, 0.0);
        assert!((0..1_000).all(|_| off.allow_at(1u32, t0)));
    }

    #[test]
    fn admin_requests_need_loopback_and_the_token() {
        let t = "ab".repeat(32);
        let mut h = HeaderMap::new();
        let local: SocketAddr = "127.0.0.1:5".parse().unwrap();
        assert!(check_admin(&t, Some(local), &h).is_err(), "no token");
        h.insert(ADMIN_HEADER, HeaderValue::from_str(&t).unwrap());
        assert_eq!(check_admin(&t, Some(local), &h), Ok(()));
        assert!(check_admin(&t, Some("10.0.0.1:5".parse().unwrap()), &h).is_err());
        assert!(check_admin(&t, None, &h).is_err());
        assert!(check_admin(&"cd".repeat(32), Some(local), &h).is_err());
        assert!(TxLimits::parse("5,50").is_ok() && TxLimits::parse("5").is_err());
    }
}
