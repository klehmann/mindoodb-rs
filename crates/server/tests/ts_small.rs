//! Time stamps and compression, and two people on a new server from the first tenant to
//! the last change. Ported from TimestampProxy, CompressionMiddleware, JoinNewUserServer,
//! JoinSecondDeviceServer and DemoServerTwoUserSync.
use axum::response::IntoResponse;
use mdb_server::compress::choose;
use mdb_server::timestamps::{providers, stamp, NoStamp, Provider, MAX_QUERY, PATIENCE};
use mdb_server::{http, hub::Hub};
use mindoodb_core::crypto::{b64, challenge_bytes};
use mindoodb_core::join::{discover, Approval, Delivery, NewTenant};
use mindoodb_core::keys::{DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::lock::Mutex;
use mindoodb_core::server_admin::{AdminRefused, ServerAdmin};
use mindoodb_core::transfer::Class;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{HttpClient, Identity, Tenant};
use serde_json::{json, Value};
use std::io::Read;
use std::sync::Arc;
use tower::ServiceExt;

#[path = "../../core/tests/common/mod.rs"]
mod common;
use common::*;
#[path = "../../core/tests/common/crew.rs"]
mod crew;
use crew::UD;

/// Runs a service until it is dropped.
struct Service {
    url: String,
    rt: tokio::runtime::Runtime,
}
impl Service {
    fn new(app: axum::Router) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        rt.spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { url, rt }
    }
}
fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).build().into()
}

// ts: TimestampProxy › returns nothing when unset, so the proxy is opt-in
// ts: TimestampProxy › resolves built-in ids
// ts: TimestampProxy › accepts custom id=url entries with trust flags
// ts: TimestampProxy › allows http, because every qualified TSA we can use is http-only
// ts: TimestampProxy › rejects internal target %s (SSRF)
// ts: TimestampProxy › permits internal targets only when insecure URLs are explicitly allowed
// ts: TimestampProxy › ignores malformed entry %s
// ts: TimestampProxy › ignores duplicates, keeping the first
// ts: TimestampProxy › never advertises the upstream URL
#[test]
fn which_services_there_are() {
    let read = |text: &str| providers(text, false);
    assert!(read("").is_empty() && read("  , ,").is_empty());
    let all = read("aimoda,OpenTSA");
    assert_eq!(all.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(), ["aimoda", "opentsa"]);
    assert_eq!(all[0].url, "https://rfc3161.ai.moda");
    let v = json!(all[0]);
    assert_eq!(v, json!({ "id": "aimoda", "name": "ai.moda RFC 3161 proxy", "qualified": false, "rootInPublicTrustStores": true }));

    let own = Provider {
        id: "belgium".into(),
        name: "belgium".into(),
        url: "http://tsa.belgium.be/connect".into(),
        qualified: true,
        root_in_public_trust_stores: true,
    };
    assert_eq!(read("belgium=http://tsa.belgium.be/connect!+"), [own]);
    assert_eq!(read("plain=http://tsa.example.com/tsr").len(), 1);
    for internal in ["http://127.0.0.1:8080/tsr", "http://169.254.169.254/latest", "http://localhost/tsr", "http://10.1.2.3/tsr"] {
        assert!(read(&format!("x={internal}")).is_empty(), "{internal}");
    }
    assert_eq!(providers("dev=http://127.0.0.1:318/tsr", true).len(), 1);
    for bad in
        ["ftp=ftp://tsa.example.com", "bad id=https://tsa.example.com", "UNKNOWN", "=https://tsa.example.com", "-x=https://a.example"]
    {
        assert!(read(bad).is_empty(), "{bad}");
    }
    let all = read("aimoda,aimoda=https://evil.example.com");
    assert_eq!((all.len(), all[0].url.as_str()), (1, "https://rfc3161.ai.moda"));
}

