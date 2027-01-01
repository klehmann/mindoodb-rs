//! Ported from ServerRateLimits and SystemIpAllowlist.
use mdb_server::limits::*;
use std::net::IpAddr;
use std::time::{Duration, Instant};

const SYNC: Limit = Limit { window_ms: 60_000, max: 3000 };
const AUTH: Limit = Limit { window_ms: 60_000, max: 120 };
fn max(max: u64) -> Option<Setting> {
    Some(Setting { max: Some(max), ..Default::default() })
}

// ts: ServerRateLimits › the default leaves room for the tiers to spend their budgets
// ts: ServerRateLimits › the default tracks a raised sync ceiling instead of capping it
// ts: ServerRateLimits › tier windows shorter than the global one are converted, not compared raw
// ts: ServerRateLimits › an explicit ceiling below the tiers is honoured but reported as shadowing
// ts: ServerRateLimits › an explicit ceiling above the tiers is not flagged
#[test]
fn global_limit() {
    assert_eq!(global(None, SYNC, AUTH), (Limit { window_ms: 60_000, max: 3620 }, false));
    assert!(global(None, Limit { max: 10_000, ..SYNC }, AUTH).0.max > 10_000);
    let short = Limit { window_ms: 10_000, max: 100 };
    assert_eq!(global(None, short, Limit { max: 0, ..AUTH }).0.max, 600 + 500);
    assert_eq!(global(max(500), SYNC, AUTH), (Limit { window_ms: 60_000, max: 500 }, true));
    assert_eq!((global(max(3619), SYNC, AUTH).1, global(max(3620), SYNC, AUTH).1), (true, false));
    assert_eq!(global(max(50_000), SYNC, AUTH), (Limit { window_ms: 60_000, max: 50_000 }, false));
}

/// Many people join in one Wi-Fi, and each of their devices asks again and again.
#[test]
fn devices_that_ask_for_their_tenants() {
    let allowed = |limits: serde_json::Value| {
        let config = serde_json::json!({ "capabilities": {}, "rateLimits": limits });
        let device = Limits::new(&mdb_server::config::Config::parse(&config, "config.json").unwrap().limits, 10, 5).device;
        (0..100).take_while(|_| !device.hit("198.51.100.7").exceeded).count()
    };
    assert_eq!(allowed(serde_json::json!({})), 10);
    assert_eq!(allowed(serde_json::json!({ "device": { "max": 40 } })), 40);
}

// ts: ServerRateLimits › two identities behind one address get separate budgets
// ts: ServerRateLimits › one identity keeps one budget across databases and store kinds
// ts: ServerRateLimits › tenants are separated even for the same address
// ts: ServerRateLimits › unauthenticated callers are still separated by address
#[test]
fn keys() {
    let ip = "203.0.113.7";
    let alice = sync_key("acme", Some("alice"), ip);
    assert_ne!(alice, sync_key("acme", Some("bob"), ip));
    assert_eq!(alice, sync_key("acme", Some("alice"), ip));
    assert_ne!(alice, sync_key("globex", Some("alice"), ip));
    assert_ne!(sync_key("acme", None, ip), sync_key("acme", None, "198.51.100.4"));
    // Challenges: by name however it is written, else by key.
    let c = |user, device| challenge_key("acme", ip, user, device);
    assert_eq!(c(Some(" CN=Alice "), Some("k")), c(Some("cn=alice"), None));
    assert_ne!(c(Some(""), Some("k")), c(None, Some("other")));
    assert_eq!(c(Some(" "), None), c(None, None));
}

#[test]
fn counting() {
    let l = Limiter::new(Limit { window_ms: 10_000, max: 2 });
    let start = Instant::now();
    let at = |key: &str, ms| l.hit_at(key, start + Duration::from_millis(ms));
    let state = |c: Count| (c.remaining, c.reset, c.exceeded);
    assert_eq!(state(at("a", 0)), (1, 10, false));
    assert_eq!(state(at("a", 1)), (0, 10, false));
    assert_eq!(state(at("a", 9_500)), (0, 1, true));
    assert_eq!(state(at("b", 9_500)), (1, 10, false));
    // The window of a starts again, the one of b goes on.
    assert_eq!(state(at("a", 10_000)), (1, 10, false));
    assert_eq!(state(at("b", 10_000)), (0, 10, false));
    // Many keys do not stay for good.
    for i in 0..5000 {
        at(&i.to_string(), 10_000 + i * 100);
    }
    assert!(l.len() < 1200, "{}", l.len());
}

