//! Fetch keys: a device gets new entries while its keys are locked. Ported from FetchKeyHttp, and what an app does with it.
use common::*;
use mdb_server::{http, hub::Hub};
use mindoodb_core::app::{App, FetchOptions, Fetched};
use mindoodb_core::error::{kind, ErrorKind};
use mindoodb_core::fetch_key::{FetchKey, LIFETIME_MS, MAX_LIFETIME_MS};
use mindoodb_core::invitations::{LinkKind, NewInvitation};
use mindoodb_core::server_admin::ServerAdmin;
use mindoodb_core::store::{Storage, Store};
use mindoodb_core::transfer::{self, Options, Peer};
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{lock::Mutex, HttpClient, Identity};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[path = "../../core/tests/common/mod.rs"]
mod common;

const DAY: i64 = 24 * 60 * 60_000;

/// Anna administers a tenant, and Ben has it on his phone.
struct Team {
    url: String,
    anna: App,
    ben: Option<App>,
    dir: Dir,
    _running: tokio::runtime::Runtime,
}
impl Team {
    fn new(name: &str, storage: Storage) -> Self {
        let dir = Dir::new(name);
        let (srv, boss) = (dir.0.join("server"), PrivateUserId::create("cn=boss", "boss-pass").unwrap());
        std::fs::create_dir_all(&srv).unwrap();
        let id = PrivateUserId::create("cn=server", "server-pass").unwrap();
        std::fs::write(srv.join("server.identity.json"), serde_json::to_vec(&id).unwrap()).unwrap();
        let who = json!({ "username": boss.username, "publicsignkey": boss.user_signing_key_pair.public_key });
        std::fs::write(srv.join("config.json"), json!({ "capabilities": { "ALL:/system/*": [who] } }).to_string()).unwrap();
        let options = http::Options { config_file: Some(srv.join("config.json")), ..Default::default() };
        let server = Arc::new(http::Server::new(Hub::open(&srv, "server-pass").unwrap(), options).unwrap());
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        rt.spawn(async move { axum::serve(listener, http::router(server)).await.unwrap() });

        let anna = App::create(&dir.0.join("anna"), "Our team", "Anna/Team", "anna-pass").unwrap();
        anna.set_server(Some(&url)).unwrap();
        let admin = anna.admin_user().unwrap().to_public();
        let as_boss = ServerAdmin::new(&url, &boss.unlock("boss-pass").unwrap());
        anna.tenant().publish_to_server(&as_boss, &admin, anna.admin().as_deref()).unwrap();
        let new = NewInvitation::new(LinkKind::Open, &url);
        let invitation = anna.tenant().create_invitation(&anna.admin().unwrap(), &new).unwrap();
        anna.create_doc("notes", r#"{"title":"Milk"}"#).unwrap();
        anna.sync(&[]).unwrap();
        let (at, link) = (dir.0.join("ben"), invitation.link(anna.tenant().id(), None, None).unwrap().fragment());
        App::set_storage(&at, storage).unwrap();
        App::ask_to_join(&at, &link, "Ben/Team", "ben-pass", "Phone").unwrap();
        anna.admit_everyone().unwrap();
        let ben = App::enter(&at, "ben-pass", None).unwrap().unwrap();
        ben.sync(&["notes"]).unwrap();
        Self { url, anna, ben: Some(ben), dir, _running: rt }
    }
    fn phone(&self) -> PathBuf {
        self.dir.0.join("ben")
    }
    fn ben(&self) -> &App {
        self.ben.as_ref().unwrap()
    }
    fn open(&mut self) -> &App {
        self.ben = Some(App::open(&self.phone(), "ben-pass").unwrap());
        self.ben()
    }
    fn write(&self, db: &str, title: &str) -> String {
        let id = self.anna.create_doc(db, &json!({ "title": title }).to_string()).unwrap();
        self.anna.sync(&[]).unwrap();
        id
    }
    fn fetch(&self, key: &str) -> anyhow::Result<Fetched> {
        App::fetch_in_background(&self.phone(), key, &FetchOptions::default())
    }
    fn post(&self, path: &str, token: &str, body: &Value) -> (u16, Value) {
        let url = format!("{}/{}/{path}", self.url, self.anna.tenant().id());
        post(&url, token, body)
    }
    fn sign_in(&self, key: &FetchKey, who: &Identity) -> Result<String, (u16, Value)> {
        let (status, r) = self.post("auth/challenge", "", &json!({ "fetchKey": key.certificate }));
        if status != 200 {
            return Err((status, r));
        }
        let challenge = r["challenge"].as_str().unwrap();
        let signature = mindoodb_core::crypto::b64(&who.sign(&mindoodb_core::crypto::challenge_bytes(challenge).unwrap()));
        let (status, r) = self.post("auth/authenticate", "", &json!({ "challenge": challenge, "signature": signature }));
        r["token"].as_str().map(String::from).ok_or((status, r.clone()))
    }
}
fn post(url: &str, token: &str, body: &Value) -> (u16, Value) {
    let agent = ureq::Agent::config_builder().http_status_as_error(false).build().new_agent();
    let mut r = agent.post(url).header("content-type", "application/json");
    if !token.is_empty() {
        r = r.header("authorization", format!("Bearer {token}"));
    }
    let mut r = r.send(body.to_string()).unwrap();
    let text = r.body_mut().read_to_string().unwrap();
    (r.status().as_u16(), serde_json::from_str(&text).unwrap_or_default())
}
fn titles(app: &App, db: &str) -> Vec<String> {
    let q = json!({ "sortBy": [{ "field": "title" }], "fields": ["title"] });
    let r: Value = serde_json::from_str(&app.query(db, &q.to_string()).unwrap()).unwrap();
    r["rows"].as_array().unwrap().iter().map(|r| r["fields"]["title"].as_str().unwrap().to_string()).collect()
}
/// The keys of the device in this directory.
fn who_is(dir: &Path, password: &str) -> Identity {
    let account: Value = serde_json::from_slice(&std::fs::read(dir.join("account.json")).unwrap()).unwrap();
    serde_json::from_value::<PrivateUserId>(account["user"].clone()).unwrap().unlock(password).unwrap()
}
/// Everything in the directory, to look for something in it.
fn all_bytes(dir: &Path) -> Vec<u8> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
        out.extend(if e.path().is_dir() { all_bytes(&e.path()) } else { std::fs::read(e.path()).unwrap() });
    }
    out
}

