//! Servers that know each other, and tenants on them.
#![allow(dead_code)]
use crate::common::*;
use crate::crew;
use mdb_server::cluster::Cluster;
use mdb_server::hub::TrustedServer;
use mdb_server::replicator::{Replicator, Scope};
use mdb_server::{direct, http, hub::Hub};
use mindoodb_core::db::NewDoc;
use mindoodb_core::keys::{KeyBag, DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::rpc::{self, loopback::Loopback, Line};
use mindoodb_core::server_admin::ServerAdmin;
use mindoodb_core::tenant::Kind;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{HttpClient, Tenant};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Administers the servers. Tenants belong to `people().admin`.
pub fn boss() -> PrivateUserId {
    PrivateUserId { username: "cn=sysadmin/o=test".into(), ..crew::identity(0) }
}
pub fn admin_at(url: &str, who: &PrivateUserId) -> ServerAdmin {
    ServerAdmin::new(url, &who.unlock(PW).unwrap())
}
pub fn wait_for(what: &str, mut ok: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ok() {
        assert!(start.elapsed() < Duration::from_secs(15), "waited too long: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub struct Node {
    pub dir: Dir,
    pub name: String,
    pub id: PrivateUserId,
    pub url: String,
    pub server: Arc<http::Server>,
    /// How to reach it without HTTP.
    direct: Option<Arc<dyn rpc::Endpoint>>,
    pub rt: Option<tokio::runtime::Runtime>,
}
impl Drop for Node {
    fn drop(&mut self) {
        self.server.cluster.stop();
        self.direct.iter().for_each(|e| e.close());
        // Streams of news may still be open.
        self.rt.take().unwrap().shutdown_background();
    }
}
impl Node {
    pub fn new(name: &str, key: usize) -> Self {
        Self::with(name, key, json!({}))
    }
    /// `more`: for the configuration.
    pub fn with(name: &str, key: usize, more: Value) -> Self {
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
        Self { dir, name, id, url, server, direct: None, rt: Some(rt) }
    }
    /// Others know only this address from now on.
    pub fn over(mut self, e: Arc<dyn rpc::Endpoint>) -> Self {
        direct::start(&self.server, e.clone(), self.rt.as_ref().unwrap().handle().clone()).unwrap();
        self.direct = Some(e);
        self
    }
    pub fn address(&self) -> String {
        self.direct.as_ref().map_or_else(|| self.url.clone(), |e| format!("iroh:{}", e.ticket().unwrap()))
    }
    pub fn line(&self) -> Line {
        Line::new(Arc::new(Loopback::default()), &self.direct.as_ref().unwrap().ticket().unwrap())
    }
    pub fn cluster(&self) -> &Arc<Cluster> {
        &self.server.cluster
    }
    pub fn admin(&self) -> ServerAdmin {
        admin_at(&self.url, &boss())
    }
    pub fn trust(&self, other: &Node, settings: Value) {
        let mut settings = settings.as_object().unwrap().clone();
        settings.insert("url".into(), json!(other.address()));
        let server = TrustedServer { info: other.server.hub.info(), settings };
        let is_new = !self.server.hub.trusted_servers().iter().any(|s| s.info.name == other.name);
        assert!(self.server.hub.save_trusted(server, is_new).unwrap());
        self.cluster().reload();
    }
    pub fn to(&self, other: &Node) -> Arc<Replicator> {
        self.cluster().replicator(&other.name).unwrap()
    }
    pub fn ids(&self, tenant: &str, db: &str) -> Vec<String> {
        let store = self.server.hub.host(tenant).unwrap().store(db, Kind::Docs).unwrap();
        let mut ids = store.lock().unwrap().all_ids().unwrap();
        ids.sort();
        ids
    }
    pub fn entries(&self, tenant: &str, db: &str, doc: &str) -> usize {
        let store = self.server.hub.host(tenant).unwrap().store(db, Kind::Docs).unwrap();
        let n = store.lock().unwrap().doc_metas(doc).unwrap().len();
        n
    }
}
pub fn only(tenant: &str) -> Scope {
    Scope { tenant: Some(tenant.into()), ..Default::default() }
}

/// Made once and then published to each server that should have it.
pub fn seed(nodes: &[&Node], id: &str) -> Tenant {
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
pub fn push(t: &Tenant, node: &Node, db: &str) {
    let to = HttpClient::login(&node.url, t.id(), db, &people().admin_key).unwrap();
    let out = t.open_db(db).unwrap().push_to(&to, &Default::default()).unwrap();
    assert_eq!(out.rejected, []);
}
pub fn note(t: &Tenant, title: &str) -> String {
    let values = json!({ "title": title }).as_object().unwrap().clone();
    t.open_db("notes").unwrap().create_doc(NewDoc { values, ..Default::default() }).unwrap().id
}
/// Two servers that trust each other, and a tenant on both with something new on either.
pub fn pair(tenant: &str) -> (Node, Node, Tenant) {
    pair_of(Node::new("alpha", 1), Node::new("beta", 2), tenant)
}
pub fn pair_of(alpha: Node, beta: Node, tenant: &str) -> (Node, Node, Tenant) {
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

/// Two servers that know only the direct address of each other.
pub fn mesh(alpha: Node, beta: Node) {
    let (alpha, beta, t) = pair_of(alpha, beta, "acme");
    let there = alpha.to(&beta);
    assert_eq!(there.compare().unwrap(), ["acme"]);
    let out = there.sync_now(&only("acme"));
    assert!(out.errors.is_empty() && out.pushed > 0 && out.pulled > 0, "{:?}", out.errors);
    for db in ["directory", "first"] {
        assert!(!alpha.ids("acme", db).is_empty());
        assert_eq!(alpha.ids("acme", db), beta.ids("acme", db));
    }
    alpha.cluster().start();
    beta.cluster().start();
    wait_for("news", || alpha.server.listeners() == 1 && beta.server.listeners() == 1);
    let doc = note(&t, "later");
    push(&t, &alpha, "notes");
    wait_for("the note", || beta.entries("acme", "notes", &doc) > 0);
    beta.cluster().stop();
    // It takes notice with the next sign of life.
    note(&t, "last");
    push(&t, &alpha, "notes");
    wait_for("the end", || alpha.server.listeners() == 0);
}
