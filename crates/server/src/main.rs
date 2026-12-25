//!   mdb-server <dataDir> <port> [bindAddress]
//!
//! `dataDir` is a data directory of the Node server, which must not run on it at
//! the same time. Same environment variables as there: MINDOODB_SERVER_PASSWORD or
//! MINDOODB_SERVER_PASSWORD_FILE, MINDOODB_JSON_BODY_LIMIT, MINDOODB_CORS_ORIGIN,
//! MINDOODB_TRUST_PROXY, MINDOODB_ADMIN_ALLOWED_IPS, MINDOODB_ALLOW_INSECURE_SYNC_URLS,
//! MINDOODB_ACCEPT_LEGACY_CHALLENGE_SIGNATURES.
//!
//! NOT for production yet, see README.
use anyhow::{bail, Context, Result};
use mdb_server::limits::{AllowList, TrustProxy};
use mdb_server::{http, hub::Hub};
use mindoodb_core::login::LegacySignatures;
use std::net::SocketAddr;
use std::sync::Arc;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn password() -> Result<String> {
    if let Some(file) = env("MINDOODB_SERVER_PASSWORD_FILE") {
        return Ok(std::fs::read_to_string(file.trim()).with_context(|| format!("cannot read {file}"))?.trim().to_string());
    }
    env("MINDOODB_SERVER_PASSWORD").context("MINDOODB_SERVER_PASSWORD is not set")
}

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if !(3..=4).contains(&a.len()) {
        bail!("usage: mdb-server <dataDir> <port> [bindAddress]");
    }
    let mut hub = Hub::open(&a[1], &password()?)?;
    hub.legacy = LegacySignatures::new(env("MINDOODB_ACCEPT_LEGACY_CHALLENGE_SIGNATURES").as_deref()).into();
    let options = http::Options {
        max_body: env("MINDOODB_JSON_BODY_LIMIT").unwrap_or_else(|| "5mb".into()),
        origins: http::origins(env("MINDOODB_CORS_ORIGIN").as_deref()),
        proxies: TrustProxy::new(env("MINDOODB_TRUST_PROXY").as_deref())?,
        admin_ips: AllowList::new(env("MINDOODB_ADMIN_ALLOWED_IPS").as_deref()),
        config_file: None,
        insecure_peers: env("MINDOODB_ALLOW_INSECURE_SYNC_URLS").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true")),
        ..Default::default()
    };
    let server = Arc::new(http::Server::new(hub, options)?);
    server.devices.index.start()?;
    if server.wants_auto_sync() {
        server.cluster.start();
    }
    let bind = format!("{}:{}", a.get(3).map_or("127.0.0.1", String::as_str), a[2]);
    // One thread for the network, few for the stores: memory stays predictable.
    tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(4).build()?.block_on(async {
        axum::serve(tokio::net::TcpListener::bind(&bind).await?, http::router(server).into_make_service_with_connect_info::<SocketAddr>())
            .await?;
        Ok(())
    })
}
