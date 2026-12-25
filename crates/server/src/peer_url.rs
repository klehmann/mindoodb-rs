//! Addresses this server may be told to connect to. An administrator of one server
//! must not reach what is only meant for the machine or its network
//! (reference: `urlSafety.ts`).
use anyhow::{bail, ensure, Result};
use mindoodb_core::rpc::Locator;
use std::net::{IpAddr, Ipv4Addr};
use url::{Host, Url};

fn is_internal_v4(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    let shared = a == 100 && (64..128).contains(&b);
    a == 0 || ip.is_loopback() || ip.is_private() || ip.is_link_local() || shared || a >= 224
}
/// Whether a host name or address is clearly internal. Does not look names up.
pub fn is_internal(host: &str) -> bool {
    let host = host.trim().to_lowercase();
    let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(&host);
    let host = host.split('%').next().unwrap_or_default();
    match host.parse::<IpAddr>().map(|i| i.to_canonical()) {
        Ok(IpAddr::V4(ip)) => is_internal_v4(ip),
        Ok(IpAddr::V6(ip)) => ip.is_loopback() || ip.is_unspecified() || ip.is_unicast_link_local() || ip.is_unique_local(),
        Err(_) => {
            let names = ["localhost", "ip6-localhost", "ip6-loopback", "metadata", "metadata.google.internal"];
            // Something like 1.2.3.999 or a broken IPv6 address: better not.
            let odd = host.contains(':') || host.chars().all(|c| c.is_ascii_digit() || c == '.');
            odd || names.contains(&host) || host.ends_with(".localhost") || host.ends_with(".local")
        }
    }
}

/// `insecure` is for development: also without TLS and in the own network.
pub fn check(url: &str, insecure: bool) -> Result<Url> {
    let parsed = check_host(url, insecure)?;
    ensure!(insecure || parsed.scheme() == "https", "Sync URL must use https (got \"{}:\")", parsed.scheme());
    Ok(parsed)
}
/// The address of another server: like `check`, or the one of an endpoint.
pub fn check_peer(url: &str, insecure: bool) -> Result<()> {
    if Locator::is_one(url) {
        return Locator::parse(url).map(|_| ());
    }
    check(url, insecure).map(|_| ())
}
/// The same, but TLS does not matter.
pub fn check_host(url: &str, insecure: bool) -> Result<Url> {
    let Ok(parsed) = Url::parse(url) else { bail!("Invalid sync URL: {url}") };
    let scheme = parsed.scheme();
    ensure!(["http", "https"].contains(&scheme), "Unsupported URL scheme \"{scheme}:\" (only http/https allowed)");
    let host = parsed.host().map(|h| match h {
        Host::Domain(d) => d.trim_end_matches('.').to_string(),
        Host::Ipv4(ip) => ip.to_string(),
        Host::Ipv6(ip) => ip.to_string(),
    });
    let host = host.unwrap_or_default();
    ensure!(insecure || !is_internal(&host), "URL host \"{host}\" is a loopback/private/link-local address and is not allowed");
    Ok(parsed)
}

pub fn same_origin(a: &Url, b: &Url) -> bool {
    a.origin() == b.origin()
}
