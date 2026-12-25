//! A server that others reach directly. Ported from
//! IrohServerRpc, IrohChangeFeed and IrohMultiStream.
use mdb_server::{direct, http::Server, hub::Hub};
use mindoodb_core::crypto::challenge_bytes;
use mindoodb_core::live::{Event, Listen};
use mindoodb_core::rpc::loopback::Loopback;
use mindoodb_core::rpc::{Call, Endpoint, Handler, Line, Refused, Reply, Scope, Stream};
use mindoodb_core::tenant::Kind;
use mindoodb_core::transfer::Peer;
use mindoodb_core::Identity;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "../../core/tests/common/mod.rs"]
mod common;
#[path = "../../core/tests/common/crew.rs"]
mod crew;
#[path = "common/net.rs"]
mod net;
use common::*;
use net::*;

/// The same as over HTTP, but with another address.
fn direct_net() -> Net {
    let mut net = Net::new();
    let e = Loopback::default();
    net.url = format!("iroh:{}", e.ticket().unwrap());
    direct::start(&net.server, Arc::new(e), net.runtime()).unwrap();
    net
}
struct Raw(Line, Arc<Loopback>);
impl Raw {
    fn to(net: &Net) -> Self {
        let e = Arc::new(Loopback::default());
        Self(Line::new(e.clone(), net.url.strip_prefix("iroh:").unwrap()), e)
    }
    fn ask(&self, method: &str, args: Value, scope: &Scope) -> Result<Value, Refused> {
        self.0.call(method, args, scope).map_err(|e| e.downcast().unwrap())
    }
}
fn scope(db: &str, kind: Kind) -> Scope {
    Scope { tenant_id: Some(T.into()), db_id: Some(db.into()), store_kind: Some(kind.name().into()) }
}
fn signature(who: &Identity, challenge: &str) -> Value {
    json!({ "$bytes": mindoodb_core::crypto::b64(&who.sign(&challenge_bytes(challenge).unwrap())) })
}
fn token(raw: &Raw, who: &Identity) -> Value {
    let s = scope("directory", Kind::Docs);
    let c = raw.ask("requestChallenge", json!([who.username, { "signingPublicKey": who.signing_public_pem }]), &s).unwrap();
    raw.ask("authenticate", json!([c, signature(who, c.as_str().unwrap())]), &s).unwrap()["token"].take()
}
fn until(what: impl Fn() -> bool) {
    let start = Instant::now();
    while !what() {
        assert!(start.elapsed() < Duration::from_secs(20), "it does not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn frame(s: &Arc<dyn Stream>) -> Value {
    serde_json::from_slice(&s.recv(Some(Duration::from_secs(20))).unwrap().unwrap()).unwrap()
}

// ts: IrohServerRpc › getServerInfo and challenge reach the host over loopback
#[test]
fn before_signing_in() {
    let net = direct_net();
    let raw = Raw::to(&net);
    let info = raw.ask("getServerInfo", json!([]), &Scope::default()).unwrap();
    let own = &people().other;
    assert_eq!((&info["name"], &info["signingPublicKey"]), (&json!(own.username), &json!(own.user_signing_key_pair.public_key)));
    assert_eq!((&info["clusterRole"], &info["supportsSystemAdmin"]), (&json!("peer"), &json!(true)));
    let no = raw.ask("notAStoreMethod", json!([]), &scope("main", Kind::Docs)).unwrap_err();
    assert_eq!(no.message, "Unknown Iroh RPC method notAStoreMethod");
    let c = raw.ask("requestChallenge", json!([people().me.username]), &scope("main", Kind::Docs)).unwrap();
    assert!(c.as_str().unwrap().starts_with("mindoodb-auth-challenge/v2:"));
    let f = raw.ask("getTenantPublicInfosFingerprints", json!([T]), &Scope::default()).unwrap();
    assert_eq!((&f["tenantId"], f["fingerprints"].as_array().unwrap().len()), (&json!(T), 1));
    let no = raw.ask("getTenantPublicInfosFingerprints", json!(["nobody"]), &Scope::default()).unwrap_err();
    assert_eq!(no.message, "Tenant not found on server");
    // Without a sign-in nobody gets any further.
    let no = raw.ask("getStoreHead", json!(["made up"]), &scope("main", Kind::Docs)).unwrap_err();
    assert_eq!((no.kind.as_deref(), no.status), (Some("INVALID_TOKEN"), Some(401)));
}

/// Everything clients do works as it does over HTTP.
#[test]
fn members_over_a_direct_connection() {
    let net = direct_net();
    let (jane, bob) = (net.join("jane"), net.join("bob"));
    net.tell(&[&jane]);
    let id = jane.make("main", mail(&bob.name, "Direct"));
    jane.send("main");
    bob.pull_all("main");
    assert_eq!(bob.read("main", &id)["subject"], "Direct");
    let doc = bob.db("main").get(&id).unwrap();
    let file = &doc.attachments().unwrap()[0];
    assert_eq!(bob.db("main").read_attachment(&doc, &file.attachment_id).unwrap(), b"PDF bytes");
    let at = bob.at("main");
    assert_eq!(at.head().unwrap().max_receipt_order, net.at(&jane.key, "main").head().unwrap().max_receipt_order);
    assert!(at.capabilities().unwrap().supports_change_events);
    // Pages of other databases go only over HTTP.
    assert!(!at.capabilities().unwrap().supports_live_channel);
    let odd = net.device_id(name("nobody")).unlock(PW).unwrap();
    assert!(mindoodb_core::HttpClient::login(&net.url, T, "main", &odd).is_err());
}

// ts: IrohChangeFeed › filters bus events by tenant and storeKind, then acks and streams frames
// ts: IrohChangeFeed › abort closes the stream while recv is blocked
// ts: IrohChangeFeed › keeps RPC session usable while the feed is open
// ts: IrohChangeFeed › getCapabilities advertises supportsChangeEvents
// ts: IrohMultiStream › change feed is a second stream on the shared connection
#[test]
fn changes() {
    let net = direct_net();
    let (jane, raw) = (net.join("jane"), Raw::to(&net));
    let (t, s) = (token(&raw, &jane.key), scope("directory", Kind::Docs));
    let can = raw.ask("getCapabilities", json!([t]), &s).unwrap();
    assert_eq!((&can["protocolVersion"], &can["supportsChangeEvents"]), (&json!("sync-v5"), &json!(true)));
    let before = raw.1.opened();
    let feed = raw.0.listen("subscribeToChanges", json!([t]), &s).unwrap();
    until(|| net.server.listeners() == 1);
    // Files are of no interest to it, other databases are.
    jane.make("notes", mail(&jane.name, "Hello"));
    jane.push_files("notes");
    jane.push("notes");
    let head = raw.ask("getStoreHead", json!([t]), &scope("notes", Kind::Docs)).unwrap();
    let first = frame(&feed);
    assert_eq!((&first["dbId"], &first["storeKind"], &first["epoch"]), (&json!("notes"), &json!("docs"), &head["epoch"]));
    assert!(first["maxReceiptOrder"].as_i64().unwrap() > 0);
    let after = raw.1.opened();
    assert_eq!((after.0, after.1), (before.0, before.1 + 2));
    // Somebody waits for the next one when it is closed.
    std::thread::scope(|s| {
        let waits = s.spawn(|| while let Ok(Some(_)) = feed.recv(None) {});
        std::thread::sleep(Duration::from_millis(20));
        feed.close();
        waits.join().unwrap();
    });
    until(|| net.server.listeners() == 0);
}
// ts: IrohChangeFeed › opens a dedicated connect() for subscribeToChanges
#[test]
fn changes_for_a_client() {
    let net = direct_net();
    let (jane, bob) = (net.join("jane"), net.join("bob"));
    net.tell(&[&jane]);
    let mut events = bob.at("main").listen(&Listen::default()).unwrap();
    assert_eq!(events.next(), Some(Event::Open));
    jane.make("main", mail(&bob.name, "Hello"));
    jane.push("main");
    // Other requests go on meanwhile.
    bob.pull("main").unwrap();
    assert!(matches!(events.next(), Some(Event::Change(c)) if c.db_id == "main"));
    drop(events);
    until(|| net.server.listeners() == 0);
}

/// Listens to a server with a heartbeat of its own.
fn quick(handler: Arc<Handler>, heartbeat: u64) -> Raw {
    let to = Arc::new(Loopback::default());
    let from = Arc::new(Loopback::default());
    let line = Line::new(from.clone(), &to.ticket().unwrap());
    let o = mindoodb_core::rpc::Listening { heartbeat: Duration::from_millis(heartbeat), ..Default::default() };
    std::thread::spawn(move || mindoodb_core::rpc::listen(&*to, handler, o));
    Raw(line, from)
}
// ts: IrohChangeFeed › heartbeat frames do not emit change events and timers stop on close
#[test]
fn signs_of_life() {
    let net = direct_net();
    let jane = net.join("jane");
    let raw = quick(direct::handler(&net.server, net.runtime()), 10);
    let t = token(&raw, &jane.key);
    let feed = raw.0.listen("subscribeToChanges", json!([t]), &scope("main", Kind::Docs)).unwrap();
    for _ in 0..3 {
        assert_eq!(frame(&feed), json!({ "type": "heartbeat" }));
    }
    feed.close();
    until(|| net.server.listeners() == 0);
}
// ts: IrohChangeFeed › without supportsChangeEvents the Iroh server path is the only one that advertises the feed
#[test]
fn a_server_without_changes() {
    let only = |c: &Call| match c.method {
        "getCapabilities" => Ok(Reply::Value(json!({ "protocolVersion": "sync-v5" }))),
        m => Err(anyhow::anyhow!("unexpected {m}")),
    };
    let raw = quick(Arc::new(only), 1000);
    assert_eq!(raw.ask("getCapabilities", json!(["t"]), &scope("main", Kind::Docs)).unwrap(), json!({ "protocolVersion": "sync-v5" }));
}

/// The limits hold for each endpoint by itself, and nobody gets around them with a new
/// connection.
#[test]
fn limits_by_endpoint() {
    let net = direct_net();
    let raw = Raw::to(&net);
    let ask = |r: &Raw| r.ask("requestChallenge", json!(["CN=x", { "signingPublicKey": "k" }]), &scope("main", Kind::Docs)).unwrap_err();
    let mut n = 0;
    while ask(&raw).status != Some(429) {
        n += 1;
        assert!(n < 1000);
    }
    let again = Raw(Line::new(raw.1.clone(), net.url.strip_prefix("iroh:").unwrap()), raw.1.clone());
    assert_eq!(ask(&again).kind.as_deref(), Some("RATE_LIMITED"));
    assert_ne!(ask(&Raw::to(&net)).status, Some(429));
}

#[test]
fn an_address_that_cannot_be_reached() {
    let _net = direct_net();
    let id = Loopback::default().id().to_string();
    let me = people().me.unlock(PW).unwrap();
    let login = |url: &str| format!("{:#}", mindoodb_core::HttpClient::login(url, T, "main", &me).err().unwrap());
    assert!(login(&format!("iroh:{id}")).contains("url is an endpoint id only; store a full ticket to dial"));
}

// ts: IrohServerRpc › config.json iroh defaults to disabled and rejects bad shapes
#[test]
fn off_unless_the_configuration_says_so() {
    let dir = Dir::new("iroh-config");
    std::fs::create_dir_all(&dir.0).unwrap();
    std::fs::write(dir.0.join("server.identity.json"), json!(people().other).to_string()).unwrap();
    let server = |config: Value| {
        std::fs::write(dir.0.join("config.json"), config.to_string()).unwrap();
        Server::new(Hub::open(&dir.0, PW).unwrap(), Default::default()).map(|s| s.iroh_key())
    };
    assert_eq!(server(json!({ "capabilities": {} })).unwrap(), None);
    assert_eq!(server(json!({ "capabilities": {}, "iroh": { "enabled": false } })).unwrap(), None);
    let on = |more: Value| json!({ "capabilities": {}, "iroh": more });
    assert_eq!(server(on(json!({ "enabled": true }))).unwrap(), Some(dir.0.join("iroh-secret.key")));
    assert_eq!(server(on(json!({ "enabled": true, "secretKeyPath": "other.key" }))).unwrap(), Some(dir.0.join("other.key")));
    for (bad, what) in
        [(json!({ "enabled": "yes" }), "iroh.enabled"), (json!({ "secretKeyPath": "" }), "iroh.secretKeyPath"), (json!(1), "iroh")]
    {
        let e = format!("{:#}", mdb_server::config::Config::parse(&on(bad), "config.json").err().unwrap());
        assert!(e.contains(what), "{e}");
    }
}