#[test]
fn new_documents_are_there_when_the_app_opens() {
    for storage in [Storage::Encrypted, Storage::Plain] {
        let mut t = Team::new("fetch-open", storage);
        let key = t.ben().fetch_key(None).unwrap();
        let nothing = Fetched { complete: true, ..Default::default() };
        assert_eq!(t.fetch(&key).unwrap(), nothing);
        // What it sent itself does not come back.
        t.ben().create_doc("notes", r#"{"title":"Bread"}"#).unwrap();
        t.ben().sync(&[]).unwrap();
        assert_eq!(t.fetch(&key).unwrap(), nothing);

        t.ben = None;
        let id = t.write("notes", "Oats");
        let file = t.anna.add_file("notes", &id, "a.txt", "text/plain", b"what is in it").unwrap();
        t.anna.sync(&[]).unwrap();
        let some = App::fetch_in_background(&t.phone(), &key, &FetchOptions { files: false, at_most: None }).unwrap();
        assert!(some.complete && some.databases.len() == 1, "{some:?}");
        assert_eq!((some.databases[0].name.as_str(), some.databases[0].files), ("notes", 0));
        assert!(some.databases[0].changes >= 2);
        let rest = t.fetch(&key).unwrap();
        assert_eq!(rest.databases.iter().map(|d| (d.changes, d.files)).collect::<Vec<_>>(), [(0, 1)]);
        assert_eq!(t.fetch(&key).unwrap(), nothing);
        let late = FetchOptions { at_most: Some(Duration::ZERO), ..Default::default() };
        assert!(!App::fetch_in_background(&t.phone(), &key, &late).unwrap().complete);
        // Nobody reads there what it is, or whose.
        let there = all_bytes(&t.phone().join("fetched"));
        assert!(there.len() > 1000);
        for word in ["Oats", "a.txt", "what is in it", id.as_str(), "SQLite format"] {
            assert!(!there.windows(word.len()).any(|w| w == word.as_bytes()), "{word}");
        }

        // The server is gone, and the app has everything.
        t.anna.set_server(Some("http://127.0.0.1:1")).unwrap();
        let ben = t.open();
        assert_eq!(titles(ben, "notes"), ["Bread", "Milk", "Oats"]);
        assert_eq!(ben.file("notes", &id, &file).unwrap(), b"what is in it");
        // The next `sync` goes on from there.
        let done = ben.sync(&[]).unwrap();
        assert_eq!((done.received, done.sent), (0, 0), "{done:?}");
        t.anna.set_server(Some(&t.url)).unwrap();

        // While it is open.
        t.write("notes", "Rice");
        assert_eq!(t.fetch(&key).unwrap().databases.len(), 1);
        t.write("notes", "Salt");
        assert_eq!(t.ben().sync(&[]).unwrap().received, 1);
        assert_eq!(titles(t.ben(), "notes"), ["Bread", "Milk", "Oats", "Rice", "Salt"]);
        assert_eq!(t.fetch(&key).unwrap(), nothing);

        // Each opening makes the key last longer.
        let next = t.ben().fetch_key(Some(&key)).unwrap();
        let [old, new] = [&key, &next].map(|k| FetchKey::from_json(k).unwrap().certificate);
        assert!(new.signing_public_key == old.signing_public_key && new.expires_at > old.expires_at);
        assert_eq!(new.expires_at - new.issued_at, LIFETIME_MS);
        // Somebody else's is of no use.
        let annas = FetchKey::from_json(&t.anna.fetch_key(Some(&key)).unwrap()).unwrap().certificate;
        assert_ne!(annas.signing_public_key, old.signing_public_key);

        t.write("notes", "Tea");
        assert_eq!(t.fetch(&next).unwrap().databases.len(), 1);
        t.ben().stop_fetching().unwrap();
        assert!(!t.phone().join("fetched").exists());
        assert_eq!(t.fetch(&next).unwrap(), nothing);
        t.ben().sync(&[]).unwrap();
        assert_eq!(titles(t.ben(), "notes").len(), 6);
    }
}

#[test]
fn what_is_deleted_here_stays_away() {
    let mut t = Team::new("fetch-deleted", Storage::Encrypted);
    t.write("plans", "Lake");
    t.ben().sync(&["plans"]).unwrap();
    let key = t.ben().fetch_key(None).unwrap();
    t.write("plans", "Sea");
    assert_eq!(t.fetch(&key).unwrap().databases.len(), 1);
    t.ben().delete_database("plans", false).unwrap();
    t.write("plans", "Hills");
    assert!(t.fetch(&key).unwrap().databases.is_empty());
    t.ben().sync(&[]).unwrap();
    assert!(t.fetch(&key).unwrap().databases.is_empty());
    assert!(t.ben().databases().unwrap().iter().all(|d| d.name != "plans"));

    // A document that is to be erased does not come back either.
    let id = t.write("notes", "Secret");
    assert_eq!(t.fetch(&key).unwrap().databases.len(), 1);
    t.anna.purge("notes", &[&id], None).unwrap();
    t.anna.sync(&[]).unwrap();
    assert_eq!(t.fetch(&key).unwrap().databases[0].name, "directory");
    assert_eq!(titles(t.open(), "notes"), ["Milk"]);

    t.ben().delete_tenant(true).unwrap();
    assert!(!t.phone().join("fetched").exists());
    assert!(t.fetch(&key).is_err());
}

#[test]
fn a_damaged_directory_only_costs_time() {
    let mut t = Team::new("fetch-damaged", Storage::Encrypted);
    let key = t.ben().fetch_key(None).unwrap();
    t.write("notes", "Oats");
    t.fetch(&key).unwrap();
    t.ben = None;
    std::fs::write(t.phone().join("fetched/plan/store.db"), b"something else, which is long enough to be looked at").unwrap();
    assert!(t.fetch(&key).unwrap().databases.is_empty());
    assert_eq!(titles(t.open(), "notes"), ["Milk"]);
    t.ben().sync(&[]).unwrap();
    assert_eq!(titles(t.ben(), "notes"), ["Milk", "Oats"]);
    t.write("notes", "Rice");
    assert_eq!(t.fetch(&key).unwrap().databases.len(), 1);
}

#[test]
fn the_token_only_reads() {
    let t = Team::new("fetch-reads", Storage::Encrypted);
    let who = &who_is(&t.phone(), "ben-pass");
    let key = FetchKey::of(who, t.ben().tenant().id(), DAY, None).unwrap();
    let client = HttpClient::connect_to_fetch(&t.url, "notes", &key).unwrap();
    let here = Mutex::new(Store::in_memory().unwrap());
    assert!(transfer::sync(&client, &here, &here, &Options::default()).unwrap().transferred > 0);
    assert!(client.head().unwrap().max_receipt_order > 0 && client.bloom().is_ok());
    let some = here.get(&here.scan(None, 1).unwrap().entries).unwrap();
    assert!(client.put(some).is_err());

    let token = t.sign_in(&key, &key.identity().unwrap()).unwrap();
    let body = json!({ "dbId": "notes", "ids": [], "existingIds": [], "haveIds": [], "entries": [], "payload": "x", "ticketIds": [] });
    for op in ["scanEntriesSince", "findNewEntries", "getEntries", "getStoreHead", "getIdBloomSummary"] {
        assert_eq!(t.post(&format!("sync/docs/{op}"), &token, &body).0, 200, "{op}");
    }
    for path in ["sync/docs/putEntries", "sync/docs/hasEntries", "sync/docs/publishLive", "guest-tickets/status"] {
        assert_eq!(t.post(path, &token, &body).0, 401, "{path}");
    }
    let agent = ureq::Agent::config_builder().http_status_as_error(false).build().new_agent();
    for path in ["events?dbId=notes", "getAllIds?dbId=notes"] {
        let url = format!("{}/{}/sync/docs/{path}", t.url, t.ben().tenant().id());
        assert_eq!(agent.get(&url).header("authorization", format!("Bearer {token}")).call().unwrap().status(), 401, "{path}");
    }
    let url = format!("{}/{}/sync/docs/capabilities?dbId=notes", t.url, t.ben().tenant().id());
    let can = agent.get(&url).header("authorization", format!("Bearer {token}")).call().unwrap().body_mut().read_to_string().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&can).unwrap()["capabilities"]["supportsFetchKeys"], json!(true));
}