fn der(len: usize) -> Vec<u8> {
    let mut b = vec![7; len];
    b[..2].copy_from_slice(&[0x30, len as u8 - 2]);
    b
}
/// Services under `/<status or kind of answer>`, and what they were asked.
fn stampers() -> (Service, Arc<Mutex<Vec<String>>>) {
    let asked: Arc<Mutex<Vec<String>>> = Default::default();
    let log = asked.clone();
    let answer = move |method: axum::http::Method, uri: axum::http::Uri, headers: axum::http::HeaderMap| {
        let log = log.clone();
        async move {
            let kind = |name: &str| headers.get(name).map(|v| v.to_str().unwrap().to_string()).unwrap_or_default();
            let line = format!("{method} {} {} {}", uri.path(), kind("content-type"), kind("accept"));
            log.lock().unwrap().push(line);
            let (path, reply) =
                (uri.path().to_string(), |b: Vec<u8>| ([("content-type", "application/timestamp-reply")], b).into_response());
            match path.as_str() {
                "/good" => reply(der(32)),
                "/plain" => ([("content-type", "application/octet-stream")], der(64)).into_response(),
                "/portal" => axum::response::Html("<html>login</html>").into_response(),
                "/pretends" => ([("content-type", "text/html")], der(32)).into_response(),
                "/empty" => reply(vec![]),
                "/huge" => reply([der(64), vec![0; 1 << 20]].concat()),
                "/away" => (axum::http::StatusCode::FOUND, [("location", "/good")]).into_response(),
                "/slow" => {
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                    reply(der(32))
                }
                p => axum::http::StatusCode::from_u16(p[1..].parse().unwrap()).unwrap().into_response(),
            }
        }
    };
    (Service::new(axum::Router::new().fallback(answer)), asked)
}

// ts: TimestampProxy › forwards the request and returns the DER answer
// ts: TimestampProxy › honours a preferred provider
// ts: TimestampProxy › rejects a provider id that is not configured
// ts: TimestampProxy › fails over to the next provider and records why
// ts: TimestampProxy › reports 502 with per-provider detail when all fail
// ts: TimestampProxy › rejects an answer that is not DER, such as a captive-portal page
// ts: TimestampProxy › rejects an oversized response before buffering it
// ts: TimestampProxy › rejects an oversized or non-DER request without contacting anyone
// ts: TimestampProxy › reports 503 when no provider is configured
#[test]
fn asking_for_a_time_stamp() {
    let (s, asked) = stampers();
    let log = || std::mem::take(&mut *asked.lock().unwrap());
    let all = |kinds: &[&str]| kinds.iter().map(|k| format!("p{k}={}/{k}", s.url)).collect::<Vec<_>>().join(",");
    let all = |kinds: &[&str]| providers(&all(kinds), true);
    let ask = |kinds: &[&str], first: Option<&str>| stamp(&all(kinds), first, &der(8), PATIENCE);
    let status = |r: Result<_, NoStamp>| r.map(|_: mdb_server::timestamps::Stamp| ()).unwrap_err().status;

    let got = ask(&["good", "plain"], None).unwrap();
    assert_eq!((got.by.as_str(), got.answer), ("pgood", der(32)));
    assert_eq!(log(), ["POST /good application/timestamp-query application/timestamp-reply"]);
    let got = ask(&["good", "plain"], Some("pplain")).unwrap();
    assert_eq!((got.by.as_str(), log().len()), ("pplain", 1));
    assert_eq!(status(ask(&["good"], Some("https://evil.example.com"))), 400);

    let got = ask(&["503", "good"], None).unwrap();
    assert_eq!(got.by, "pgood");
    let first = &got.attempts[0];
    assert_eq!((first.id.as_str(), first.status, first.error.as_deref()), ("p503", Some(503), Some("HTTP 503")));
    log();
    let bad = ["500", "portal", "pretends", "empty", "huge", "away"];
    let e = ask(&bad, None).unwrap_err();
    assert_eq!((e.status, e.attempts.len(), log().len()), (502, bad.len(), bad.len()));
    assert!(e.attempts.iter().all(|a| a.error.is_some()), "{e:?}");
    let slow = stamp(&all(&["slow", "good"]), None, &der(8), std::time::Duration::from_millis(300)).unwrap();
    assert_eq!((slow.by.as_str(), slow.attempts[0].status), ("pgood", None));

    log();
    let query = |q: &[u8]| status(stamp(&all(&["good"]), None, q, PATIENCE));
    assert_eq!((query(&vec![0x30; MAX_QUERY + 1]), query(&[1, 2]), query(&[])), (413, 400, 400));
    assert_eq!(status(ask(&[], None)), 503);
    assert!(log().is_empty());
}

// ts: CompressionMiddleware › respects an explicit q=0 opt-out
#[test]
fn how_to_compress() {
    let cases = [
        ("br, gzip", Some("br")),
        ("GZIP, br;q=0", Some("gzip")),
        ("br;q=0, gzip;q=0", None),
        ("gzip;q=0.5", Some("gzip")),
        ("deflate", None),
        ("bread", None),
        ("", None),
    ];
    for (accept, how) in cases {
        assert_eq!(choose(accept), how, "{accept}");
    }
}

