//! A server and its clients over real Iroh connections on this machine. Ported from
//! IrohLiveNetwork, IrohLivePeerMesh and IrohNodeAdapter.
#![cfg(feature = "iroh")]
use mdb_iroh::{secret_key, IrohEndpoint, Reach};
use mdb_server::direct;
use mindoodb_core::live::{Event, Listen};
use mindoodb_core::rpc::{self, Endpoint, Line, Scope};
use mindoodb_core::transfer::{Options, Peer};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "../../core/tests/common/mod.rs"]
mod common;
#[path = "../../core/tests/common/crew.rs"]
mod crew;
#[path = "common/net.rs"]
mod net;
#[path = "common/node.rs"]
mod node;
use common::*;
use net::*;

/// Nobody connects to itself, so there is an endpoint for whoever connects in these tests.
fn connect_from_here() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| rpc::use_endpoint(Some(Arc::new(endpoint(1)))));
}
fn endpoint(key: u8) -> IrohEndpoint {
    IrohEndpoint::bind([key; 32], Reach::Machine).unwrap()
}
/// With a key that no other test uses.
fn over_iroh(key: u8) -> Net {
    connect_from_here();
    let mut net = Net::new();
    let e = endpoint(key);
    net.url = format!("iroh:{}", e.ticket().unwrap());
    direct::start(&net.server, Arc::new(e), net.runtime()).unwrap();
    net
}
fn until(what: impl Fn() -> bool) {
    let start = Instant::now();
    while !what() {
        assert!(start.elapsed() < Duration::from_secs(20), "it does not happen");
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ts: IrohNodeAdapter › exports a Node Iroh factory
#[test]
fn the_key_stays_the_same() {
    let dir = Dir::new("iroh-key");
    let file = dir.0.join("sub/iroh-secret.key");
    let key = secret_key(&file).unwrap();
    assert_eq!(secret_key(&file).unwrap(), key);
    #[cfg(unix)]
    assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&file).unwrap().permissions()) & 0o777, 0o600);
    // TypeScript may have written it in either way.
    std::fs::write(&file, mindoodb_core::crypto::b64(&key)).unwrap();
    assert_eq!(secret_key(&file).unwrap(), key);
    std::fs::write(&file, "too short").unwrap();
    assert!(secret_key(&file).is_err());
    let id = |k| IrohEndpoint::bind(k, Reach::Machine).unwrap().id().to_string();
    assert_eq!(id(key), id(key));
}

// ts: IrohLiveNetwork › publishes a ticket and answers discovery plus authenticated store reads
// ts: IrohLiveNetwork › a second native client sees the same directory entries and can push over Iroh
// ts: IrohLiveNetwork › parallel transfer batches share one QUIC connection
#[test]
fn members_over_iroh() {
    let net = over_iroh(10);
    let ticket = net.url.strip_prefix("iroh:").unwrap();
    assert!(ticket.starts_with("endpoint") && ticket.len() > 40);
    let me = Arc::new(endpoint(12));
    let line = Line::new(me, ticket);
    let ask = |method: &str, args: Value| line.call(method, args, &Scope::default()).unwrap();
    assert_eq!(ask("getServerInfo", json!([]))["name"], json!(people().other.username));
    assert_eq!(ask("getTenantPublicInfosFingerprints", json!([T]))["tenantId"], json!(T));

    let (jane, bob) = (net.join("jane"), net.join("bob"));
    net.tell(&[&jane]);
    assert!(jane.at("directory").head().unwrap().max_receipt_order > 0);
    let ids: Vec<String> = (0..6).map(|i| jane.make("main", mail(&bob.name, &format!("Mail {i}")))).collect();
    jane.push_files("main");
    let options = Options { batch: 1, batch_bytes: 1, ..Default::default() };
    let out = jane.db("main").push_to(&jane.at("main"), &options).unwrap();
    assert!(out.rejected.is_empty() && out.transferred > 1);
    bob.pull_all("main");
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(bob.read("main", id)["subject"], json!(format!("Mail {i}")));
        let doc = bob.db("main").get(id).unwrap();
        let file = &doc.attachments().unwrap()[0];
        assert_eq!(bob.db("main").read_attachment(&doc, &file.attachment_id).unwrap(), b"PDF bytes");
    }
}

// ts: IrohLiveNetwork › A receives a change event when B pushes, without blocking RPC
// ts: IrohLiveNetwork › change feed survives QUIC idle and then delivers a later push
#[test]
fn changes_after_a_long_silence() {
    let net = over_iroh(20);
    let (jane, bob) = (net.join("jane"), net.join("bob"));
    net.tell(&[&jane]);
    let mut events = bob.at("main").listen(&Listen::default()).unwrap();
    assert_eq!(events.next(), Some(Event::Open));
    let mut hears_of = |subject: &str| {
        jane.make("main", mail(&bob.name, subject));
        jane.push("main");
        let news = events.by_ref().find(|e| !matches!(e, Event::Idle));
        assert!(matches!(news, Some(Event::Change(c)) if c.db_id == "main"), "{subject}");
        bob.pull("main").unwrap();
    };
    hears_of("Right away");
    // QUIC gives up a silent connection after 30 seconds.
    std::thread::sleep(Duration::from_secs(35));
    hears_of("Later");
    drop(events);
    until(|| net.server.listeners() == 0);
}

// ts: IrohLivePeerMesh › east mirrors west directory entries over Iroh
// ts: IrohLivePeerMesh › a later write on west reaches east via the Iroh event feed
#[test]
fn servers_over_iroh() {
    connect_from_here();
    let over = |name, key| node::Node::new(name, key).over(Arc::new(endpoint(30 + key as u8)));
    let (alpha, beta) = (over("alpha", 1), over("beta", 2));
    node::mesh(alpha, beta);
}