#[test]
fn only_a_good_certificate_counts() {
    let t = Team::new("fetch-certificate", Storage::Encrypted);
    let (who, id) = (&who_is(&t.phone(), "ben-pass"), t.ben().tenant().id());
    let key = FetchKey::of(who, id, DAY, None).unwrap();
    let as_key = key.identity().unwrap();
    assert!(FetchKey::of(who, id, MAX_LIFETIME_MS + 1, None).is_err() && FetchKey::of(who, id, 0, None).is_err());
    let of = |who: &Identity, tenant: &str| {
        serde_json::to_value(FetchKey::of(who, tenant, DAY, Some(key.clone())).unwrap().certificate).unwrap()
    };
    let stranger = PrivateUserId::create("cn=eve", "pass").unwrap();
    let now = mindoodb_core::now_ms();
    let with = |more: Value| {
        let mut c = of(who, id);
        c.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        c
    };
    let cases = [
        (json!({}), "malformed"),
        (json!("text"), "malformed"),
        (with(json!({ "version": 2 })), "malformed"),
        (with(json!({ "expiresAt": now + DAY + 60_000 })), "did not sign"),
        (of(who, "other"), "another tenant"),
        (with(json!({ "encryptionPublicKey": stranger.user_encryption_key_pair.public_key })), "did not sign"),
        (with(json!({ "deviceSigningPublicKey": t.anna.tenant().user().user_signing_public_key })), "did not sign"),
        (of(&as_key, id), "a key of its own"),
        (of(&stranger.unlock("pass").unwrap(), id), "no access"),
        (with(json!({ "issuedAt": now - 2 * DAY, "expiresAt": now - 1 })), "expired"),
        (with(json!({ "issuedAt": now + DAY, "expiresAt": now + 2 * DAY })), "not valid yet"),
        (with(json!({ "expiresAt": now + 91 * DAY })), "too long"),
    ];
    for (certificate, why) in cases {
        let (status, r) = t.post("auth/challenge", "", &json!({ "fetchKey": certificate }));
        assert_eq!((status, r["type"].as_str()), (403, Some("USER_REVOKED")), "{why} {r}");
        assert!(r["error"].as_str().unwrap().contains(why), "{why}: {r}");
    }
    // Everybody may know the certificate.
    assert_eq!(t.sign_in(&key, who).unwrap_err().0, 401);
    // The token ends with it.
    let short = FetchKey::of(who, id, 2500, Some(key.clone())).unwrap();
    let token = t.sign_in(&short, &as_key).unwrap();
    let scan = || t.post("sync/docs/scanEntriesSince", &token, &json!({ "dbId": "notes", "limit": 1 })).0;
    assert_eq!(scan(), 200);
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(scan(), 401);
}