/// A server on which `capabilities` says who may do what.
struct Demo {
    dir: Dir,
    server: Arc<http::Server>,
    s: Service,
}
impl Demo {
    fn new(capabilities: Value, options: http::Options) -> Self {
        let dir = Dir::new("demo");
        std::fs::create_dir_all(&dir.0).unwrap();
        std::fs::write(dir.0.join("server.identity.json"), json!(people().other).to_string()).unwrap();
        std::fs::write(dir.0.join("config.json"), json!({ "capabilities": capabilities }).to_string()).unwrap();
        let server = Arc::new(http::Server::new(Hub::open(&dir.0, PW).unwrap(), options).unwrap());
        let s = Service::new(http::router(server.clone()));
        Self { dir, server, s }
    }
    /// Everybody may bring a tenant.
    fn open() -> Self {
        Self::new(json!({ "POST:/system/tenants/*": [{ "username": "*", "publicsignkey": "*" }] }), Default::default())
    }
    fn admin(&self) -> ServerAdmin {
        ServerAdmin::new(&self.s.url, &people().admin_key)
    }
    fn at(&self, t: &Tenant, who: &Identity, db: &str) -> HttpClient {
        HttpClient::login(&self.s.url, t.id(), db, who).unwrap()
    }
    fn token(&self, t: &Tenant, who: &Identity) -> String {
        let ask = |what: &str, body: Value| -> Value {
            let r = agent().post(format!("{}/{}/auth/{what}", self.s.url, t.id())).header("content-type", "application/json");
            serde_json::from_slice(&r.send(body.to_string()).unwrap().body_mut().read_to_vec().unwrap()).unwrap()
        };
        let v = ask("challenge", json!({ "username": who.username, "signingPublicKey": who.signing_public_pem }));
        let c = v["challenge"].as_str().unwrap_or_else(|| panic!("{v}"));
        let signature = b64(&who.sign(&challenge_bytes(c).unwrap()));
        ask("authenticate", json!({ "challenge": c, "signature": signature }))["token"].as_str().unwrap().into()
    }
    fn push(&self, t: &Tenant, who: &Identity, db: &str) {
        let out = t.open_db(db).unwrap().push_to(&self.at(t, who, db), &Default::default()).unwrap();
        assert_eq!(out.rejected, []);
    }
    fn push_directory(&self, t: &Tenant, who: &Identity) {
        self.push(t, &people().admin_key, "directory");
        self.push(t, who, UD);
    }
    fn pull(&self, t: &Tenant, who: &Identity, db: &str) {
        t.open_db(db).unwrap().pull_from(&self.at(t, who, db), &Default::default()).unwrap();
    }
    fn find(&self, who: &Identity, tenant: &str) -> Option<Delivery> {
        self.server.devices.index.settle();
        discover(&self.s.url, who).unwrap().into_iter().find(|d| d.tenant_id == tenant)
    }
}
/// Karsten makes a tenant. Also returns his keys.
fn founded(id: &str) -> (Tenant, Identity) {
    let user = PrivateUserId { username: "cn=karsten/o=demo".into(), ..crew::identity(0) };
    let new = NewTenant {
        id,
        label: None,
        admin: &people().admin,
        admin_password: PW,
        user: &user,
        password: PW,
        keys: user.new_key_bag(PW).unwrap(),
        at: None.into(),
        admin_adds_devices: false,
        accept_old_entries: false,
    };
    let t = Tenant::create(new).unwrap();
    t.note_user_directory_fetched();
    assert_eq!(t.reconcile_user_keys(true).unwrap().state, mindoodb_core::person::State::Approved);
    let key = t.private_user(PW).unwrap().unlock(PW).unwrap();
    (t, key)
}
fn user_keys(t: &Tenant) -> Vec<String> {
    let ids = t.open_db(UD).unwrap().doc_ids(&[]).unwrap();
    ids.into_iter().filter(|id| id.starts_with("userkey_")).collect()
}

