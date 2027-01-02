//!   mdb-server <dataDir> <port> [bindAddress]
//!
//! `dataDir` is a data directory of the Node server, which must not run on it at
//! the same time. Same environment variables as there: MINDOODB_SERVER_PASSWORD or
//! MINDOODB_SERVER_PASSWORD_FILE, MINDOODB_JSON_BODY_LIMIT, MINDOODB_CORS_ORIGIN,
//! MINDOODB_TRUST_PROXY, MINDOODB_ADMIN_ALLOWED_IPS, MINDOODB_ALLOW_INSECURE_SYNC_URLS,
//! MINDOODB_ACCEPT_LEGACY_CHALLENGE_SIGNATURES, MINDOODB_TSA_PROVIDERS,
//! MINDOODB_TENANT_IDLE_MINUTES, MINDOODB_DEFAULT_STORE_TYPE. MINDOODB_ENCRYPT_STORES=on is only for this server: it
//! encrypts the stores with SQLCipher. So are MINDOODB_TENANT_MAX_MB: how much each tenant may store, and
//! MINDOODB_TRANSFER_MEMORY: what large uploads and downloads use together.
//!
//! With `"iroh": { "enabled": true }` in config.json others can also connect directly,
//! with the ticket that is in the log. MINDOODB_IROH_RELAYS=off for a closed
//! network, =local for this machine alone, or the address of a relay of one's own.
//!
//! NOT for production yet, see README.
use anyhow::{bail, Context, Result};
use mdb_server::hub::{Hub, StoreType};
use mdb_server::limits::{AllowList, TrustProxy};
use mdb_server::{http, timestamps};
use mindoodb_core::log;
use mindoodb_core::login::LegacySignatures;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn password() -> Result<String> {
    if let Some(file) = env("MINDOODB_SERVER_PASSWORD_FILE") {
        return Ok(std::fs::read_to_string(file.trim()).with_context(|| format!("cannot read {file}"))?.trim().to_string());
    }
    env("MINDOODB_SERVER_PASSWORD").context("MINDOODB_SERVER_PASSWORD is not set")
}

/// After how long a tenant that nobody uses is unloaded. None: never.
fn idle_ms(minutes: Option<String>) -> Option<i64> {
    let given = minutes.map(|m| m.trim().parse::<f64>().ok().filter(|m| m.is_finite() && *m >= 0.0).ok_or(m));
    let minutes = match given {
        Some(Ok(m)) => m,
        Some(Err(m)) => {
            log!(Warn, "MINDOODB_TENANT_IDLE_MINUTES={m} is ignored");
            30.0
        }
        None => 30.0,
    };
    Some((minutes * 60_000.0) as i64).filter(|ms| *ms > 0)
}

/// From MINDOODB_TENANT_MAX_MB. None: no limit.
fn max_bytes(mb: Option<String>) -> Result<Option<u64>> {
    let Some(mb) = mb else { return Ok(None) };
    let bytes = mb.trim().parse::<u64>().ok().and_then(|n| n.checked_mul(1_000_000));
    let bytes = bytes.with_context(|| format!("MINDOODB_TENANT_MAX_MB must be a whole number of megabytes, got \"{mb}\""))?;
    Ok(Some(bytes).filter(|b| *b > 0))
}