fn ip(s: &str) -> Option<IpAddr> {
    Some(s.parse().unwrap())
}

// ts: SystemIpAllowlist › isSystemIpAllowListDisabled
// ts: SystemIpAllowlist › exact IPv4 match
// ts: SystemIpAllowlist › IPv4-mapped IPv6 normalized to IPv4
// ts: SystemIpAllowlist › IPv4 CIDR
// ts: SystemIpAllowlist › exact IPv6 match across equivalent forms
// ts: SystemIpAllowlist › IPv6 CIDR
// ts: SystemIpAllowlist › multiple entries
#[test]
fn allow_list() {
    let open = |l| AllowList::new(l).is_open();
    assert!(open(None) && open(Some("*")) && open(Some(" ")) && !open(Some("127.0.0.1")));
    let ok = |a: &str, list: &str| AllowList::new(Some(list)).allows(ip(a));
    assert!(ok("127.0.0.1", "127.0.0.1") && !ok("127.0.0.2", "127.0.0.1"));
    assert!(ok("::ffff:127.0.0.1", "127.0.0.1"));
    assert!(ok("10.5.3.2", "10.0.0.0/8") && !ok("172.16.0.1", "10.0.0.0/8") && ok("192.168.1.50", "192.168.1.0/24"));
    assert!(ok("1.2.3.4", "0.0.0.0/0") && !ok("::1", "0.0.0.0/0") && ok("::1", "::/0"));
    assert!(ok("2001:db8::1", "2001:0db8:0:0:0:0:0:1"));
    assert!(ok("2001:db8::1234", "2001:db8::/32") && !ok("2001:db9::1", "2001:db8::/32"));
    assert!(ok("fd12:3456:789a::42", "fd12:3456:789a::/48"));
    for a in ["127.0.0.1", "10.99.1.1", "::1", "2001:db8::99"] {
        assert!(ok(a, "127.0.0.1, 10.0.0.0/8, ::1, 2001:db8::/32"), "{a}");
    }
    // What cannot be read must not open the door, nor an unknown address.
    assert!(!ok("1.2.3.4", "nonsense") && !ok("1.2.3.4", "1.2.3.0/33") && !ok("1.2.3.4", "1.2.3.0/"));
    assert!(!AllowList::new(Some("0.0.0.0/0")).allows(None) && AllowList::new(None).allows(None));
}

#[test]
fn address_behind_proxies() {
    let of = |trust: &str, header: Option<&str>| TrustProxy::new(Some(trust)).unwrap().client(ip("10.0.0.1"), header);
    let header = Some("6.6.6.6, 1.2.3.4,10.0.0.2");
    for off in ["", "0", "false"] {
        assert_eq!(of(off, header), ip("10.0.0.1"));
    }
    assert_eq!((of("1", header), of("2", header), of("9", header)), (ip("10.0.0.2"), ip("1.2.3.4"), ip("6.6.6.6")));
    assert_eq!((of("10.0.0.0/8", header), of("uniquelocal", header)), (ip("1.2.3.4"), ip("1.2.3.4")));
    assert_eq!((of("loopback", header), of("true", header)), (ip("10.0.0.1"), ip("6.6.6.6")));
    assert_eq!((of("2", None), of("2", Some("x, y"))), (ip("10.0.0.1"), ip("10.0.0.1")));
    assert!(TrustProxy::new(Some("proxy.example.com")).is_err() && TrustProxy::new(Some(",")).is_err());
}
// ts: CloudflareDurableObjectSql › IPv6 clients share a /56 rate-limit bucket
#[test]
fn one_ipv6_network_is_one_client() {
    let ip = |a: &str| a.parse().ok();
    // One IPv6 network is one client.
    let key = |a| ip_key(ip(a));
    assert_eq!(key("2001:db8:1:2200::1"), key("2001:db8:1:22ff:9::9"));
    assert_ne!(key("2001:db8:1:2200::1"), key("2001:db8:1:2300::1"));
    assert_eq!((key("::ffff:1.2.3.4").as_str(), ip_key(None).as_str()), ("1.2.3.4", "unknown"));
}