// ts: CompressionMiddleware › compresses large JSON with brotli when the client accepts br
// ts: CompressionMiddleware › falls back to gzip when the client only accepts gzip
// ts: CompressionMiddleware › sends plain JSON when the client does not accept compression
// ts: CompressionMiddleware › leaves small bodies uncompressed even when the client accepts br
#[test]
fn smaller_answers() {
    let demo = Demo::open();
    let (t, me) = founded("packed");
    t.publish_to_server(&demo.admin(), &people().admin.to_public(), None).unwrap();
    demo.push_directory(&t, &me);
    let token = demo.token(&t, &me);
    // Not over the net: that client would unpack them itself.
    let app = http::router(demo.server.clone());
    let ask = |path: &str, accept: &str| {
        let r = axum::http::Request::post(format!("/packed/sync/docs/{path}")).header("authorization", format!("Bearer {token}"));
        let body = json!({ "dbId": "directory", "haveIds": [] }).to_string();
        let r = r.header("accept-encoding", accept).header("content-type", "application/json").body(axum::body::Body::from(body)).unwrap();
        demo.s.rt.block_on(async {
            let (head, body) = app.clone().oneshot(r).await.unwrap().into_parts();
            assert_eq!(head.status, 200);
            let header = |n: &str| head.headers.get(n).map(|v| v.to_str().unwrap().to_string());
            let (how, vary) = (header("content-encoding"), header("vary").unwrap());
            assert!(vary.contains("Accept-Encoding") && vary.contains("Origin"));
            (how, axum::body::to_bytes(body, usize::MAX).await.unwrap().to_vec())
        })
    };
    let (how, plain) = ask("findNewEntries", "identity");
    assert_eq!(how, None);
    let entries: Value = serde_json::from_slice(&plain).unwrap();
    assert!(entries["entries"].as_array().unwrap().len() > 2);

    let (how, packed) = ask("findNewEntries", "br, gzip");
    let mut unpacked = vec![];
    brotli::Decompressor::new(&packed[..], 4096).read_to_end(&mut unpacked).unwrap();
    assert_eq!((how.as_deref(), &unpacked), (Some("br"), &plain));
    assert!(packed.len() < plain.len());
    let (how, packed) = ask("findNewEntries", "gzip");
    let mut unpacked = vec![];
    flate2::read::GzDecoder::new(&packed[..]).read_to_end(&mut unpacked).unwrap();
    assert_eq!((how.as_deref(), &unpacked), (Some("gzip"), &plain));
    assert_eq!(ask("findNewEntries", "br;q=0, gzip;q=0"), (None, plain));
    assert_eq!(ask("getStoreHead", "br, gzip").0, None);
}

/// The route: for members only, and not too often.
#[test]
fn members_get_time_stamps() {
    let (tsa, asked) = stampers();
    let stamps = providers(&format!("good={}/good,bad={}/500", tsa.url, tsa.url), true);
    let rules = json!({ "POST:/system/tenants/*": [{ "username": "*", "publicsignkey": "*" }] });
    let demo = Demo::new(rules, http::Options { stamps, ..Default::default() });
    let (t, me) = founded("stamped");
    t.publish_to_server(&demo.admin(), &people().admin.to_public(), None).unwrap();
    demo.push_directory(&t, &me);
    let info = demo.admin().info().unwrap();
    assert_eq!((&info["timestamping"]["enabled"], info["timestamping"]["providers"].as_array().unwrap().len()), (&json!(true), 2));
    assert!(!info.to_string().contains(&tsa.url));

    let token = demo.token(&t, &me);
    let ask = |query: &str, token: &str, kind: &str, body: &[u8]| {
        let r = agent().post(format!("{}/stamped/timestamps/rfc3161{query}", demo.s.url)).header("content-type", kind);
        let mut a = r.header("authorization", format!("Bearer {token}")).send(body).unwrap();
        let by = a.headers().get("x-mindoodb-tsa-provider").map(|v| v.to_str().unwrap().to_string());
        (a.status().as_u16(), by, a.body_mut().read_to_vec().unwrap())
    };
    let tsq = "application/timestamp-query";
    assert_eq!(ask("", "nonsense", tsq, &der(8)).0, 401);
    assert_eq!(ask("", &token, tsq, &der(8)), (200, Some("good".into()), der(32)));
    assert_eq!(ask("?provider=BAD", &token, tsq, &der(8)).1.as_deref(), Some("good"), "the other one helps out");
    assert_eq!(asked.lock().unwrap().len(), 3);
    assert_eq!(ask("?provider=other", &token, tsq, &der(8)).0, 400);
    assert_eq!(ask("", &token, "application/json", &der(8)).0, 415);
    assert_eq!(ask("", &token, tsq, &vec![0x30; MAX_QUERY + 1]).0, 413);
    let mut last = 0;
    for _ in 0..6 {
        last = ask("", &token, tsq, &[1]).0;
    }
    assert_eq!(last, 429);
}

