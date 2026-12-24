//!   mdb-server <dataDir> <port> [bindAddress]
//!
//! `dataDir` is a data directory of the Node server, which must not run on it at
//! the same time. Same environment variables as there: MINDOODB_SERVER_PASSWORD or
//! MINDOODB_SERVER_PASSWORD_FILE, MINDOODB_JSON_BODY_LIMIT, MINDOODB_CORS_ORIGIN.
//!
//! NOT for production yet: no rate limits, no TLS, no admin API.
use anyhow::{bail, Context, Result};
use mdb_server::{http, hub::Hub};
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
    let limit = env("MINDOODB_JSON_BODY_LIMIT").unwrap_or_else(|| "5mb".into());
    let origins = http::origins(env("MINDOODB_CORS_ORIGIN").as_deref());
    let server = Arc::new(http::Server::new(Hub::open(&a[1], &password()?)?, &limit, origins)?);
    let bind = format!("{}:{}", a.get(3).map_or("127.0.0.1", String::as_str), a[2]);
    // One thread for the network, few for the stores: memory stays predictable.
    tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(4).build()?.block_on(async {
        axum::serve(tokio::net::TcpListener::bind(&bind).await?, http::router(server)).await?;
        Ok(())
    })
}
