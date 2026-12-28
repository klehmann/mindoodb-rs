//! A relay for trying, without encryption of its own, until the program is ended:
//!
//!   cargo run -p mdb-iroh --example relay [ADDRESS:PORT]
use iroh_relay::server::{RelayConfig, Server, ServerConfig};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let at: std::net::SocketAddr = std::env::args().nth(1).unwrap_or_else(|| "127.0.0.1:0".into()).parse()?;
    let mut config = ServerConfig::default();
    config.relay = Some(RelayConfig::new(at));
    let server = Server::spawn(config).await?;
    println!("http://{}", server.http_addr().ok_or("no address")?);
    std::future::pending().await
}
