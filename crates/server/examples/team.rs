//! A server for trying out the native examples: it founds a tenant with a few
//! notes, prints an invitation link, and lets everyone in who uses it. Everything is in
//! DIR, with passwords that are written here. For nothing but trying.
//!
//!   cargo run --release -p mdb-server --example team -- DIR [http://ADDRESS:PORT] [direct]
//!
//! With `direct` there is no server: only Anna's device is there, for others in the same
//! network that were let in before.
use anyhow::{Context, Result};
use mdb_server::{http, hub::Hub};
use mindoodb_core::app::App;
use mindoodb_core::invitations::{LinkKind, NewInvitation};
use mindoodb_core::server_admin::ServerAdmin;
use mindoodb_core::user::PrivateUserId;
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const PW: &str = "only-for-trying";

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let dir = PathBuf::from(args.next().context("usage: team DIR [http://ADDRESS:PORT] [direct]")?);
    let url = args.next().unwrap_or_else(|| "http://127.0.0.1:1897".into());
    let address = url.strip_prefix("http://").context("the address must start with http://")?.to_string();
    let (srv, mine) = (dir.join("server"), dir.join("anna"));
    if args.next().as_deref() == Some("direct") {
        let anna = Arc::new(App::open(&mine, PW)?);
        mdb_iroh::start(&anna, mdb_iroh::Reach::Network, "Anna's Mac")?;
        loop {
            std::thread::sleep(Duration::from_secs(5));
            let near: Vec<String> = anna.devices()?.into_iter().filter(|d| d.is_nearby).map(|d| d.label).collect();
            let notes = anna.query("notes", r#"{ "fields": ["title", "author"] }"#)?;
            println!("near: {near:?}\n{notes}");
        }
    }
    std::fs::create_dir_all(&srv)?;
    let config = srv.join("config.json");
    if !config.exists() {
        let boss = PrivateUserId::create("cn=boss", PW)?;
        std::fs::write(srv.join("boss.json"), serde_json::to_vec(&boss)?)?;
        std::fs::write(srv.join("server.identity.json"), serde_json::to_vec(&PrivateUserId::create("cn=server", PW)?)?)?;
        let who = json!({ "username": boss.username, "publicsignkey": boss.user_signing_key_pair.public_key });
        std::fs::write(&config, json!({ "capabilities": { "ALL:/system/*": [who] } }).to_string())?;
    }
    let boss: PrivateUserId = serde_json::from_slice(&std::fs::read(srv.join("boss.json"))?)?;
    // Web pages for trying that have another address than the server.
    let origins = http::origins(std::env::var("MINDOODB_CORS_ORIGIN").ok().as_deref());
    let options = http::Options { config_file: Some(config), origins, ..Default::default() };
    let server = Arc::new(http::Server::new(Hub::open(&srv, PW)?, options)?);
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build()?;
    let listener = rt.block_on(tokio::net::TcpListener::bind(&address)).with_context(|| format!("cannot listen on {address}"))?;
    let routes = http::router(server);
    rt.spawn(async move { axum::serve(listener, routes).await });

    let anna = Arc::new(if App::is_in(&mine) { App::open(&mine, PW)? } else { App::create(&mine, "Our team", "cn=anna/o=team", PW)? });
    if anna.server().is_none() {
        anna.set_server(Some(&url))?;
        for title in ["Welcome to MindooDB", "Try it offline", "Everyone sees the same"] {
            anna.create_doc("notes", &json!({ "title": title, "done": false, "author": "Anna" }).to_string())?;
        }
        let admin = anna.admin_user().context("no administrator")?.to_public();
        anna.tenant().publish_to_server(&ServerAdmin::new(&url, &boss.unlock(PW)?), &admin, anna.admin().as_deref())?;
    }
    let invitation =
        anna.tenant().create_invitation(&*anna.admin().context("no administrator")?, &NewInvitation::new(LinkKind::Open, &url))?;
    // Others get to know her device from the server.
    match std::env::var("MINDOODB_RELAY") {
        Ok(public) if public == "public" => mdb_iroh::start(&anna, mdb_iroh::Reach::Everywhere, "Anna's Mac")?,
        Ok(relay) => mdb_iroh::start_at(&anna, &relay, "Anna's Mac")?,
        Err(_) => mdb_iroh::start(&anna, mdb_iroh::Reach::Network, "Anna's Mac")?,
    }
    anna.sync(&["notes"])?;
    println!("{}", invitation.link(anna.tenant().id(), None, Some("Team"))?.fragment());
    loop {
        match anna.admit_everyone() {
            Ok(names) => names.iter().for_each(|name| eprintln!("{name} is in")),
            Err(e) => eprintln!("{e:#}"),
        }
        // The others say there under which address they can be reached.
        if let Err(e) = anna.sync(&["notes"]) {
            eprintln!("{e:#}");
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}