// ts: JoinNewUserServer › the admin-published User-Key document reaches the joining person
#[test]
fn a_new_person_gets_their_key() {
    let demo = Demo::open();
    let (t, me) = founded("joinnew");
    t.publish_to_server(&demo.admin(), &people().admin.to_public(), None).unwrap();
    demo.push_directory(&t, &me);
    let founders = user_keys(&t);
    assert_eq!(founders.len(), 1);

    let jane = PrivateUserId { username: "cn=jane/o=demo".into(), ..crew::identity(1) };
    let request = jane.join_request(Some("Jane Laptop"));
    let approval = Approval { admin_username: Some(&people().admin.username), label: Some("Jane Laptop"), ..Default::default() };
    let answer = t.approve_join(&people().admin_key, &request, &approval).unwrap();
    assert_eq!(answer.username.as_deref(), Some("cn=jane/o=demo"));
    let after = user_keys(&t);
    assert_eq!(after.len(), 2);
    let hers = after.into_iter().find(|id| !founders.contains(id)).unwrap();
    demo.push_directory(&t, &me);

    let key = jane.unlock(PW).unwrap();
    let d = demo.find(&key, "joinnew").unwrap();
    let (joined, welcome) = Tenant::enter(&demo.s.url, &d, &jane, PW, jane.new_key_bag(PW).unwrap(), None).unwrap();
    assert_eq!(welcome.unwrap().admin_username.as_deref(), Some(people().admin.username.as_str()));
    assert_eq!(joined.user().username, "cn=jane/o=demo");
    assert!(user_keys(&joined).contains(&hers));
    let state = joined.enrollment().unwrap();
    assert_eq!((state.state, state.pending), (mindoodb_core::person::State::Approved, false));
    for id in [PUBLIC_INFOS_KEY, DEFAULT_KEY] {
        assert!(joined.keys().get("joinnew", id).is_some());
    }
}

// ts: JoinSecondDeviceServer › Device 2 joins as Device 1's second device, then discovers and unwraps default
#[test]
fn a_second_device_arrives() {
    let demo = Demo::open();
    let (t, me) = founded("join2");
    let doc = t.open_db("main").unwrap().create(None, &[("title", json!("from-device-1"))]).unwrap().id;
    t.publish_to_server(&demo.admin(), &people().admin.to_public(), None).unwrap();
    demo.push_directory(&t, &me);
    demo.push(&t, &me, "main");

    // It does not know yet whose it will be.
    let device = PrivateUserId { username: String::new(), ..crew::identity(2) };
    let request = device.join_request(Some("Edge2"));
    assert_eq!((json!(request)["v"].clone(), request.username.as_deref()), (json!(2), None));
    let approval =
        Approval { username: Some("cn=karsten/o=demo"), label: Some("Edge2"), server_url: Some(&demo.s.url), ..Default::default() };
    let answer = t.approve_join(&people().admin_key, &request, &approval).unwrap();
    assert_eq!(answer.username.as_deref(), Some("cn=karsten/o=demo"));
    assert!(json!(answer).to_string().contains(PUBLIC_INFOS_KEY));
    demo.push_directory(&t, &me);
    crew::settle(&t);
    assert!(t.pending_user_key_devices().unwrap().is_empty());

    let key = device.unlock(PW).unwrap();
    let d = demo.find(&key, "join2").unwrap();
    assert!(!d.wrapped_public_infos_key.is_empty() && d.wrapped_join_response.is_some());
    let (joined, _) = Tenant::enter(&demo.s.url, &d, &device, PW, device.new_key_bag(PW).unwrap(), None).unwrap();
    assert_eq!(joined.user().username, "cn=karsten/o=demo");
    assert!(joined.keys().get("join2", DEFAULT_KEY).is_some());
    let key = joined.private_user(PW).unwrap().unlock(PW).unwrap();
    demo.pull(&joined, &key, "main");
    assert_eq!(joined.open_db("main").unwrap().get(&doc).unwrap().get("title").unwrap(), Some(json!("from-device-1")));
}

