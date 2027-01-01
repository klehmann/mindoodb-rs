//! Requests per time and client addresses (reference: `rateLimits.ts`,
//! `SystemIpAllowlist.ts` and the packages express-rate-limit and proxy-addr).
use anyhow::{bail, Context, Result};
use mindoodb_core::lock::Mutex;
use mindoodb_core::log;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::BuildHasher;
use std::net::{IpAddr, Ipv6Addr};
use std::time::{Duration, Instant};

/// Room in the global limit for requests that no other limit counts.
const HEADROOM: u64 = 500;
const MINUTE: u64 = 60_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Setting {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<u64>,
    /// Only for time stamps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub daily_max: Option<u64>,
}
/// `rateLimits` in config.json.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<Setting>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auth: Option<Setting>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync: Option<Setting>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timestamps: Option<Setting>,
    /// Devices that ask which tenants they are in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<Setting>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub global: Option<Setting>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limit {
    pub window_ms: u64,
    pub max: u64,
}
impl Limit {
    fn of(s: Option<Setting>, max: u64) -> Self {
        let s = s.unwrap_or_default();
        Self { window_ms: s.window_ms.unwrap_or(MINUTE), max: s.max.unwrap_or(max) }
    }
    fn per(&self, window_ms: u64) -> u64 {
        (self.max * window_ms).div_ceil(self.window_ms)
    }
}

/// The limit for all requests of an address. It is checked first, so it leaves room
/// for what the others allow, unless it is configured. Also returns whether a
/// configured one is so low that the others never come into play.
pub fn global(configured: Option<Setting>, sync: Limit, auth: Limit) -> (Limit, bool) {
    let c = configured.unwrap_or_default();
    let window_ms = c.window_ms.unwrap_or(MINUTE);
    let floor = sync.per(window_ms) + auth.per(window_ms) + HEADROOM;
    (Limit { window_ms, max: c.max.unwrap_or(floor) }, c.max.is_some_and(|m| m < floor))
}

/// How a request stands with a limit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Count {
    pub limit: Limit,
    pub remaining: u64,
    /// Seconds until counting starts again.
    pub reset: u64,
    pub exceeded: bool,
}