#[cfg(feature = "iroh")]
fn connect_directly(server: &Arc<http::Server>, key: &std::path::Path, rt: tokio::runtime::Handle) -> Result<()> {
    use mdb_iroh::{IrohEndpoint, Reach};
    use mindoodb_core::rpc::Endpoint;
    let (key, relays) = (mdb_iroh::secret_key(key)?, env("MINDOODB_IROH_RELAYS"));
    let endpoint = match relays.as_deref().map(str::trim) {
        Some("off") => IrohEndpoint::bind(key, Reach::Network)?,
        Some("local") => IrohEndpoint::bind(key, Reach::Machine)?,
        Some(own) if own.starts_with("http") => IrohEndpoint::bind_at(key, own)?,
        _ => IrohEndpoint::bind(key, Reach::Everywhere)?,
    };
    log!(Info, "direct connections: endpoint {}, ticket {}", endpoint.id(), endpoint.ticket()?);
    mdb_server::direct::start(server, Arc::new(endpoint), rt)
}
#[cfg(not(feature = "iroh"))]
fn connect_directly(_: &Arc<http::Server>, _: &std::path::Path, _: tokio::runtime::Handle) -> Result<()> {
    bail!("this program was built without them")
}

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if !(3..=4).contains(&a.len()) {
        bail!("usage: mdb-server <dataDir> <port> [bindAddress]");
    }
    let mut hub = Hub::open(&a[1], &password()?)?;
    hub.legacy = LegacySignatures::new(env("MINDOODB_ACCEPT_LEGACY_CHALLENGE_SIGNATURES").as_deref()).into();
    hub.encrypt_stores = env("MINDOODB_ENCRYPT_STORES").is_some_and(|v| v == "on");
    hub.new_tenants = StoreType::from_env(env("MINDOODB_DEFAULT_STORE_TYPE").as_deref())?;
    hub.max_tenant_bytes = max_bytes(env("MINDOODB_TENANT_MAX_MB"))?;
    let insecure_peers = env("MINDOODB_ALLOW_INSECURE_SYNC_URLS").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let options = http::Options {
        max_body: env("MINDOODB_JSON_BODY_LIMIT").unwrap_or_else(|| "5mb".into()),
        transfer_memory: env("MINDOODB_TRANSFER_MEMORY").unwrap_or_else(|| "32mb".into()),
        origins: http::origins(env("MINDOODB_CORS_ORIGIN").as_deref()),
        proxies: TrustProxy::new(env("MINDOODB_TRUST_PROXY").as_deref())?,
        admin_ips: AllowList::new(env("MINDOODB_ADMIN_ALLOWED_IPS").as_deref()),
        config_file: None,
        insecure_peers,
        stamps: timestamps::providers(&env("MINDOODB_TSA_PROVIDERS").unwrap_or_default(), insecure_peers),
        ..Default::default()
    };
    let server = Arc::new(http::Server::new(hub, options)?);
    server.devices.index.start()?;
    if server.wants_auto_sync() {
        server.cluster.start();
    }
    if let Some(ms) = idle_ms(env("MINDOODB_TENANT_IDLE_MINUTES")) {
        let hub = server.hub.clone();
        std::thread::Builder::new().stack_size(128 * 1024).spawn(move || loop {
            std::thread::sleep(Duration::from_millis(ms.clamp(1000, 60_000) as u64));
            let closed = hub.unload_idle(ms);
            if !closed.is_empty() {
                log!(Info, "unloaded {} idle tenants: {}", closed.len(), closed.join(", "));
            }
            let dbs = hub.close_idle_dbs(ms);
            if dbs > 0 {
                log!(Info, "closed {dbs} idle databases of tenants that are in use");
            }
        })?;
    }
    let bind = format!("{}:{}", a.get(3).map_or("127.0.0.1", String::as_str), a[2]);
    // One thread for the network, few for the stores: memory stays predictable.
    tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(4).build()?.block_on(async {
        if let Some(file) = server.iroh_key() {
            // It takes a while until a relay is found.
            let (server, rt) = (server.clone(), tokio::runtime::Handle::current());
            std::thread::spawn(move || {
                if let Err(e) = connect_directly(&server, &file, rt) {
                    log!(Error, "no direct connections: {e:#}");
                }
            });
        }
        axum::serve(tokio::net::TcpListener::bind(&bind).await?, http::router(server).into_make_service_with_connect_info::<SocketAddr>())
            .await?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_for_tenants() {
        let max = |mb: &str| max_bytes(Some(mb.into()));
        assert_eq!((max_bytes(None).unwrap(), max("0").unwrap(), max(" 250 ").unwrap()), (None, None, Some(250_000_000)));
        for wrong in ["-1", "1.5", "2 GB", "99999999999999999999", "18446744073709551615"] {
            assert!(max(wrong).is_err(), "{wrong}");
        }
    }
}