/// Every document as a client sees it.
fn all(t: &Tenant) -> Vec<Value> {
    let db = t.open_db("notes").unwrap();
    let mut ids = db.doc_ids(&[]).unwrap();
    ids.sort();
    let bare = |id: String| {
        let mut v = db.get(&id).unwrap().to_json().unwrap();
        v["id"] = json!(id);
        v
    };
    ids.into_iter().map(bare).collect()
}

// ts: DemoServerTwoUserSync › Jane joins Karsten's tenant, they exchange edits and concurrent edits merge
#[test]
fn two_people_on_a_demo_server() {
    let (demo, locked) = (Demo::open(), Demo::new(json!({}), Default::default()));
    let (karsten, his) = founded("demo");
    let notes = karsten.open_db("notes").unwrap();
    let make = |title: &str| notes.create(None, &[("title", json!(title)), ("tags", json!(["start"]))]).unwrap().id;
    let (shopping, plan) = (make("Einkaufsliste"), make("Projektplan"));

    // Without a rule for it nobody can bring a tenant, and never without signing in.
    let root = people().admin.to_public();
    let e = karsten.publish_to_server(&locked.admin(), &root, None).unwrap_err();
    assert!([403, 404].contains(&e.downcast_ref::<AdminRefused>().unwrap().status));
    assert_eq!(agent().post(format!("{}/system/tenants/demo", demo.s.url)).send_empty().unwrap().status(), 401);
    assert!(karsten.publish_to_server(&demo.admin(), &root, None).unwrap());
    demo.push_directory(&karsten, &his);
    demo.push(&karsten, &his, "notes");

    let jane = PrivateUserId { username: "cn=jane/o=demo".into(), ..crew::identity(1) };
    let hers = jane.unlock(PW).unwrap();
    assert!(demo.find(&hers, "demo").is_none());
    assert!(HttpClient::login(&demo.s.url, "demo", "notes", &hers).is_err());
    let approval = Approval { label: Some("Jane Laptop"), server_url: Some(&demo.s.url), ..Default::default() };
    karsten.approve_join(&people().admin_key, &jane.join_request(None), &approval).unwrap();
    demo.push_directory(&karsten, &his);
    let d = demo.find(&hers, "demo").unwrap();
    let (jane, _) = Tenant::enter(&demo.s.url, &d, &jane, PW, jane.new_key_bag(PW).unwrap(), None).unwrap();
    demo.pull(&jane, &hers, "notes");
    assert_eq!((all(&jane), all(&jane).len()), (all(&karsten), 2));

    let hn = jane.open_db("notes").unwrap();
    hn.edit(&mut hn.get(&shopping).unwrap(), |d| d.set("items", json!(["Milch", "Brot"]))).unwrap();
    demo.push(&jane, &hers, "notes");
    demo.pull(&karsten, &his, "notes");
    let got = notes.get(&shopping).unwrap();
    assert_eq!((got.get("items").unwrap(), got.get("tags").unwrap()), (Some(json!(["Milch", "Brot"])), Some(json!(["start"]))));

    // Both change the same document while they are offline.
    let change = |db: &mindoodb_core::db::Db, v: Value| {
        let patch: mindoodb_core::edit::JsonPatch = serde_json::from_value(v).unwrap();
        db.update(&mut db.get(&plan).unwrap(), patch).unwrap();
    };
    let atomic = |s: &str| json!({ "path": ["priority"], "value": { "$mindoo": "atomic", "value": s } });
    let end = "Projektplan".len();
    change(
        &notes,
        json!({ "set": [{ "path": ["status"], "value": "in Arbeit" }, atomic("hoch")],
        "textSplice": [{ "path": ["title"], "index": end, "deleteCount": 0, "insert": " 2027" }],
        "listInsert": [{ "path": ["tags"], "index": 1, "values": ["karsten"] }] }),
    );
    change(
        &hn,
        json!({ "set": [{ "path": ["owner"], "value": "Jane" }, atomic("niedrig")],
        "textSplice": [{ "path": ["title"], "index": 0, "deleteCount": 0, "insert": "Neuer " }],
        "listInsert": [{ "path": ["tags"], "index": 1, "values": ["jane"] }] }),
    );
    demo.push(&karsten, &his, "notes");
    demo.push(&jane, &hers, "notes");
    demo.pull(&karsten, &his, "notes");
    demo.pull(&jane, &hers, "notes");
    let merged = all(&karsten);
    assert_eq!(all(&jane), merged);
    let p = merged.iter().find(|v| v["id"] == json!(plan)).unwrap();
    assert_eq!([&p["status"], &p["owner"], &p["title"], &p["tags"][0]], ["in Arbeit", "Jane", "Neuer Projektplan 2027", "start"]);
    let mut tags: Vec<&str> = p["tags"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    tags.sort();
    assert_eq!(tags, ["jane", "karsten", "start"]);
    assert!(["hoch", "niedrig"].contains(&p["priority"].as_str().unwrap()));

    // The server says when it got each entry, and both trust it.
    let server = &people().other.user_signing_key_pair.public_key;
    for t in [&karsten, &jane] {
        assert!(t.directory().unwrap().is_witness_at(server, i64::MAX));
    }
    for id in [&shopping, &plan] {
        let metas = notes.store().doc_metas(id).unwrap();
        assert!(!metas.is_empty() && metas.iter().all(|m| m.received_by_public_key.as_ref() == Some(server)));
    }
    assert!(notes.get(&plan).unwrap().is_witnessed());
    let admin = &people().admin_key;
    karsten.set_policy(admin, None, &[("disableAllAccessChecksAndPolicies", json!(false))]).unwrap();
    demo.push(&karsten, admin, "directory");
    demo.pull(&jane, &hers, "directory");
    assert_eq!((&all(&karsten), &all(&jane)), (&merged, &merged));

    // From now on the notes may only be read. Karsten changed one while he was offline.
    notes.edit(&mut notes.get(&shopping).unwrap(), |d| d.set("items", json!(["Milch", "Brot", "Butter"]))).unwrap();
    let no = ["denyDocCreate", "denyDocChange", "denyDocDelete", "denyDocUndelete"].map(|f| (f, json!(true)));
    karsten.set_policy(admin, Some("notes"), &no).unwrap();
    demo.push(&karsten, admin, "directory");
    demo.pull(&jane, &hers, "directory");
    let hn = jane.open_db("notes").unwrap();
    assert!(hn.edit(&mut hn.get(&plan).unwrap(), |d| d.set("owner", "x")).is_err());
    assert!(hn.create(None, &[]).is_err() && hn.delete(&plan).is_err());

    let to = demo.at(&karsten, &his, "notes");
    let out = karsten.open_db("notes").unwrap().push_to(&to, &Default::default()).unwrap();
    assert!(!out.rejected.is_empty() && out.rejected.iter().all(|r| r.class == Class::Policy), "{:?}", out.rejected);
    demo.pull(&jane, &hers, "notes");
    assert_eq!(all(&jane), merged);
    // His device does not keep a version of its own, nor offer it again.
    assert_eq!(all(&karsten), merged);
    let notes = karsten.open_db("notes").unwrap();
    assert_eq!(notes.push_to(&to, &Default::default()).unwrap().rejected, []);
    assert!(notes.edit(&mut notes.get(&plan).unwrap(), |d| d.set("owner", "y")).is_err());
    drop(demo.dir);
}

// ts: DemoServerTwoUserSync › without the server as trusted witness, its receipts are quarantined once access control is on
#[test]
fn a_server_nobody_trusts() {
    let demo = Demo::open();
    let (t, me) = founded("demo-nw");
    let key = t.keys().get("demo-nw", PUBLIC_INFOS_KEY).unwrap().to_vec();
    let root = people().admin.to_public();
    demo.admin().register_tenant("demo-nw", &mindoodb_core::server_admin::NewTenant { admin: &root, public_infos_key: &key }).unwrap();
    demo.push_directory(&t, &me);
    let notes = t.open_db("notes").unwrap();
    let id = notes.create(None, &[("title", json!("stamped"))]).unwrap().id;
    demo.push(&t, &me, "notes");
    assert!(notes.store().doc_metas(&id).unwrap().iter().all(|m| m.received_by_public_key.is_some()));
    assert_eq!(notes.get(&id).unwrap().get("title").unwrap(), Some(json!("stamped")));
    t.set_policy(&people().admin_key, None, &[("disableAllAccessChecksAndPolicies", json!(false))]).unwrap();
    assert!(notes.find(&id).unwrap().is_none());
    // Trust begins when it is given.
    t.trust_witness(&people().admin_key, &people().other.user_signing_key_pair.public_key, Some(&demo.s.url)).unwrap();
    assert!(notes.find(&id).unwrap().is_none());
}