/// Counts requests per key. Keeps hashes, so that long keys do not cost memory.
pub struct Limiter {
    limit: Limit,
    hasher: RandomState,
    seen: Mutex<Seen>,
}
struct Seen {
    counts: HashMap<u64, (Instant, u64)>,
    /// Outdated counts are removed when there are that many.
    sweep_at: usize,
}
impl Limiter {
    pub fn new(limit: Limit) -> Self {
        Self { limit, hasher: RandomState::new(), seen: Mutex::new(Seen { counts: HashMap::new(), sweep_at: 1024 }) }
    }
    pub fn hit(&self, key: &str) -> Count {
        self.hit_at(key, Instant::now())
    }
    pub fn hit_at(&self, key: &str, now: Instant) -> Count {
        let mut s = self.seen.lock().unwrap();
        if s.counts.len() >= s.sweep_at {
            s.counts.retain(|_, (end, _)| *end > now);
            s.sweep_at = (s.counts.len() * 2).max(1024);
            s.counts.shrink_to(1024);
        }
        let end = now + Duration::from_millis(self.limit.window_ms);
        let c = s.counts.entry(self.hasher.hash_one(key)).or_insert((end, 0));
        if c.0 <= now {
            *c = (end, 0);
        }
        c.1 += 1;
        Count {
            limit: self.limit,
            remaining: self.limit.max.saturating_sub(c.1),
            reset: (c.0 - now).as_millis().div_ceil(1000) as u64,
            exceeded: c.1 > self.limit.max,
        }
    }
    pub fn len(&self) -> usize {
        self.seen.lock().unwrap().counts.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The limits of a server. Challenges and answers to them count separately.
pub struct Limits {
    pub global: Limiter,
    pub challenge: Limiter,
    pub authenticate: Limiter,
    pub sync: Limiter,
    pub system: Limiter,
    pub device: Limiter,
    pub join: Limiter,
    /// Other servers.
    pub peer: Limiter,
    /// Time stamps, within a short time and within a day.
    pub stamps: Limiter,
    pub stamps_of_day: Limiter,
}
impl Limits {
    /// `device`: device discovery within a minute, unless it is configured, `join`: requests to join within an hour.
    pub fn new(s: &Settings, device: u64, join: u64) -> Self {
        let (auth, sync) = (Limit::of(s.auth, 120), Limit::of(s.sync, 3000));
        let (global, shadows) = global(s.global, sync, auth);
        if shadows {
            log!(Warn, "rateLimits.global.max={} is less than the sync and auth limits allow, they have no effect", global.max);
        }
        Self {
            global: Limiter::new(global),
            challenge: Limiter::new(auth),
            authenticate: Limiter::new(auth),
            sync: Limiter::new(sync),
            system: Limiter::new(Limit::of(s.system, 30)),
            device: Limiter::new(Limit::of(s.device, device)),
            join: Limiter::new(Limit { window_ms: 60 * MINUTE, max: join }),
            peer: Limiter::new(Limit { window_ms: MINUTE, max: 600 }),
            stamps: Limiter::new(Limit::of(s.timestamps, 10)),
            stamps_of_day: Limiter::new(Limit { window_ms: 24 * 60 * MINUTE, max: s.timestamps.and_then(|t| t.daily_max).unwrap_or(500) }),
        }
    }
}

/// Who a sync request counts for: the device, whatever database it asks for. The
/// address alone would put everybody behind a router into one pot.
pub fn sync_key(tenant: &str, device: Option<&str>, ip: &str) -> String {
    format!("{tenant}:{}:{ip}", device.unwrap_or("anonymous"))
}
/// Who a challenge counts for: the user, or the key of a client that keeps the name to itself.
pub fn challenge_key(tenant: &str, ip: &str, user: Option<&str>, device: Option<&str>) -> String {
    let full = |s: &&str| !s.is_empty();
    let user = user.map(str::trim).filter(full).map(str::to_lowercase);
    let who = user.or_else(|| device.map(str::trim).filter(full).map(String::from));
    format!("{tenant}:{ip}:{}", who.as_deref().unwrap_or("-"))
}

/// The address a client counts under. Providers hand out whole IPv6 networks, so
/// only the first 56 bits matter there.
pub fn ip_key(ip: Option<IpAddr>) -> String {
    match ip.map(|i| i.to_canonical()) {
        None => "unknown".into(),
        Some(IpAddr::V4(v4)) => v4.to_string(),
        Some(IpAddr::V6(v6)) => Ipv6Addr::from(u128::from(v6) >> 72 << 72).to_string(),
    }
}

/// An address or a range such as `10.0.0.0/8`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Net(IpAddr, u8);
impl Net {
    pub fn parse(text: &str) -> Option<Self> {
        let (ip, bits) = match text.trim().split_once('/') {
            Some((ip, bits)) => (ip.parse::<IpAddr>().ok()?, Some(bits.parse::<u8>().ok()?)),
            None => (text.trim().parse::<IpAddr>().ok()?.to_canonical(), None),
        };
        let max = if ip.is_ipv4() { 32 } else { 128 };
        Some(Self(ip, bits.unwrap_or(max))).filter(|n| n.1 <= max)
    }
    pub fn has(&self, ip: IpAddr) -> bool {
        match (self.0, ip.to_canonical()) {
            (IpAddr::V4(net), IpAddr::V4(ip)) => (u32::from(net) ^ u32::from(ip)).checked_shr(32 - self.1 as u32).unwrap_or(0) == 0,
            (IpAddr::V6(net), IpAddr::V6(ip)) => (u128::from(net) ^ u128::from(ip)).checked_shr(128 - self.1 as u32).unwrap_or(0) == 0,
            _ => false,
        }
    }
}

/// Addresses that may use the admin API (`MINDOODB_ADMIN_ALLOWED_IPS`).
#[derive(Debug)]
pub struct AllowList(Option<Vec<Net>>);
impl AllowList {
    /// Not set or `*`: everybody. An entry that cannot be read allows nobody.
    pub fn new(configured: Option<&str>) -> Self {
        let list = configured.map(str::trim).filter(|l| !l.is_empty() && *l != "*");
        Self(list.map(|l| {
            let each = l.split(',').map(str::trim).filter(|e| !e.is_empty());
            each.filter_map(|e| Net::parse(e).or_else(|| (log!(Warn, "MINDOODB_ADMIN_ALLOWED_IPS: cannot read {e}"), None).1)).collect()
        }))
    }
    pub fn is_open(&self) -> bool {
        self.0.is_none()
    }
    pub fn allows(&self, ip: Option<IpAddr>) -> bool {
        self.0.as_ref().is_none_or(|l| ip.is_some_and(|ip| l.iter().any(|n| n.has(ip))))
    }
}

/// Which proxies may say whom they speak for (`MINDOODB_TRUST_PROXY`). A header
/// that nobody checks would let a client choose its address.
#[derive(Debug, Default)]
pub enum TrustProxy {
    #[default]
    None,
    /// That many before this server.
    Hops(usize),
    Nets(Vec<Net>),
    All,
}
impl TrustProxy {
    pub fn new(configured: Option<&str>) -> Result<Self> {
        let raw = configured.unwrap_or_default().trim();
        if raw.is_empty() || raw.eq_ignore_ascii_case("false") {
            return Ok(Self::None);
        }
        if let Ok(hops) = raw.parse() {
            return Ok(if hops == 0 { Self::None } else { Self::Hops(hops) });
        }
        if raw.eq_ignore_ascii_case("true") {
            log!(
                Warn,
                "MINDOODB_TRUST_PROXY=true: clients can choose their address and get around the limits, better give a number of hops"
            );
            return Ok(Self::All);
        }
        let mut nets = vec![];
        for e in raw.split(',').map(str::trim).filter(|e| !e.is_empty()) {
            let list: &[&str] = match e {
                "loopback" => &["127.0.0.1/8", "::1/128"],
                "linklocal" => &["169.254.0.0/16", "fe80::/10"],
                "uniquelocal" => &["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "fc00::/7"],
                _ => &[e],
            };
            for n in list {
                nets.push(Net::parse(n).with_context(|| format!("MINDOODB_TRUST_PROXY: {n} is no address"))?);
            }
        }
        if nets.is_empty() {
            bail!("MINDOODB_TRUST_PROXY: {raw} names no address");
        }
        Ok(Self::Nets(nets))
    }
    /// The first address, seen from here, that is not a trusted proxy.
    pub fn client(&self, peer: Option<IpAddr>, forwarded: Option<&str>) -> Option<IpAddr> {
        let mut at = peer?;
        for (hop, next) in forwarded.unwrap_or_default().rsplit(',').enumerate() {
            let trusted = match self {
                Self::None => false,
                Self::Hops(n) => hop < *n,
                Self::Nets(nets) => nets.iter().any(|n| n.has(at)),
                Self::All => true,
            };
            // Nonsense in the header ends the chain at the last known address.
            match next.trim().parse() {
                Ok(ip) if trusted => at = ip,
                _ => break,
            }
        }
        Some(at)
    }
}
