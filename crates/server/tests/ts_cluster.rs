//! Servers that keep each other's tenants, and their administration from afar. Ported from
//! ServerPeerSync, ClusterCapabilities, ExampleServer and SystemAdmin.
use mdb_server::cluster::Cluster;
use mdb_server::hub::TrustedServer;
use mdb_server::peers::{in_order, redact, Direction, Role, Settings};
use mdb_server::replicator::{Replicator, Scope};
use mdb_server::{http, hub::Hub};
use mindoodb_core::bloom::Bloom;
use mindoodb_core::crypto::{b64, challenge_bytes};
use mindoodb_core::db::NewDoc;
use mindoodb_core::keys::{KeyBag, DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::purge::PurgeRequest;
use mindoodb_core::server_admin::{AdminRefused, Principal, Scope as On, ServerAdmin};
use mindoodb_core::tenant::Kind;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{HttpClient, Tenant};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "../../core/tests/common/mod.rs"]
mod common;
use common::*;
#[path = "../../core/tests/common/crew.rs"]
mod crew;

/// Administers the servers. Tenants belong to `people().admin`.
fn boss() -> PrivateUserId {
    PrivateUserId { username: "cn=sysadmin/o=test".into(), ..crew::identity(0) }
}
fn principal(p: &PrivateUserId) -> Principal<'_> {
    Principal { username: &p.username, key: &p.user_signing_key_pair.public_key }
}
fn admin_at(url: &str, who: &PrivateUserId) -> ServerAdmin {
    ServerAdmin::new(url, &who.unlock(PW).unwrap())
}
fn status_of<T: std::fmt::Debug>(r: anyhow::Result<T>) -> u16 {
    r.unwrap_err().downcast_ref::<AdminRefused>().expect("an answer of the server").status
}
fn call(method: &str, url: &str, token: &str, body: Option<Value>) -> (u16, Value) {
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let r = ureq::http::Request::builder().method(method).uri(url).header("content-type", "application/json");
    let r = if token.is_empty() { r } else { r.header("authorization", format!("Bearer {token}")) };
    let mut a = agent.run(r.body(body.map(|b| b.to_string()).unwrap_or_default()).unwrap()).unwrap();
    let text = a.body_mut().read_to_string().unwrap();
    (a.status().as_u16(), serde_json::from_str(&text).unwrap_or(Value::Null))
}
fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ok() {
        assert!(start.elapsed() < Duration::from_secs(15), "waited too long: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Node {
    dir: Dir,
    name: String,
    id: PrivateUserId,
    url: String,
    server: Arc<http::Server>,
    rt: Option<tokio::runtime::Runtime>,
}
impl Drop for Node {
    fn drop(&mut self) {
        self.server.cluster.stop();
        // Streams of news may still be open.
        self.rt.take().unwrap().shutdown_background();
    }
}
impl Node {
    fn new(name: &str, key: usize) -> Self {
        Self::with(name, key, json!({}))
    }
    /// `more`: for the configuration.
    fn with(name: &str, key: usize, more: Value) -> Self {
        let dir = Dir::new(name);
        std::fs::create_dir_all(&dir.0).unwrap();
        let name = format!("CN={name}");
        let id = PrivateUserId { username: name.clone(), ..crew::identity(key) };
        std::fs::write(dir.0.join("server.identity.json"), json!(id).to_string()).unwrap();
        let boss = boss();
        let mut config = json!({
            "capabilities": { "ALL:/system/*": [{ "username": boss.username, "publicsignkey": boss.user_signing_key_pair.public_key }] },
            "rateLimits": { "system": { "windowMs": 60_000, "max": 10_000 } },
        });
        config.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        std::fs::write(dir.0.join("config.json"), config.to_string()).unwrap();
        let options = http::Options { insecure_peers: true, ..Default::default() };
        let server = Arc::new(http::Server::new(Hub::open(&dir.0, PW).unwrap(), options).unwrap());
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = http::router(server.clone());
        rt.spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { dir, name, id, url, server, rt: Some(rt) }
    }
    fn cluster(&self) -> &Arc<Cluster> {
        &self.server.cluster
    }
    fn admin(&self) -> ServerAdmin {
        admin_at(&self.url, &boss())
    }
    fn trust(&self, other: &Node, settings: Value) {
        let mut settings = settings.as_object().unwrap().clone();
        settings.insert("url".into(), json!(other.url));
        let server = TrustedServer { info: other.server.hub.info(), settings };
        let is_new = !self.server.hub.trusted_servers().iter().any(|s| s.info.name == other.name);
        assert!(self.server.hub.save_trusted(server, is_new).unwrap());
        self.cluster().reload();
    }
    fn to(&self, other: &Node) -> Arc<Replicator> {
        self.cluster().replicator(&other.name).unwrap()
    }
    fn ids(&self, tenant: &str, db: &str) -> Vec<String> {
        let store = self.server.hub.host(tenant).unwrap().store(db, Kind::Docs).unwrap();
        let mut ids = store.lock().unwrap().all_ids().unwrap();
        ids.sort();
        ids
    }
    fn entries(&self, tenant: &str, db: &str, doc: &str) -> usize {
        let store = self.server.hub.host(tenant).unwrap().store(db, Kind::Docs).unwrap();
        let n = store.lock().unwrap().doc_metas(doc).unwrap().len();
        n
    }
}
fn only(tenant: &str) -> Scope {
    Scope { tenant: Some(tenant.into()), ..Default::default() }
}

/// Made once and then published to each server that should have it.
fn seed(nodes: &[&Node], id: &str) -> Tenant {
    let mut keys = KeyBag::new(people().wrapping.clone());
    keys.set(id, DEFAULT_KEY, vec![1; 32], None).unwrap();
    keys.set(id, PUBLIC_INFOS_KEY, vec![2; 32], None).unwrap();
    let t = Tenant::open(id, admin_pem(), &people().me, PW, keys, None).unwrap();
    t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
    for n in nodes {
        t.publish_to_server(&n.admin(), &people().admin.to_public(), None).unwrap();
    }
    t
}
fn push(t: &Tenant, node: &Node, db: &str) {
    let to = HttpClient::login(&node.url, t.id(), db, &people().admin_key).unwrap();
    let out = t.open_db(db).unwrap().push_to(&to, &Default::default()).unwrap();
    assert_eq!(out.rejected, []);
}
fn note(t: &Tenant, title: &str) -> String {
    let values = json!({ "title": title }).as_object().unwrap().clone();
    t.open_db("notes").unwrap().create_doc(NewDoc { values, ..Default::default() }).unwrap().id
}
/// Two servers that trust each other, and a tenant on both with something new on either.
fn pair(tenant: &str) -> (Node, Node, Tenant) {
    let (alpha, beta) = (Node::new("alpha", 1), Node::new("beta", 2));
    let t = seed(&[&alpha, &beta], tenant);
    push(&t, &alpha, "directory");
    // Signed by the administrator, whom every server of the tenant knows.
    let values = json!({ "title": "hello" }).as_object().unwrap().clone();
    let first = NewDoc { values, signer: Some(&people().admin_key), ..Default::default() };
    t.open_db("first").unwrap().create_doc(first).unwrap();
    push(&t, &beta, "first");
    alpha.trust(&beta, json!({}));
    beta.trust(&alpha, json!({}));
    (alpha, beta, t)
}

// ts: ServerPeerSync › directory and userdirectory come before application databases
// ts: ServerPeerSync › the order holds when only one of the two system databases is present
// ts: ServerPeerSync › application databases are ordered deterministically
#[test]
fn directories_come_first() {
    let order = |l: &[&str]| in_order(l.iter().map(|s| s.to_string()));
    assert_eq!(order(&["zebra", "main", "userdirectory", "alpha", "directory"]), ["directory", "userdirectory", "alpha", "main", "zebra"]);
    assert_eq!(order(&["main", "userdirectory"]), ["userdirectory", "main"]);
    assert_eq!(order(&["main", "directory"]), ["directory", "main"]);
    assert_eq!(order(&["b", "a", "c", "a"]), order(&["c", "b", "a"]));
}

// ts: ServerPeerSync › direction gates each leg independently
// ts: ServerPeerSync › only spoke-to-spoke suppresses the session
#[test]
fn settings_of_a_link() {
    use Direction::*;
    for (d, pushes, pulls) in [(Bidirectional, true, true), (Push, true, false), (Pull, false, true), (Disabled, false, false)] {
        assert_eq!((d.pushes(), d.pulls()), (pushes, pulls), "{d:?}");
    }
    assert!(!Role::Spoke.talks_to(Role::Spoke));
    assert!(Role::Spoke.talks_to(Role::Hub) && Role::Hub.talks_to(Role::Spoke) && Role::Peer.talks_to(Role::Peer));

    let read = |v: Value| Settings::of(v.as_object().unwrap());
    assert_eq!(read(json!({ "direction": "sideways", "role": 7 })), Settings::default());
    assert_eq!(json!(read(json!({ "role": "hub" }))), json!({ "direction": "bidirectional", "role": "hub", "attachments": "eager" }));
    assert_eq!(redact("entry 0123456789abcdefFF_x of cafe"), "entry <redacted>_x of cafe");
}

// ts: ServerPeerSync › a definite negative is never a candidate
#[test]
fn a_bloom_filter_rejects_most_strangers() {
    let mut b = Bloom::new(2);
    ["acme", "globex"].iter().for_each(|t| b.insert(t));
    let b = Bloom::from_summary(b.into_summary()).unwrap();
    assert!(b.might_contain("acme") && b.might_contain("globex"));
    assert!((0..500).filter(|i| b.might_contain(&format!("stranger-{i}"))).count() < 50);
}

// ts: ServerPeerSync › a false positive cannot cause replication of an unshared tenant
#[test]
fn a_tenant_the_other_server_only_claims_to_share_is_left_alone() {
    // It answers with more than this server has.
    use axum::{routing::post, Json, Router};
    let ok = |v: Value| post(move || async move { Json(v) });
    let challenge = "mindoodb-auth-challenge/v2:01234567-89ab-cdef-0123-456789abcdef";
    let app = Router::new()
        .route("/system/peer/challenge", ok(json!({ "challenge": challenge })))
        .route("/system/peer/authenticate", ok(json!({ "success": true, "token": "t" })))
        .route("/system/peer/tenant-bloom", ok(json!({ "tenantIds": ["acme", "a-false-positive"] })));
    let alpha = Node::new("alpha", 1);
    seed(&[&alpha], "acme");
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    rt.spawn(async move { axum::serve(listener, app).await.unwrap() });
    let info = json!({ "name": "CN=odd", "signingPublicKey": "x", "encryptionPublicKey": "y", "url": url });
    assert!(alpha.server.hub.trust(serde_json::from_value(info).unwrap()).unwrap());
    alpha.cluster().reload();
    assert_eq!(alpha.cluster().replicator("CN=odd").unwrap().compare().unwrap(), ["acme"]);
}

// ts: ServerPeerSync › an untrusted server gets no challenge
// ts: ServerPeerSync › a trusted server completes the handshake and gets a peer token
#[test]
fn a_server_signs_in() {
    let (alpha, beta) = (Node::new("alpha", 1), Node::new("beta", 2));
    seed(&[&alpha], "acme");
    let ask = |path: &str, body: Value| call("POST", &format!("{}/system/peer/{path}", alpha.url), "", Some(body));
    let key = json!({ "publicsignkey": beta.server.hub.info().signing_public_key });
    assert_eq!(ask("challenge", key.clone()), (401, json!({ "error": "Unknown peer" })));
    assert_eq!(ask("challenge", json!({})).0, 400);

    alpha.trust(&beta, json!({}));
    let signer = beta.id.unlock(PW).unwrap();
    let c = ask("challenge", key.clone()).1["challenge"].as_str().unwrap().to_string();
    let answer = |c: &str, signature: &[u8]| ask("authenticate", json!({ "challenge": c, "signature": b64(signature) }));
    assert_eq!(answer(&c, b"no signature").0, 401);
    assert_eq!(answer(&c, &signer.sign(&challenge_bytes(&c).unwrap())).0, 401, "each challenge counts once");
    // Servers of older versions sign the challenge as it is.
    let c = ask("challenge", key.clone()).1["challenge"].as_str().unwrap().to_string();
    let (status, v) = answer(&c, &signer.sign(c.as_bytes()));
    assert_eq!((status, &v["success"]), (200, &json!(true)));
    let token = v["token"].as_str().unwrap();

    let get = |path: &str| call("GET", &format!("{}{path}", alpha.url), token, None).0;
    assert_eq!(get("/system/peer/databases?tenantId=nothing"), 404);
    assert_eq!(get("/system/peer/databases?tenantId=acme"), 404, "it has not asked about this one");
    assert_eq!(get("/system/peer/databases"), 400);
    assert_eq!(get("/system/cluster/status"), 401);
    assert_eq!(get("/acme/sync/docs/capabilities?dbId=main"), 200);
    for bloom in [json!({}), json!({ "bloom": { "bitCount": 0 } }), json!({ "bloom": { "bitCount": 1u64 << 40 } })] {
        assert_eq!(call("POST", &format!("{}/system/peer/tenant-bloom", alpha.url), token, Some(bloom)).0, 400);
    }
    // Without an address there is nothing this server could do.
    let mut unreachable = alpha.server.hub.trusted_servers().remove(0);
    unreachable.settings.remove("url");
    assert!(alpha.server.hub.save_trusted(unreachable, false).unwrap());
    alpha.cluster().reload();
    assert_eq!(call("POST", &format!("{}/system/peer/sync", alpha.url), token, Some(json!({}))).0, 409);

    alpha.server.hub.distrust(&beta.name).unwrap();
    assert_eq!(get("/system/peer/databases?tenantId=nothing"), 401);
    assert_eq!(get("/acme/sync/docs/capabilities?dbId=main"), 401);
}

// ts: ServerPeerSync › only tenants both servers host end up in the intersection
// ts: ServerPeerSync › a full sync mirrors the shared tenant's databases in both directions
// ts: ServerPeerSync › a second sync is a no-op, so replication converges instead of looping
// ts: ServerPeerSync › replicated entries keep the original witness receipt (invariant 3)
// ts: ServerPeerSync › cluster status reports the peer, its role and its health
// ts: ServerPeerSync › removing trust stops the replicator
// ts: ServerPeerSync › the cluster discovery endpoint lists mirrors of the asked-for tenant only
#[test]
fn two_servers_become_the_same() {
    let (alpha, beta, _t) = pair("shared-tenant");
    seed(&[&alpha], "alpha-only");
    let there = alpha.to(&beta);
    assert_eq!(there.compare().unwrap(), ["shared-tenant"]);
    let out = there.sync_now(&only("shared-tenant"));
    assert_eq!((out.errors, out.tenants, out.rejected, out.held), (vec![], 1, 0, 0));
    assert!(out.databases >= 2 && out.pushed > 0 && out.pulled > 0);
    for db in ["directory", "first"] {
        assert!(!alpha.ids("shared-tenant", db).is_empty());
        assert_eq!(alpha.ids("shared-tenant", db), beta.ids("shared-tenant", db));
    }
    let again = there.sync_now(&Scope::default());
    assert_eq!((again.errors, again.pushed, again.pulled, again.held, again.tenants), (vec![], 0, 0, 0, 1));

    // Whoever got an entry first says when. The other one does not stamp it again.
    let receipts = |n: &Node, db: &str| {
        let store = n.server.hub.host("shared-tenant").unwrap().store(db, Kind::Docs).unwrap();
        let s = store.lock().unwrap();
        let mut all: Vec<_> = s.scan(None, 1000).unwrap().0;
        all.sort_by(|a, b| a.id.cmp(&b.id));
        all.into_iter().map(|m| (m.received_at, m.received_by_public_key, json!(m.received_date_signature))).collect::<Vec<_>>()
    };
    for (db, by) in [("directory", &alpha), ("first", &beta)] {
        let all = receipts(&alpha, db);
        assert_eq!(all, receipts(&beta, db));
        assert!(all.iter().all(|r| r.0.is_some() && r.1.as_ref() == Some(&by.id.user_signing_key_pair.public_key)), "{db}");
    }

    let found = |tenant: &str| call("GET", &format!("{}/.well-known/mindoodb-cluster?tenantId={tenant}", alpha.url), "", None);
    let mirrors = json!([{ "name": beta.name, "url": beta.url, "role": "peer" }]);
    assert_eq!(found("shared-tenant"), (200, json!({ "tenantId": "shared-tenant", "mirrors": mirrors })));
    assert_eq!(found("alpha-only"), (200, json!({ "tenantId": "alpha-only", "mirrors": [] })));
    assert_eq!(found("no-such-tenant").0, 404);
    assert_eq!((found("").0, found("%2E%2E").0), (400, 400));

    alpha.trust(&beta, json!({ "role": "hub", "attachments": "lazy" }));
    let status = alpha.cluster().status();
    let peer = &status["peers"][0];
    assert_eq!([&peer["role"], &peer["attachments"], &peer["url"]], [&json!("hub"), &json!("lazy"), &json!(beta.url)]);
    assert_eq!((&peer["state"], &peer["health"], &peer["sharedTenants"]), (&json!("connected"), &json!("ok"), &json!(1)));
    assert!(!status.to_string().contains("docId"));
    let of_tenant = alpha.cluster().tenant_status("shared-tenant");
    assert_eq!(of_tenant["peers"][0]["tenant"]["databases"], json!(["directory", "first"]));
    assert_eq!(alpha.cluster().tenant_status("alpha-only")["peers"][0]["tenant"], Value::Null);

    alpha.server.hub.distrust(&beta.name).unwrap();
    alpha.cluster().reload();
    assert!(alpha.cluster().replicator(&beta.name).is_none());
    assert_eq!(alpha.cluster().topology()["peers"], json!([]));
    assert_eq!(there.sync_now(&Scope::default()).tenants, 0);
}

// ts: ServerPeerSync › a run past its deadline is deferred and the next run finishes it
#[test]
fn a_run_that_is_out_of_time_goes_on_later() {
    let (alpha, beta, t) = pair("deadline-tenant");
    push(&t, &beta, "directory");
    let there = beta.to(&alpha);
    there.compare().unwrap();
    let cut = there.sync_now(&Scope { until: Some(Instant::now()), ..only("deadline-tenant") });
    assert!(cut.deferred);
    assert_eq!((cut.pulled, alpha.ids("deadline-tenant", "first").len()), (0, 0));
    let rest = there.sync_now(&only("deadline-tenant"));
    assert_eq!((rest.deferred, rest.errors), (false, vec![]));
    assert_eq!(alpha.ids("deadline-tenant", "first"), beta.ids("deadline-tenant", "first"));
}

// ts: ServerPeerSync › a pull-only peer never pushes
// ts: ServerPeerSync › a disabled peer does nothing at all
#[test]
fn a_link_goes_one_way() {
    let (alpha, beta, _t) = pair("one-way");
    alpha.trust(&beta, json!({ "direction": "pull" }));
    let out = alpha.to(&beta).sync_now(&only("one-way"));
    assert_eq!((out.errors, out.pushed), (vec![], 0));
    assert!(out.pulled > 0);
    assert!(beta.ids("one-way", "directory").is_empty());

    alpha.trust(&beta, json!({ "direction": "disabled" }));
    let out = alpha.to(&beta).sync_now(&only("one-way"));
    assert_eq!((out.pushed, out.pulled, out.tenants), (0, 0, 0));
    assert_eq!(alpha.cluster().status()["peers"][0]["reasons"], json!(["session-disabled"]));

    alpha.trust(&beta, json!({ "direction": "push", "attachments": "never" }));
    let out = alpha.to(&beta).sync_now(&only("one-way"));
    assert!(out.pushed > 0 && out.pulled == 0);
    assert_eq!(alpha.ids("one-way", "directory"), beta.ids("one-way", "directory"));
}

// ts: ServerPeerSync › a purged document is reported and passed, not retried forever
#[test]
fn an_erased_document_does_not_hold_up_the_rest() {
    let (alpha, beta) = (Node::new("alpha", 1), Node::new("beta", 2));
    let t = seed(&[&alpha, &beta], "purge-tenant");
    push(&t, &alpha, "directory");
    let doc = note(&t, "will-be-purged-on-beta");
    push(&t, &alpha, "notes");
    let done = json!({ "version": 1, "processedRequestDocIds": [], "purgedDocIds": { "notes": [doc] } });
    std::fs::write(beta.dir.0.join("purge-tenant/purged-docs.json"), done.to_string()).unwrap();
    push(&t, &beta, "directory");
    alpha.trust(&beta, json!({}));
    beta.trust(&alpha, json!({}));

    let there = alpha.to(&beta);
    let first = there.sync_now(&only("purge-tenant"));
    assert!(first.rejected > 0);
    assert_eq!((first.held, first.errors), (0, vec![]));
    let second = there.sync_now(&only("purge-tenant"));
    assert_eq!((second.rejected, second.held), (0, 0));
    note(&t, "written-after-the-purge");
    push(&t, &alpha, "notes");
    let third = there.sync_now(&only("purge-tenant"));
    assert!(third.pushed > 0);
    assert_eq!(third.rejected, 0);
    assert!(!alpha.cluster().status().to_string().contains(&doc));
    assert_eq!(beta.entries("purge-tenant", "notes", &doc), 0);
}

fn note_on_both(tenant: &str) -> (Node, Node, Tenant, String) {
    let (alpha, beta) = (Node::new("alpha", 1), Node::new("beta", 2));
    let t = seed(&[&alpha, &beta], tenant);
    let doc = note(&t, "secret");
    for n in [&alpha, &beta] {
        push(&t, n, "directory");
        push(&t, n, "notes");
        assert!(n.entries(tenant, "notes", &doc) > 0);
    }
    alpha.trust(&beta, json!({ "direction": "pull" }));
    beta.trust(&alpha, json!({}));
    t.request_purge(&people().admin_key, &PurgeRequest::new("r1", "notes", &[&doc])).unwrap();
    (alpha, beta, t, doc)
}

// ts: ServerPeerSync › a purge request that arrives by pull replication is executed
#[test]
fn a_request_to_erase_arrives_from_another_server() {
    let (alpha, beta, t, doc) = note_on_both("pull-purge-hook");
    let key = people().me.unlock(PW).unwrap();
    // Alpha knows the devices of its tenants by now, and later has to look again.
    let known = mindoodb_core::join::discover(&alpha.url, &key).unwrap();
    assert_eq!(known.len(), 1);
    push(&t, &beta, "directory");
    assert_eq!(beta.entries("pull-purge-hook", "notes", &doc), 0);
    assert!(alpha.entries("pull-purge-hook", "notes", &doc) > 0);

    // A device that only beta was told about.
    let new = PrivateUserId { username: "CN=new/O=testtenant".into(), ..crew::identity(4) };
    t.register_user(&people().admin_key, &new.to_public(), Some("phone")).unwrap();
    push(&t, &beta, "directory");
    let out = alpha.to(&beta).sync_now(&only("pull-purge-hook"));
    assert_eq!(out.errors, Vec::<String>::new());
    assert!(out.pulled > 0);
    assert_eq!(alpha.entries("pull-purge-hook", "notes", &doc), 0);
    alpha.server.devices.index.settle();
    let found = mindoodb_core::join::discover(&alpha.url, &new.unlock(PW).unwrap()).unwrap();
    assert_eq!(found.len(), 1, "the index of devices follows");
    // It stays away from now on.
    let to = HttpClient::login(&alpha.url, t.id(), "notes", &people().admin_key).unwrap();
    let out = t.open_db("notes").unwrap().push_to(&to, &Default::default()).unwrap();
    assert!(!out.rejected.is_empty());
}

// ts: ServerPeerSync › a pull from a peer that has not purged yet cannot resurrect the document
#[test]
fn another_server_does_not_bring_back_what_was_erased() {
    let (alpha, beta, t, doc) = note_on_both("pull-purge-guard");
    push(&t, &alpha, "directory");
    assert_eq!(alpha.entries("pull-purge-guard", "notes", &doc), 0);
    let first = alpha.to(&beta).sync_now(&only("pull-purge-guard"));
    assert_eq!((first.errors, first.held), (vec![], 0));
    assert!(first.rejected > 0);
    let second = alpha.to(&beta).sync_now(&only("pull-purge-guard"));
    assert_eq!((second.rejected, alpha.entries("pull-purge-guard", "notes", &doc)), (0, 0));
}

/// Whether the servers sync by themselves, also over one in the middle.
#[test]
fn changes_travel_by_themselves() {
    let auto = |role: &str| json!({ "cluster": { "autoSync": true, "role": role } });
    let (hub, a, b) = (Node::with("hub", 1, auto("hub")), Node::with("a", 2, auto("spoke")), Node::with("b", 3, auto("spoke")));
    let t = seed(&[&hub, &a, &b], "live");
    push(&t, &a, "directory");
    for spoke in [&a, &b] {
        spoke.trust(&hub, json!({ "role": "hub" }));
        hub.trust(spoke, json!({ "role": "spoke", "direction": "disabled" }));
    }
    a.trust(&b, json!({ "role": "spoke" }));
    for n in [&hub, &a, &b] {
        assert!(n.server.wants_auto_sync());
        n.cluster().start();
    }
    let (_, info) = call("GET", &format!("{}/.well-known/mindoodb-server-info", a.url), "", None);
    assert_eq!(info["clusterRole"], "spoke");
    wait_for("the directory", || b.ids("live", "directory") == a.ids("live", "directory"));
    let hears = |n: &Node| n.cluster().status()["peers"][0]["eventsConnected"] == true;
    wait_for("news", || hears(&a) && hears(&b));
    assert_eq!(a.cluster().topology()["peers"][0]["sessionActive"], true);
    assert_eq!(a.cluster().status()["peers"][1]["state"], "disabled", "spokes do not talk to each other");

    let doc = note(&t, "from a");
    push(&t, &a, "notes");
    wait_for("the note", || b.entries("live", "notes", &doc) > 0);
    // And back.
    let doc = note(&t, "from b");
    push(&t, &b, "notes");
    wait_for("the other note", || a.entries("live", "notes", &doc) > 0);

    b.to(&hub).pause();
    let status = b.cluster().status();
    assert_eq!((&status["peers"][0]["state"], &status["health"]), (&json!("paused"), &json!("ok")));
    let doc = note(&t, "while b sleeps");
    push(&t, &a, "notes");
    wait_for("the hub", || hub.entries("live", "notes", &doc) > 0);
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(b.entries("live", "notes", &doc), 0);
    b.to(&hub).resume();
    wait_for("what b missed", || b.entries("live", "notes", &doc) > 0);
}

#[test]
fn a_server_that_is_away() {
    let (alpha, beta, _t) = pair("away");
    let away = json!({ "url": "http://127.0.0.1:1" });
    alpha.admin().update_peer(&beta.name, &away).unwrap();
    alpha.cluster().start();
    let peer = || alpha.cluster().status()["peers"][0].clone();
    wait_for("the failure", || peer()["state"] == "unreachable");
    assert_eq!((&peer()["health"], &peer()["lastErrorClass"]), (&json!("down"), &json!("network")));
    let job = alpha.admin().cluster_action("sync", &On { peer: Some(&beta.name), ..Default::default() }).unwrap();
    wait_for("the job", || alpha.admin().cluster_job(&job).unwrap()["finishedAt"].is_string());
    let job = alpha.admin().cluster_job(&job).unwrap();
    assert_eq!((&job["state"], &job["errorClass"], &job["result"]), (&json!("failed"), &json!("network"), &Value::Null));

    // It is back, at another address.
    alpha.admin().update_peer(&beta.name, &json!({ "url": beta.url })).unwrap();
    wait_for("the sync", || alpha.ids("away", "first") == beta.ids("away", "first") && !alpha.ids("away", "first").is_empty());
    let job = alpha.admin().cluster_action("sync", &On { tenant: Some("AWAY"), ..Default::default() }).unwrap();
    wait_for("the job", || alpha.admin().cluster_job(&job).unwrap()["state"] == "succeeded");
    assert_eq!(alpha.admin().cluster_job(&job).unwrap()["result"]["tenantsProcessed"], 1);
    assert_eq!(alpha.admin().cluster_jobs(1).unwrap()[0]["id"], json!(job));

    // Not trusted there any more.
    beta.server.hub.distrust(&alpha.name).unwrap();
    let out = alpha.to(&beta).sync_now(&Scope::default());
    assert_eq!(out.errors.len(), 1);
    assert_eq!(json!(out.trouble), "auth");
}

// ts: ClusterCapabilities › GET:/system/cluster/* lets an auditor read but not act
// ts: ClusterCapabilities › a rule on /system/status does not open the cluster status
#[test]
fn an_auditor_reads_only() {
    let (auditor, other) = (crew::identity(5), crew::identity(6));
    let (auditor, other) =
        (PrivateUserId { username: "cn=auditor".into(), ..auditor }, PrivateUserId { username: "cn=other".into(), ..other });
    let n = Node::new("alpha", 1);
    n.admin().grant_access(&principal(&auditor), &["GET:/system/cluster/*"]).unwrap();
    n.admin().grant_access(&principal(&other), &["GET:/system/status"]).unwrap();
    let admin = admin_at(&n.url, &auditor);
    assert_eq!(admin.cluster_status().unwrap()["peers"], json!([]));
    assert_eq!(admin.cluster_topology().unwrap()["peers"], json!([]));
    for r in [admin.cluster_action("sync", &On::default()).map(|_| ()), admin.delete_peer("nobody")] {
        assert!(why(r).contains("HTTP 403"));
    }
    assert!(why(admin_at(&n.url, &other).cluster_status()).contains("HTTP 403"));
}

// ts: ExampleServer › should register a tenant via publishToServer
// ts: SystemAdmin › should create tenant via publishToServer with systemAdminUser
// ts: SystemAdmin › should authenticate the first user from synced directory grants without config users
#[test]
fn a_tenant_goes_to_a_server() {
    let n = Node::new("alpha", 1);
    let t = seed(&[&n], "publish-test");
    assert_eq!(n.admin().tenants().unwrap(), ["publish-test"]);
    let config: Value = serde_json::from_slice(&std::fs::read(n.dir.0.join("publish-test/config.json")).unwrap()).unwrap();
    assert_eq!(config["users"].as_array().map_or(0, Vec::len), 0);
    assert_eq!(config["adminUsername"], json!(people().admin.username));
    let me = people().me.unlock(PW).unwrap();
    assert!(HttpClient::login(&n.url, t.id(), "directory", &me).is_err());
    push(&t, &n, "directory");
    assert!(HttpClient::login(&n.url, t.id(), "directory", &me).is_ok());

    // With the key of the administrator the tenant trusts the server at once.
    let info = n.server.hub.info();
    let is_trusted = || t.directory().unwrap().is_witness_at(&info.signing_public_key, i64::MAX);
    let publish = |key| t.publish_to_server(&n.admin(), &people().admin.to_public(), key).unwrap();
    assert!(!publish(None) && !is_trusted());
    assert!(publish(Some(&people().admin_key)) && is_trusted());
    assert!(publish(None), "it is trusted already");
    let stranger = t.publish_to_server(&n.admin(), &people().other.to_public(), None);
    assert!(why(stranger).contains("not the administrator"));
}

// ts: SystemAdmin › should list tenants
// ts: SystemAdmin › should register and remove a tenant
// ts: SystemAdmin › should ignore bootstrap app users in config when publicInfosKey is present
// ts: SystemAdmin › should update tenant config through the wrapper
// ts: SystemAdmin › constructor throws when neither password nor signing key is provided
// ts: SystemAdmin › should authenticate using a pre-imported systemAdminSigningKey (no password)
// ts: SystemAdmin › should surface authentication failures for invalid admin credentials
#[test]
fn tenants_from_afar() {
    let n = Node::new("alpha", 1);
    // Only who has unlocked a key gets as far as a client.
    assert!(boss().unlock("wrong-password").is_err());
    let admin = n.admin();
    assert_eq!(admin.tenants().unwrap(), Vec::<String>::new());
    let (owner, key) = (people().me.to_public(), [4; 32]);
    let new = mindoodb_core::server_admin::NewTenant { admin: &owner, public_infos_key: &key };
    assert!(admin.register_tenant("wrapper-test", &new).unwrap());
    assert!(!admin.register_tenant("wrapper-test", &new).unwrap(), "it is there already");
    let other = mindoodb_core::server_admin::NewTenant { public_infos_key: &[5; 32], ..new };
    assert_eq!(status_of(admin.register_tenant("wrapper-test", &other)), 409);
    assert_eq!(admin.tenants().unwrap(), ["wrapper-test"]);
    admin.update_tenant("wrapper-test", &json!({ "defaultStoreType": "inmemory" })).unwrap();
    let file = n.dir.0.join("wrapper-test/config.json");
    let config: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(config["defaultStoreType"], "inmemory");

    // Who may use a tenant says its directory, not whoever makes it.
    let users = json!([{ "username": "x", "signingPublicKey": "k", "encryptionPublicKey": "k" }]);
    let body = json!({ "adminSigningPublicKey": owner.user_signing_public_key, "publicInfosKey": b64(&key), "users": users,
        "adminEncryptionPublicKey": owner.user_encryption_public_key });
    admin.call("POST", "/system/tenants/with-users", Some(&body)).unwrap();
    let config: Value = serde_json::from_slice(&std::fs::read(n.dir.0.join("with-users/config.json")).unwrap()).unwrap();
    assert_eq!(config["users"].as_array().map_or(0, Vec::len), 0);

    for id in ["wrapper-test", "with-users"] {
        admin.remove_tenant(id).unwrap();
    }
    assert_eq!(admin.tenants().unwrap(), Vec::<String>::new());
    assert!(!file.exists());
    assert_eq!(status_of(admin.remove_tenant("wrapper-test")), 404);

    let stranger = PrivateUserId { username: boss().username, ..crew::identity(6) };
    assert_eq!(status_of(admin_at(&n.url, &stranger).tenants()), 404);
}

// ts: SystemAdmin › should manage trusted servers
// ts: SystemAdmin › should manage cluster peers and dispatch actions as jobs
// ts: SystemAdmin › cluster status and audit stay admin-blind
#[test]
fn servers_from_afar() {
    let n = Node::new("alpha", 1);
    let admin = n.admin();
    let peer = json!({ "signingPublicKey": "sign", "encryptionPublicKey": "encrypt" });
    let mut named = peer.clone();
    named["name"] = json!("CN=wrapper-peer");
    admin.trust_server(&named).unwrap();
    assert_eq!(status_of(admin.trust_server(&named)), 409);
    assert_eq!(admin.trusted_servers().unwrap(), [named]);
    admin.distrust_server("CN=wrapper-peer").unwrap();
    assert_eq!(admin.trusted_servers().unwrap(), Vec::<Value>::new());

    let (name, mut with_url) = ("CN=cluster peer/O=x", peer.clone());
    with_url["url"] = json!("http://127.0.0.1:1");
    with_url["direction"] = json!("pull");
    let made = admin.create_peer(name, &with_url).unwrap();
    assert_eq!((&made["name"], &made["direction"]), (&json!(name), &json!("pull")));
    assert_eq!(status_of(admin.create_peer(name, &with_url)), 409);
    let changed = admin.update_peer(name, &json!({ "role": "hub" })).unwrap();
    assert_eq!((&changed["role"], &changed["direction"]), (&json!("hub"), &json!("pull")), "the rest stays");
    let topology = admin.cluster_topology().unwrap();
    assert_eq!((&topology["peers"][0]["name"], &topology["peers"][0]["role"]), (&json!(name), &json!("hub")));
    let job = admin.cluster_action("pause", &On { peer: Some(name), ..Default::default() }).unwrap();
    assert_eq!(admin.cluster_job(&job).unwrap()["kind"], "pause");
    wait_for("the job", || admin.cluster_job(&job).unwrap()["state"] == "succeeded");
    assert_eq!(admin.cluster_status().unwrap()["peers"][0]["state"], "paused");
    assert_eq!(status_of(admin.cluster_job("nothing")), 404);
    admin.delete_peer(name).unwrap();
    assert_eq!(admin.cluster_topology().unwrap()["peers"], json!([]));

    assert_eq!(admin.cluster_status().unwrap()["health"], "ok");
    let (all, next) = admin.cluster_audit(10, None).unwrap();
    let actions: Vec<&str> = all.iter().filter_map(|r| r["action"].as_str()).collect();
    assert_eq!((actions, next), (vec!["peer-delete", "pause", "peer-update", "peer-create"], None));
    assert!(all.iter().all(|r| r["actor"] == boss().username.as_str() && !r.to_string().contains("docId")));
    let (page, next) = admin.cluster_audit(2, None).unwrap();
    assert_eq!(page, all[..2]);
    let (rest, _) = admin.cluster_audit(10, next.as_deref()).unwrap();
    assert!(!rest.is_empty() && rest.iter().all(|r| all[2..].contains(r)));
}

// ts: SystemAdmin › should grant access, dedupe duplicate grants, and query matching rules
// ts: SystemAdmin › should revoke delegated access from selected rules and then all rules
// ts: SystemAdmin › should reject empty grant rule lists
// ts: SystemAdmin › should report no rules for a principal that is not present
// ts: SystemAdmin › should treat revoking a missing principal as a no-op
#[test]
fn rights_from_afar() {
    let n = Node::new("alpha", 1);
    let admin = n.admin();
    let id = PrivateUserId { username: "cn=delegated-admin/o=test".into(), ..crew::identity(5) };
    let who = principal(&id);
    let (create, list) = ("POST:/system/tenants/*", "GET:/system/tenants");
    let r = admin.grant_access(&who, &[create, list]).unwrap();
    assert_eq!((r.changed, r.unchanged), (vec![create.to_string(), list.to_string()], vec![]));
    assert!(r.backup.is_some());
    // Names are the same in any case.
    let shouted = id.username.to_uppercase();
    let r = admin.grant_access(&Principal { username: &shouted, ..who }, &[create]).unwrap();
    assert_eq!((r.changed, r.unchanged), (vec![], vec![create.to_string()]));
    assert_eq!(admin.config().unwrap()["capabilities"][create].as_array().unwrap().len(), 1);
    assert_eq!(admin.config().unwrap()["rateLimits"]["system"]["max"], 10_000, "the rest stays");
    assert_eq!(admin.access_of(&who).unwrap(), [list, create]);

    assert_eq!(admin.revoke_access(&who, Some(&[list])).unwrap().changed, [list]);
    assert_eq!(admin.access_of(&who).unwrap(), [create]);
    assert_eq!(admin.revoke_access(&who, None).unwrap().changed, [create]);
    assert_eq!(admin.access_of(&who).unwrap(), Vec::<String>::new());
    assert!(admin.config().unwrap()["capabilities"].get(create).is_none());

    assert!(why(admin.grant_access(&who, &[])).contains("requires at least one rule"));
    let missing = Principal { username: "cn=missing/o=test", key: "x" };
    assert_eq!(admin.access_of(&missing).unwrap(), Vec::<String>::new());
    assert_eq!(admin.revoke_access(&missing, None).unwrap().changed, Vec::<String>::new());
}

// ts: SystemAdmin › should allow a granted principal to authenticate and lose access after revoke
// ts: SystemAdmin › revoke stops challenge issuance for a principal that owns no tenant
#[test]
fn whoever_lost_a_right_loses_it_at_once() {
    let n = Node::new("alpha", 1);
    let admin = n.admin();
    let (owner, nobody) = (
        PrivateUserId { username: "cn=auth-check/o=test".into(), ..crew::identity(5) },
        PrivateUserId { username: "cn=no-tenant/o=test".into(), ..crew::identity(6) },
    );
    let rule = "POST:/system/tenants/*";
    for p in [&owner, &nobody] {
        admin.grant_access(&principal(p), &[rule]).unwrap();
    }
    let public = owner.to_public();
    let new = mindoodb_core::server_admin::NewTenant { admin: &public, public_infos_key: &[8; 32] };
    assert!(admin_at(&n.url, &owner).register_tenant("delegated-auth-test", &new).unwrap());
    let asks = |p: &PrivateUserId| {
        let who = json!({ "username": p.username, "publicsignkey": p.user_signing_key_pair.public_key });
        call("POST", &format!("{}/system/auth/challenge", n.url), "", Some(who)).0
    };
    assert_eq!((asks(&owner), asks(&nobody)), (200, 200));
    for p in [&owner, &nobody] {
        admin.revoke_access(&principal(p), None).unwrap();
    }
    // It may still delete its own tenant.
    assert_eq!((asks(&owner), asks(&nobody)), (200, 404));
    assert_eq!(status_of(admin_at(&n.url, &owner).register_tenant("delegated-auth-test-2", &new)), 403);
    admin_at(&n.url, &owner).remove_tenant("delegated-auth-test").unwrap();
}

// ts: SystemAdmin › GET /system/config/backups lists created backups
// ts: SystemAdmin › GET /system/config/backups/:backupFile returns a validated previous snapshot
// ts: SystemAdmin › readConfigBackup reads a known backup via the explicit wrapper method
#[test]
fn earlier_configurations_from_afar() {
    let n = Node::new("alpha", 1);
    let admin = n.admin();
    let before = admin.config().unwrap();
    let mut new = before.clone();
    new["rateLimits"]["sync"] = json!({ "max": 2000 });
    let made = admin.set_config(&new).unwrap().unwrap();
    let all = admin.config_backups().unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0]["file"], json!(made));
    assert!(made.starts_with("config.") && made.ends_with(".json"));
    assert!(all[0]["createdAt"].as_str().unwrap().ends_with('Z'));
    assert_eq!(admin.config_backup(&made).unwrap(), before);
    assert_eq!(admin.config().unwrap(), new);
    let name = "config.2026-01-01T00-00-00.000Z.json";
    std::fs::write(n.dir.0.join(name), before.to_string()).unwrap();
    assert_eq!(admin.config_backup(name).unwrap(), before);
    assert_eq!(status_of(admin.config_backup("config.2025-01-01T00-00-00.000Z.json")), 404);
}