#[test]
fn it_ends_with_the_device() {
    for wipe in [false, true] {
        let t = Team::new("fetch-ends", Storage::Encrypted);
        let key = t.ben().fetch_key(None).unwrap();
        t.fetch(&key).unwrap();
        let parsed = FetchKey::from_json(&key).unwrap();
        let token = t.sign_in(&parsed, &parsed.identity().unwrap()).unwrap();
        let scan = || t.post("sync/docs/scanEntriesSince", &token, &json!({ "dbId": "notes", "limit": 1 })).0;
        assert_eq!(scan(), 200);
        t.anna.remove_member("Ben/Team", None, wipe).unwrap();
        t.anna.sync(&[]).unwrap();
        assert_eq!(scan(), 401);
        let e = t.fetch(&key).unwrap_err();
        assert_eq!(kind(&e), ErrorKind::NotMember, "{e:#}");
        assert!(App::is_in(&t.phone()));
    }
}

#[test]
fn a_certificate_from_typescript() {
    let key = FetchKey::from_json(include_str!("../../core/tests/fetch_key.json")).unwrap();
    let c = &key.certificate;
    assert_eq!(c.refusal(&c.tenant_id, c.issued_at), None);
    assert_eq!(c.refusal(&c.tenant_id, c.expires_at), Some("the fetch key has expired"));
    assert_eq!(key.identity().unwrap().signing_public_pem, c.signing_public_key);
    assert_eq!(FetchKey::from_json(&key.to_json().unwrap()).unwrap().certificate, *c);
    let mut other = c.clone();
    other.issued_at += 1;
    assert_eq!(other.refusal(&c.tenant_id, c.issued_at), Some("the device did not sign this fetch key"));
}

#[test]
fn an_older_server_is_told_apart() {
    let t = Team::new("fetch-older", Storage::Encrypted);
    let key = FetchKey::from_json(&t.ben().fetch_key(None).unwrap()).unwrap();
    // It looks for the key in the directory.
    let (status, r) = t.post("auth/challenge", "", &json!({ "signingPublicKey": key.certificate.signing_public_key }));
    assert_eq!((status, r["type"].as_str()), (404, Some("USER_NOT_FOUND")));
}
