//! The server over HTTP, on a data directory as the Node server keeps it. Ported
//! from ExampleServer, MindooDBServer, NetworkSync, CorsOrigins, BinaryEntryFraming.
use axum::body::{to_bytes, Body};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::Router;
use mdb_server::{http, hub::Hub};
use mindoodb_core::crypto::{aes_open, b64, challenge_bytes, unb64};
use mindoodb_core::doc::Document;
use mindoodb_core::framing::{Message, GET_FORMAT, PUT_FORMAT};
use mindoodb_core::keys::{KeyBag, WrappingKey, DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::lock::Mutex;
use mindoodb_core::tenant::Kind;
use mindoodb_core::{Entry, HttpClient, Identity, Store, Tenant};
use serde_json::{json, Value};
use std::future::IntoFuture;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use tokio::runtime::Runtime;
use tokio_stream::StreamExt;
use tower::ServiceExt;

#[path = "../../core/tests/common/mod.rs"]
mod common;
use common::*;

fn rt() -> &'static Runtime {
    static R: OnceLock<Runtime> = OnceLock::new();
    R.get_or_init(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap())
}

/// A server whose only tenant has one user. The server is `people().other`.
struct Lab {
    dir: PathBuf,
    app: Router,
    server: Arc<http::Server>,
    client: Tenant,
}
impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
impl Lab {
    /// `synced`: the administrator has sent the directory to the server.
    fn new(synced: bool) -> Self {
        let dir = std::env::temp_dir().join(format!("mdb-http-{}", mindoodb_core::ids::uuid_v4()));
        let p = people();
        std::fs::create_dir_all(dir.join(T)).unwrap();
        let write = |name: &str, v: Value| std::fs::write(dir.join(name), v.to_string()).unwrap();
        write("server.identity.json", serde_json::to_value(&p.other).unwrap());
        write("trusted-servers.json", json!([]));
        let admin = p.admin.to_public();
        write(
            &format!("{T}/config.json"),
            json!({ "adminUsername": admin.username, "adminSigningPublicKey": admin.user_signing_public_key,
                    "adminEncryptionPublicKey": admin.user_encryption_public_key, "defaultStoreType": "sqlite", "users": [] }),
        );
        let mut keys = KeyBag::new(WrappingKey::derive(&p.other.user_encryption_key_pair.private_key, PW).unwrap());
        keys.set(T, PUBLIC_INFOS_KEY, vec![2; 32], None).unwrap();
        std::fs::write(dir.join("server.keybag"), keys.save().unwrap()).unwrap();
        let server = Arc::new(http::Server::new(Hub::open(&dir, PW).unwrap(), Default::default()).unwrap());
        let lab = Self { dir, app: http::router(server.clone()), server, client: tenant() };
        if synced {
            let entries = all(&lab.client, "directory");
            let ack = lab.put(&lab.login(&p.admin_key), "directory", &entries);
            assert_eq!(ack["receipts"].as_array().unwrap().len(), entries.len(), "{ack}");
        }
        lab
    }
    fn send(&self, r: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
        rt().block_on(async {
            let r = self.app.clone().oneshot(r).await.unwrap();
            let (head, body) = r.into_parts();
            (head.status, head.headers, to_bytes(body, usize::MAX).await.unwrap().to_vec())
        })
    }
    fn call(&self, path: &str, token: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = Request::builder().uri(path).method(if body.is_some() { "POST" } else { "GET" });
        if !token.is_empty() {
            r = r.header("authorization", format!("Bearer {token}"));
        }
        let (status, _, bytes) = self.send(r.body(body.map_or(Body::empty(), |b| b.to_string().into())).unwrap());
        (status.as_u16(), serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }
    fn sync(&self, token: &str, op: &str, body: Value) -> Value {
        let (status, v) = self.call(&format!("/{T}/sync/docs/{op}"), token, Some(body));
        assert_eq!(status, 200, "{op}: {v}");
        v
    }
    fn challenge(&self, body: Value) -> (u16, Value) {
        self.call(&format!("/{T}/auth/challenge"), "", Some(body))
    }
    fn answer(&self, challenge: &Value, signature: &[u8]) -> (u16, Value) {
        self.call(&format!("/{T}/auth/authenticate"), "", Some(json!({ "challenge": challenge, "signature": b64(signature) })))
    }
    fn login(&self, who: &Identity) -> String {
        let (status, v) = self.challenge(json!({ "signingPublicKey": who.signing_public_pem }));
        assert_eq!(status, 200, "{v}");
        let c = &v["challenge"];
        let (status, v) = self.answer(c, &who.sign(&challenge_bytes(c.as_str().unwrap()).unwrap()));
        assert_eq!((status, &v["success"]), (200, &json!(true)));
        v["token"].as_str().unwrap().into()
    }
    fn put(&self, token: &str, db: &str, entries: &[Entry]) -> Value {
        let entries: Vec<Value> = entries.iter().map(as_json).collect();
        self.sync(token, "putEntries", json!({ "dbId": db, "entries": entries }))
    }
}
fn as_json(e: &Entry) -> Value {
    let mut v = serde_json::to_value(&e.meta).unwrap();
    v["encryptedData"] = json!(b64(&e.data));
    v
}
fn all(t: &Tenant, db: &str) -> Vec<Entry> {
    let store = t.store(db, Kind::Docs).unwrap();
    let store = store.lock().unwrap();
    store.get(&store.all_ids().unwrap()).unwrap()
}
fn me() -> &'static Identity {
    static ME: OnceLock<Identity> = OnceLock::new();
    ME.get_or_init(|| people().me.unlock(PW).unwrap())
}
/// One document with a change.
fn doc() -> (String, Vec<Entry>) {
    let (mut d, first) = Document::create(&bag().ring(T), me(), &[("title", json!("one"))]).unwrap();
    let second = d.change(&bag().ring(T), me(), &[("title", json!("two"))]).unwrap();
    (d.id, vec![first, second])
}
fn ids(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().map(|v| v["id"].as_str().or(v.as_str()).unwrap()).collect()
}

// ts: ExampleServer › should return health status
// ts: ExampleServer › should return security headers from helmet
// ts: ExampleServer › should return server info with name and public keys
// ts: ExampleServer › should return server info when server has an identity
// ts: ExampleServer › should return 404 for non-existent tenant
// ts: ExampleServer › should reject tenantId with path traversal (../)
// ts: ExampleServer › should reject tenantId with dots
// ts: ExampleServer › should reject tenantId with special characters
// ts: MindooDBServer › returns 413 for oversized json request bodies
// ts: MindooDBServer › exposes the configured json body limit in the well-known server info
// ts: CorsOrigins › the built-in defaults: Haven, its develop preview, the guest pages and Haven's dev servers
// ts: CorsOrigins › not set or empty: the defaults
// ts: CorsOrigins › a list replaces the defaults; none turns CORS off
// ts: CorsOrigins › the Worker answers a preflight from a default origin, not from another one
#[test]
fn before_a_login() {
    let lab = Lab::new(false);
    let page = |origin: &str, method: &str| {
        let r = Request::builder().uri("/health").method(method).header("origin", origin).body(Body::empty()).unwrap();
        let (status, h, _) = lab.send(r);
        (status.as_u16(), h.get("access-control-allow-origin").map(|v| v.to_str().unwrap().to_string()), h)
    };
    let (status, origin, h) = page("https://haven.mindoodb.com", "GET");
    assert_eq!((status, origin.as_deref()), (200, Some("https://haven.mindoodb.com")));
    assert_eq!((&h["x-content-type-options"], &h["x-frame-options"]), (&"nosniff".parse().unwrap(), &"SAMEORIGIN".parse().unwrap()));
    assert_eq!(page("https://evil.example.com", "OPTIONS").1, None);
    assert_eq!(page("https://haven-ext.mindoodb.com", "OPTIONS").2["access-control-allow-headers"], "Content-Type,Authorization");
    assert_eq!((http::origins(None).len(), http::origins(Some("  ")).len(), http::origins(Some("NONE")).len()), (6, 6, 0));
    let closed = Hub::open(&lab.dir, PW).unwrap();
    let closed = http::Server::new(closed, http::Options { origins: http::origins(Some("none")), ..Default::default() }).unwrap();
    let ask = Request::builder().uri("/x").method("OPTIONS").header("origin", "https://haven.mindoodb.com").body(Body::empty()).unwrap();
    let answer = rt().block_on(http::router(Arc::new(closed)).oneshot(ask)).unwrap();
    assert!(answer.headers().keys().all(|k| !k.as_str().starts_with("access-control")));
    assert_eq!(http::origins(Some(" https://a.example.com , ,https://b.example.com ")), ["https://a.example.com", "https://b.example.com"]);

    assert_eq!(lab.call("/health", "", None).1["status"], "ok");
    let (_, info) = lab.call("/.well-known/mindoodb-server-info", "", None);
    let server = people().other.to_public();
    assert_eq!(info["name"], json!(server.username));
    assert_eq!(info["signingPublicKey"], json!(server.user_signing_public_key));
    assert_eq!(info["encryptionPublicKey"], json!(server.user_encryption_public_key));
    assert_eq!((&info["maxJsonRequestBodyLimit"], &info["maxJsonRequestBodyBytes"]), (&json!("5mb"), &json!(5 << 20)));

    let large = vec![b'x'; 6 << 20];
    for path in ["/health".to_string(), format!("/{T}/auth/challenge")] {
        // Announced, and found out while reading.
        for announced in [true, false] {
            let mut r = Request::builder().uri(&path).method("POST");
            if announced {
                r = r.header("content-length", large.len());
            } else if path == "/health" {
                continue;
            }
            let (status, _, body) = lab.send(r.body(large.clone().into()).unwrap());
            assert_eq!(status, 413);
            assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), json!({ "error": "Request body too large" }));
        }
    }
    let at = |tenant: &str| lab.call(&format!("/{tenant}/auth/challenge"), "", Some(json!({ "username": "anyone" })));
    let (status, v) = at("nonexistent-tenant");
    assert!(status == 404 && v["error"].as_str().unwrap().contains("not found"));
    for bad in ["..test-tenant", "tenant.with.dot", "%2e%2e", "..%2f..", "admin"] {
        let (status, v) = at(bad);
        assert!(status == 400 && v["error"].as_str().unwrap().contains("Invalid"), "{bad}: {v}");
    }
    assert!([400, 404].contains(&at("../etc").0));
    let prints = |t: &str| lab.call(&format!("/.well-known/mindoodb-tenants/{t}/publicinfos-fingerprints"), "", None);
    let hash = mindoodb_core::crypto::sha256_hex(&[2; 32]);
    let (_, v) = prints(&T.to_uppercase());
    assert_eq!((&v["tenantId"], v["fingerprints"][0].as_str().unwrap().replace(':', "")), (&json!(T), hash[..16].to_string()));
    assert_eq!((prints("unknown").0, prints("a.b").0), (404, 400));
}

// ts: ExampleServer › should issue challenge for registered user
// ts: ExampleServer › should reject challenge for unknown user
// ts: ExampleServer › should authenticate with valid signature
// ts: ExampleServer › should reject authentication with invalid signature
// ts: ExampleServer › should reject sync without auth token
// ts: ExampleServer › should reject sync with invalid token
// ts: ExampleServer › should reject sync GET endpoints when dbId is missing from the url
// ts: ExampleServer › should get all IDs from empty store
// ts: ExampleServer › should find no new entries in empty store
// ts: ExampleServer › should reject dbId with path traversal in sync endpoints
// ts: ExampleServer › should reject oversized arrays in sync endpoints
// ts: ExampleServer › should allow bootstrap directory push with admin networkAuthOverride
#[test]
fn login_and_checks() {
    let lab = Lab::new(false);
    // The server knows its administrator before it knows the directory.
    let (status, v) = lab.challenge(json!({ "username": me().username }));
    assert!(status == 404 && v["type"] == "USER_NOT_FOUND" && v["error"].as_str().unwrap().contains("not found"));
    let admin = lab.login(&people().admin_key);
    lab.put(&admin, "directory", &all(&lab.client, "directory"));

    let (status, v) = lab.challenge(json!({ "username": me().username }));
    assert_eq!(status, 200);
    let (status, no) = lab.answer(&v["challenge"], &[0; 64]);
    assert_eq!((status, &no["success"], &no["error"]), (401, &json!(false), &json!("Invalid signature")));
    assert_eq!(lab.call(&format!("/{T}/auth/authenticate"), "", Some(json!({ "challenge": "x" }))).0, 400);
    for bad in [
        json!({ "username": 1 }),
        json!({ "username": "" }),
        json!({ "username": "x".repeat(257) }),
        json!({ "signingPublicKey": "x".repeat(5000) }),
    ] {
        assert_eq!(lab.challenge(bad).0, 400);
    }
    let token = lab.login(me());
    let get = |op: &str, token: &str| lab.call(&format!("/{T}/sync/docs/{op}"), token, None);
    assert_eq!(get("getAllIds?dbId=test-db", &token), (200, json!({ "ids": [] })));
    assert_eq!(lab.sync(&token, "findNewEntries", json!({ "dbId": "test-db", "haveIds": [] })), json!({ "entries": [] }));
    for bad in ["", "invalid-token"] {
        let (status, v) = get("getAllIds?dbId=test-db", bad);
        assert_eq!((status, &v["type"]), (401, &json!("INVALID_TOKEN")));
    }
    assert_eq!((get("getAllIds", &token).0, get("capabilities", &token).0, get("nothing?dbId=x", &token).0), (400, 400, 404));
    let post = |op: &str, body: Value| lab.call(&format!("/{T}/sync/docs/{op}"), &token, Some(body));
    let (status, v) = post("findNewEntries", json!({ "dbId": "../../../etc", "haveIds": [] }));
    assert!(status == 400 && v["error"].as_str().unwrap().contains("must start with"));
    let (status, v) = post("putEntries", json!({ "dbId": "test-db", "entries": vec![json!({}); 10_001] }));
    assert!(status == 400 && v["error"].as_str().unwrap().contains("at most"));
    assert_eq!(post("putEntries", json!({ "dbId": "test-db", "entries": [{}] })).0, 400);
    assert_eq!(post("findNewEntriesForDoc", json!({ "dbId": "test-db" })).0, 400);
    assert_eq!(post("nothing", json!({ "dbId": "test-db" })).0, 404);
    // Another tenant's token, or one of before a restart, is none.
    let other = Lab::new(true);
    assert_eq!(other.call(&format!("/{T}/sync/docs/getAllIds?dbId=main"), &token, None).0, 401);
    // Revoked while logged in.
    lab.client.revoke_user(&people().admin_key, &me().username, None).unwrap();
    lab.put(&admin, "directory", &all(&lab.client, "directory"));
    assert_eq!(get("getAllIds?dbId=test-db", &token).0, 401);
    let (status, v) = lab.challenge(json!({ "username": me().username }));
    assert_eq!((status, &v["type"]), (403, &json!("USER_REVOKED")));
}

// ts: NetworkSync › should find new entries from remote
// ts: NetworkSync › should find new entries excluding already known hashes
// ts: NetworkSync › should find new entries for specific document
// ts: NetworkSync › should push entries to remote
// ts: NetworkSync › should get all entry hashes from remote
// ts: NetworkSync › should scan entries via cursor from remote
// ts: NetworkSync › should scan entries via cursor in remote receipt order
// ts: NetworkSync › should get bloom summary from remote
// ts: NetworkSync › should negotiate capabilities from remote
// ts: ServerWitnessStamping › advertises serverTime and supportsAccessControlV1 when a witness signer is present
// Unlike in TypeScript a server cannot be set up without these two:
// ts: RemoteWipe › advertises supportsRemoteWipeV1 when a resolver is configured
// ts: NetworkSync › should fetch the remote store head (epoch + maxReceiptOrder)
// ts: NetworkSync › should fetch materialization plans from remote
// ts: NetworkSync › should fetch compaction status from remote when supported
// ts: NetworkSync › skips an entry with an invalid author signature and stores the rest of the batch
#[test]
fn metadata() {
    let lab = Lab::new(true);
    let token = lab.login(me());
    let ((a, mut entries), (b, more)) = (doc(), doc());
    entries.extend(more);
    let names: Vec<String> = entries.iter().map(|e| e.meta.id.clone()).collect();
    let mut bad = doc().1.remove(0);
    bad.meta.signature = b64(&[0; 64]);
    bad.meta.metadata_signature = Some(b64(&[0; 64]));
    let ack = lab.put(&token, "main", &[&entries[..], &[bad.clone()]].concat());
    assert_eq!((ids(&ack["receipts"]), &ack["success"]), (names.iter().map(String::as_str).collect(), &json!(true)));
    assert_eq!((ack["rejected"].as_array().unwrap().len(), &ack["rejected"][0]["id"]), (1, &json!(bad.meta.id)));
    assert_eq!(ack["rejected"][0]["rejectionClass"], "signature");

    let q = |op: &str, mut body: Value| {
        body["dbId"] = json!("main");
        lab.sync(&token, op, body)
    };
    assert_eq!(ids(&q("findNewEntries", json!({}))["entries"]), names);
    assert_eq!(ids(&q("findNewEntries", json!({ "haveIds": [names[0]] }))["entries"]), names[1..]);
    assert_eq!(ids(&q("findNewEntriesForDoc", json!({ "haveIds": [names[2]], "docId": b }))["entries"]), names[3..]);
    assert_eq!(ids(&q("findEntries", json!({ "type": "doc_create" }))["entries"]), [&names[0], &names[2]]);
    let early = json!({ "type": "doc_create", "creationDateUntil": entries[0].meta.created_at });
    assert!(ids(&q("findEntries", early)["entries"]).is_empty());
    let (_, v) = lab.call(&format!("/{T}/sync/docs/getAllIds?dbId=main"), &token, None);
    assert_eq!(ids(&v["ids"]), names);
    assert_eq!(ids(&q("hasEntries", json!({ "ids": ["none", names[1]] }))["ids"]), [&names[1]]);

    let head = q("getStoreHead", json!({}))["head"].clone();
    assert_eq!((&head["maxReceiptOrder"], &head["entryCount"]), (&json!(4), &json!(4)));
    let first = q("scanEntriesSince", json!({ "cursor": null, "limit": 3 }));
    assert_eq!(
        (ids(&first["entries"]), &first["hasMore"], &first["epoch"]),
        (names[..3].iter().map(String::as_str).collect(), &json!(true), &head["epoch"])
    );
    let second = q("scanEntriesSince", json!({ "cursor": first["nextCursor"], "limit": 3 }));
    assert_eq!((ids(&second["entries"]), &second["hasMore"]), (vec![names[3].as_str()], &json!(false)));
    let end = q("scanEntriesSince", json!({ "cursor": second["nextCursor"] }));
    assert_eq!((ids(&end["entries"]).len(), &end["nextCursor"]), (0, &second["nextCursor"]));
    let filtered = q("scanEntriesSince", json!({ "filters": { "docId": b, "entryTypes": ["doc_change"] } }));
    assert_eq!(ids(&filtered["entries"]), [&names[3]]);

    let bloom = &q("getIdBloomSummary", json!({}))["summary"];
    assert_eq!((&bloom["totalIds"], bloom["bitsetBase64"].is_string()), (&json!(4), true));
    assert_eq!(q("getCompactionStatus", json!({}))["status"]["enabled"], json!(false));
    let caps = lab.call(&format!("/{T}/sync/docs/capabilities?dbId=main"), &token, None).1["capabilities"].clone();
    assert!(caps["supportsAccessControlV1"] == true && caps["supportsRemoteWipeV1"] == true && caps["serverTime"].is_i64());
    assert_eq!((&caps["protocolVersion"], &caps["supportsCursorScan"]), (&json!("sync-v5"), &json!(true)));
    assert_eq!(q("getEntryMetadata", json!({ "id": names[0] }))["entry"]["docId"], json!(a));
    assert_eq!(q("getEntryMetadata", json!({ "id": "none" })), json!({ "entry": null }));
    assert_eq!(ids(&q("resolveDependencies", json!({ "startId": names[1] }))["ids"]), names[..2]);
    let missing = json!({ "dbId": "main", "startId": "none" });
    let (status, v) = lab.call(&format!("/{T}/sync/docs/resolveDependencies"), &token, Some(missing));
    assert_eq!((status, &v["type"]), (409, &json!("MISSING_DEPENDENCY")));
    let plan = &q("planDocumentMaterialization", json!({ "docId": a }))["plan"];
    assert_eq!((ids(&plan["entryIdsToApply"]), &plan["snapshotEntryId"]), (names[..2].iter().map(String::as_str).collect(), &json!(null)));
    let batch = &q("planDocumentMaterializationBatch", json!({ "docIds": [b, a] }))["plan"]["plans"];
    assert_eq!((&batch[0]["docId"], &batch[1]), (&json!(b), plan));
}

/// Not in TypeScript: answers are read and sent in parts, by their size.
#[test]
fn large_answers() {
    let lab = Lab::new(true);
    let token = lab.login(me());
    let text = || b64(&mindoodb_core::crypto::random::<300_000>());
    let entries: Vec<Entry> = (0..8).map(|_| Document::create(&bag().ring(T), me(), &[("body", json!(text()))]).unwrap().1).collect();
    for e in &entries {
        let message = Message {
            header: json!({ "format": PUT_FORMAT, "dbId": "main" }),
            entries: vec![(serde_json::to_value(&e.meta).unwrap(), e.data.clone())],
        };
        let r = Request::post(format!("/{T}/sync/docs/putEntriesBinary")).header("authorization", format!("Bearer {token}"));
        assert_eq!(lab.send(r.body(message.encode().unwrap().into()).unwrap()).0, 200);
    }
    let mut names: Vec<&str> = entries.iter().map(|e| e.meta.id.as_str()).collect();
    // What is not there is left out, at the end too.
    names.insert(3, "none");
    names.push("none");
    let bytes = |v: &Value| unb64(v.as_str().unwrap()).unwrap();
    for op in ["getEntries", "getEntriesBinary"] {
        let body = json!({ "dbId": "main", "ids": names, "sessionKeyWrap": true }).to_string();
        let r = Request::post(format!("/{T}/sync/docs/{op}")).header("authorization", format!("Bearer {token}"));
        let parts: Vec<Vec<u8>> = rt().block_on(async {
            let r = lab.app.clone().oneshot(r.body(Body::from(body)).unwrap()).await.unwrap();
            r.into_body().into_data_stream().map(|p| p.unwrap().to_vec()).collect().await
        });
        assert!(parts.len() > 3 && parts.iter().all(|p| p.len() < 1_100_000), "{:?}", parts.iter().map(Vec::len).collect::<Vec<_>>());
        let all = parts.concat();
        let (key, got): (Value, Vec<(Value, Vec<u8>)>) = if op == "getEntries" {
            let v: Value = serde_json::from_slice(&all).unwrap();
            let list = v["entries"].as_array().unwrap().iter();
            (v["wrappedSessionKey"].clone(), list.map(|e| (e.clone(), bytes(&e["sessionEncryptedPayload"]))).collect())
        } else {
            let m = Message::decode(&all).unwrap();
            (m.header["wrappedSessionKey"].clone(), m.entries)
        };
        let key = me().rsa_unwrap(&bytes(&key)).unwrap();
        assert_eq!(got.len(), entries.len());
        for ((meta, data), e) in got.iter().zip(&entries) {
            assert_eq!(meta["id"], json!(e.meta.id));
            assert_eq!(aes_open(&key, &bytes(&meta["iv"]), data).unwrap(), e.data);
        }
    }
}

// ts: NetworkSync › should get entries and decrypt them
// ts: NetworkSync › should encrypt and decrypt small data
// ts: NetworkSync › should encrypt and decrypt large data (hybrid encryption)
// ts: NetworkSync › should produce different ciphertext for same plaintext (random IV)
// ts: NetworkSync › should get entries via the session-key format when the transport supports it
// ts: NetworkSync › session-key batch wraps the key once and uses a distinct IV per entry
// ts: NetworkSync › should fall back to the per-entry RSA format when the transport lacks session wrap
#[test]
fn payloads() {
    let lab = Lab::new(true);
    let token = lab.login(me());
    let (_, mut entries) = doc();
    let long = "Lorem ipsum ".repeat(10_000);
    entries.push(Document::create(&bag().ring(T), me(), &[("body", json!(long))]).unwrap().1);
    // The binary way in.
    let frames = entries.iter().map(|e| (serde_json::to_value(&e.meta).unwrap(), e.data.clone())).collect();
    let message = Message { header: json!({ "format": PUT_FORMAT, "dbId": "main" }), entries: frames }.encode().unwrap();
    let raw = |op: &str, body: Vec<u8>| {
        let r = Request::builder().uri(format!("/{T}/sync/docs/{op}")).method("POST").header("authorization", format!("Bearer {token}"));
        let (status, _, body) = lab.send(r.body(body.into()).unwrap());
        (status.as_u16(), body)
    };
    assert_eq!(raw("putEntriesBinary", message[..message.len() - 1].to_vec()).0, 400);
    let framed = |header: &[u8]| [&(header.len() as u32).to_be_bytes()[..], header].concat();
    for (body, want) in [
        (vec![], ""),
        (vec![255; 4], ""),
        (framed(b"no JSON"), "header is invalid"),
        (framed(br#"{"format":"tomorrow","dbId":"main"}"#), "Unsupported binary entry format"),
        (
            [framed(&serde_json::to_vec(&json!({ "format": PUT_FORMAT, "dbId": "main" })).unwrap()), framed(b"{}"), framed(b"x")].concat(),
            "metadata is invalid",
        ),
    ] {
        let (status, answer) = raw("putEntriesBinary", body);
        let answer = String::from_utf8(answer).unwrap();
        assert!(status == 400 && answer.contains(want), "{status} {answer}");
    }
    assert_eq!(raw("getEntries", b"{".to_vec()).0, 400);
    let (status, ack) = raw("putEntriesBinary", message);
    assert_eq!((status, serde_json::from_slice::<Value>(&ack).unwrap()["receipts"].as_array().unwrap().len()), (200, 3));

    let names: Vec<&str> = entries.iter().map(|e| e.meta.id.as_str()).collect();
    let asked = json!({ "dbId": "main", "ids": names });
    let bytes = |v: &Value| unb64(v.as_str().unwrap()).unwrap();
    let old = || lab.sync(&token, "getEntries", asked.clone())["entries"].clone();
    let (one, two) = (old(), old());
    for (i, e) in entries.iter().enumerate() {
        let packed = bytes(&one[i]["rsaEncryptedPayload"]);
        assert_ne!(packed, bytes(&two[i]["rsaEncryptedPayload"]));
        let n = u16::from_be_bytes([packed[0], packed[1]]) as usize + 2;
        let key = me().rsa_unwrap(&packed[2..n]).unwrap();
        assert_eq!(aes_open(&key, &packed[n..n + 12], &packed[n + 12..]).unwrap(), e.data);
    }
    let mut with_key = asked.clone();
    with_key["sessionKeyWrap"] = json!(true);
    let batch = lab.sync(&token, "getEntries", with_key);
    let key = me().rsa_unwrap(&bytes(&batch["wrappedSessionKey"])).unwrap();
    let mut ivs = std::collections::HashSet::new();
    for (got, e) in batch["entries"].as_array().unwrap().iter().zip(&entries) {
        ivs.insert(bytes(&got["iv"]));
        assert_eq!(aes_open(&key, &bytes(&got["iv"]), &bytes(&got["sessionEncryptedPayload"])).unwrap(), e.data);
        assert!(got["receivedAt"].is_i64() && got.get("rsaEncryptedPayload").is_none());
    }
    assert_eq!(ivs.len(), 3);
    for payload_only in [true, false] {
        let mut body = asked.clone();
        body["payloadOnly"] = json!(payload_only);
        let m = Message::decode(&raw("getEntriesBinary", body.to_string().into()).1).unwrap();
        let key = me().rsa_unwrap(&bytes(&m.header["wrappedSessionKey"])).unwrap();
        assert_eq!((m.header["format"].as_str(), m.entries.len()), (Some(GET_FORMAT), 3));
        for ((meta, data), e) in m.entries.iter().zip(&entries) {
            assert_eq!(aes_open(&key, &bytes(&meta["iv"]), data).unwrap(), e.data);
            assert_eq!(meta.get("docId").is_none(), payload_only);
        }
    }
}

// ts: FirstSyncWitnessReceiptLoop › scans every source entry exactly once and transfers each entry exactly once
// ts: NetworkSync › should pull entries from remote to local (simulates MindooDB.pullChangesFrom)
// ts: NetworkSync › should push entries from local to remote (simulates MindooDB.pushChangesTo)
// ts: NetworkSync › should handle bidirectional sync
// ts: NetworkSync › should only sync new entries (incremental sync)
#[test]
fn client_over_the_network() {
    let lab = Lab::new(true);
    let listener = rt().block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    rt().spawn(axum::serve(listener, lab.app.clone()).into_future());
    let client = HttpClient::login(&url, T, "main", me()).unwrap();
    let mine = Mutex::new(Store::in_memory().unwrap());
    // More than one page, so that receipts arrive while the scan goes on.
    let entries: Vec<Entry> = (0..60).flat_map(|_| doc().1).collect();
    mine.lock().unwrap().put(&entries).unwrap();
    let sent = client.push(&mine).unwrap();
    assert_eq!((sent.scanned, sent.transferred, sent.rejected), (120, 120, vec![]));
    let metas = mine.lock().unwrap().scan(None, 1000).unwrap().0;
    assert!(metas.len() == 120 && metas.iter().all(|m| m.verify_witness("main")));
    assert_eq!(client.push(&mine).unwrap().transferred, 0);

    let theirs = Mutex::new(Store::in_memory().unwrap());
    assert_eq!(client.pull(&theirs).unwrap().transferred, 120);
    theirs.lock().unwrap().put(&doc().1).unwrap();
    assert_eq!(client.push(&theirs).unwrap().transferred, 2);
    let got = client.pull(&mine).unwrap();
    assert_eq!((got.transferred, mine.lock().unwrap().count().unwrap()), (2, 122));
}

/// Listeners hear of a change in their tenant and kind of store.
#[test]
fn change_feed() {
    use tokio_stream::StreamExt;
    let lab = Lab::new(true);
    let token = lab.login(me());
    let open = |path: &str, token: &str| {
        let r = Request::builder().uri(path).header("authorization", format!("Bearer {token}")).body(Body::empty()).unwrap();
        rt().block_on(lab.app.clone().oneshot(r)).unwrap()
    };
    assert_eq!(open(&format!("/{T}/sync/docs/events"), "x").status(), 401);
    let r = open(&format!("/{T}/sync/docs/events"), &token);
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    let mut frames = r.into_body().into_data_stream();
    let mut next = || {
        let frame = rt().block_on(async { tokio::time::timeout(std::time::Duration::from_secs(5), frames.next()).await });
        String::from_utf8(frame.unwrap().unwrap().unwrap().to_vec()).unwrap()
    };
    assert_eq!(next(), "event: hello\ndata: {\"protocolVersion\":\"sync-v5\"}\n\n");
    lab.put(&token, "main", &doc().1);
    let frame = next();
    let data: Value = serde_json::from_str(frame.strip_prefix("event: change\ndata: ").unwrap()).unwrap();
    assert_eq!((&data["dbId"], &data["storeKind"], &data["maxReceiptOrder"]), (&json!("main"), &json!("docs"), &json!(2)));
}

/// Databases that nobody uses are closed while others of the tenant are in use, and nobody notices.
#[test]
fn idle_databases() {
    use tokio_stream::StreamExt;
    let lab = Lab::new(true);
    let token = lab.login(me());
    let hub = &lab.server.hub;
    let close = |since: i64| hub.host(T).unwrap().tenant.close_idle_dbs(since);
    let is_open = |db: &str| hub.host(T).unwrap().tenant.open_store(db, Kind::Docs).is_some();
    let now = || {
        std::thread::sleep(std::time::Duration::from_millis(5));
        mindoodb_core::now_ms()
    };
    // Somebody listens all the time.
    let feed = Request::builder().uri(format!("/{T}/sync/docs/events?dbId=old")).header("authorization", format!("Bearer {token}"));
    let mut frames = rt().block_on(lab.app.clone().oneshot(feed.body(Body::empty()).unwrap())).unwrap().into_body().into_data_stream();
    let mut changed = || {
        let frame = rt().block_on(async { tokio::time::timeout(std::time::Duration::from_secs(20), frames.next()).await });
        let frame = String::from_utf8(frame.unwrap().unwrap().unwrap().to_vec()).unwrap();
        frame.strip_prefix("event: change\ndata: ").map(|d| serde_json::from_str::<Value>(d).unwrap())
    };
    assert!(changed().is_none());
    lab.put(&token, "old", &doc().1);
    let before = changed().unwrap();
    let since = now();
    lab.put(&token, "new", &doc().1);
    assert_eq!(changed().unwrap()["dbId"], json!("new"));
    assert_eq!((close(since), is_open("old"), is_open("new")), (vec!["old".to_string()], false, true));
    assert!(close(since).is_empty());
    // The next one who asks finds it as it was, and the listener hears of it.
    assert_eq!(ids(&lab.call(&format!("/{T}/sync/docs/getAllIds?dbId=old"), &token, None).1["ids"]).len(), 2);
    close(now());
    assert!(!is_open("old"));
    lab.put(&token, "old", &doc().1);
    let after = changed().unwrap();
    assert_eq!((&after["epoch"], &after["maxReceiptOrder"]), (&before["epoch"], &json!(4)));
    // Telling it did not count as using it, nor does looking whether it is open.
    let since = now();
    assert!(is_open("old"));
    assert_eq!(close(since), ["old"]);
    // Somebody works with it right now.
    let store = hub.host(T).unwrap().store("new", Kind::Docs).unwrap();
    assert!(close(now()).is_empty());
    store.lock().unwrap().put(&doc().1).unwrap();
    drop(store);
    assert_eq!(close(now()), ["new"]);
    // The directory stays, and hub closes those of all tenants.
    assert!(is_open("directory"));
    lab.put(&token, "new", &doc().1);
    assert_eq!((hub.close_idle_dbs(3_600_000), hub.close_idle_dbs(-1000), hub.loaded()), (0, 1, 1));
}

/// Requests that come while a database is closed.
#[test]
fn closing_while_others_write() {
    let lab = Lab::new(true);
    let token = lab.login(me());
    let mut closed = 0;
    std::thread::scope(|s| {
        let write = || {
            for _ in 0..25 {
                let ack = lab.put(&token, "busy", &doc().1);
                assert_eq!((ack["receipts"].as_array().unwrap().len(), &ack["rejected"]), (2, &json!([])), "{ack}");
            }
        };
        let all: Vec<_> = (0..4).map(|_| s.spawn(write)).collect();
        while !all.iter().all(|t| t.is_finished()) {
            closed += lab.server.hub.close_idle_dbs(-1000);
        }
    });
    assert!(closed > 0);
    assert_eq!(ids(&lab.call(&format!("/{T}/sync/docs/getAllIds?dbId=busy"), &token, None).1["ids"]).len(), 200);
}

/// What one run wrote, the next one finds; a wrong password opens nothing.
#[test]
fn restart() {
    let lab = Lab::new(true);
    lab.put(&lab.login(me()), "main", &doc().1);
    let keys = |t: &Tenant| t.keys().key_ids(T).contains(&DEFAULT_KEY.to_string());
    assert!(keys(&lab.client));
    let server = Arc::new(http::Server::new(Hub::open(&lab.dir, PW).unwrap(), Default::default()).unwrap());
    let again = Lab { dir: PathBuf::from("/nonexistent"), app: http::router(server.clone()), server, client: tenant() };
    let (_, v) = again.call(&format!("/{T}/sync/docs/getAllIds?dbId=main"), &again.login(me()), None);
    assert_eq!(ids(&v["ids"]).len(), 2);
    assert!(Hub::open(&lab.dir, "wrong").is_err());
    assert!(Hub::open(lab.dir.join("nothing"), PW).is_err());
}

// ts: Drafts › sends nothing of the draft with the live database's sync
#[test]
fn drafts_stay_here() {
    let lab = Lab::new(true);
    let listener = rt().block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    rt().spawn(axum::serve(listener, lab.app.clone()).into_future());
    let client = HttpClient::login(&url, T, "main", me()).unwrap();
    let t = tenant();
    let live = t.open_db("main").unwrap();
    let doc = live.create(None, &[("stage", json!("lead"))]).unwrap();
    let draft = t.start_draft(None).unwrap();
    let mine = draft.open_db("main").unwrap();
    mine.change(&mut mine.get(&doc.id).unwrap(), &[("stage", json!("won"))]).unwrap();
    assert_eq!(live.push_to(&client, &Default::default()).unwrap().transferred, 1);
    let there = Mutex::new(Store::in_memory().unwrap());
    client.pull(&there).unwrap();
    assert_eq!(there.lock().unwrap().all_ids().unwrap(), live.store().all_ids().unwrap());
    let refused = |e: anyhow::Error| assert!(e.is::<mindoodb_core::draft::DraftNotAllowed>());
    refused(mine.push_to(&client, &Default::default()).map(|_| ()).unwrap_err());
    refused(mine.pull_from(&client, &Default::default()).map(|_| ()).unwrap_err());
    // After the commit it goes like any other change.
    draft.commit(mindoodb_core::draft::Part::All).unwrap();
    assert_eq!(live.push_to(&client, &Default::default()).unwrap().transferred, 1);
}

// ---- AuthorScopedReadHttp.test.ts

#[path = "../../core/tests/common/crew.rs"]
mod crew;
use mindoodb_core::rights::Rule;
use mindoodb_core::transfer::{Class, Outcome, Peer};
use std::collections::BTreeSet;

/// Two members with devices of their own, and the inbox where each sees only their own.
struct Inbox {
    lab: Lab,
    url: String,
    jane: Tenant,
    jane_key: Identity,
}
const INBOX: &str = "inbox";
impl Inbox {
    fn new() -> Self {
        let lab = Lab::new(false);
        let listener = rt().block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        rt().spawn(axum::serve(listener, lab.app.clone()).into_future());
        let jane = mindoodb_core::user::PrivateUserId { username: "CN=jane/O=testtenant".into(), ..crew::identity(0) };
        let admin = &people().admin_key;
        lab.client.register_user(admin, &jane.to_public(), Some("Jane")).unwrap();
        // With access control on, only receipts of a known server count.
        lab.client.trust_witness(admin, &people().other.user_signing_key_pair.public_key, None).unwrap();
        let new =
            Self { url, jane_key: jane.unlock(PW).unwrap(), jane: Tenant::open(T, admin_pem(), &jane, PW, bag(), None).unwrap(), lab };
        new.push_directory();
        new
    }
    fn scope(&self) {
        let (t, admin) = (&self.lab.client, &people().admin_key);
        t.set_policy(admin, None, &[("disableAllAccessChecksAndPolicies", json!(false))]).unwrap();
        t.set_policy(admin, Some(INBOX), &[("docReadScope", json!("own"))]).unwrap();
        self.push_directory();
    }
    fn at(&self, who: &Identity, db: &str) -> HttpClient {
        HttpClient::login(&self.url, T, db, who).unwrap()
    }
    fn push_directory(&self) {
        let (t, admin) = (&self.lab.client, &people().admin_key);
        t.open_db("directory").unwrap().push_to(&self.at(admin, "directory"), &Default::default()).unwrap();
        self.jane.open_db("directory").unwrap().pull_from(&self.at(&self.jane_key, "directory"), &Default::default()).unwrap();
    }
    fn mine(&self) -> (&Tenant, &Identity) {
        (&self.lab.client, me())
    }
    fn janes(&self) -> (&Tenant, &Identity) {
        (&self.jane, &self.jane_key)
    }
    fn create(&self, (t, _): (&Tenant, &Identity), db: &str, title: &str) -> String {
        t.open_db(db).unwrap().create(None, &[("title", json!(title))]).unwrap().id
    }
    fn push(&self, (t, who): (&Tenant, &Identity), db: &str) -> Outcome {
        t.open_db(db).unwrap().push_to(&self.at(who, db), &Default::default()).unwrap()
    }
    /// What the member has afterwards.
    fn pull(&self, (t, who): (&Tenant, &Identity), db: &str) -> BTreeSet<String> {
        let db = t.open_db(db).unwrap();
        db.pull_from(&self.at(who, db.id()), &Default::default()).unwrap();
        db.doc_ids(&[]).unwrap().into_iter().collect()
    }
    /// What the server shows someone who has nothing yet.
    fn shown(&self, who: &Identity) -> BTreeSet<String> {
        let found = self.at(who, INBOX).scan(None, 1000).unwrap();
        found.entries.into_iter().map(|m| m.doc_id).collect()
    }
}
fn set(ids: &[&String]) -> BTreeSet<String> {
    ids.iter().map(|id| id.to_string()).collect()
}

// ts: AuthorScopedReadHttp › each member pulls only their own documents
// ts: AuthorScopedReadHttp › a doc_read_all rule and the admin read everything; the scope change re-scans
// ts: AuthorScopedReadHttp › the tenant admin reads everything
// ts: AuthorScopedReadHttp › databases without the scope and the directory are not affected
#[test]
fn everyone_reads_their_own() {
    let x = Inbox::new();
    x.scope();
    let (mine, hers) = (x.create(x.mine(), INBOX, "mine"), x.create(x.janes(), INBOX, "jane's"));
    assert!(x.push(x.mine(), INBOX).rejected.is_empty() && x.push(x.janes(), INBOX).rejected.is_empty());
    assert_eq!((x.pull(x.janes(), INBOX), x.pull(x.mine(), INBOX)), (set(&[&hers]), set(&[&mine])));
    assert_eq!((x.shown(&x.jane_key), x.shown(&people().admin_key)), (set(&[&hers]), set(&[&mine, &hers])));
    let open = x.create(x.mine(), "main", "open db");
    x.push(x.mine(), "main");
    assert_eq!(x.pull(x.janes(), "main"), set(&[&open]));

    // As soon as I may read everything, my next pull starts over.
    let before = x.at(me(), INBOX).head().unwrap();
    let rule = Rule { id: "reads_all", op: "doc_read_all", db: INBOX, users: &["CN=testuser/O=testtenant"], ..Default::default() };
    x.lab.client.set_rule(&people().admin_key, &rule).unwrap();
    x.push_directory();
    assert_ne!(x.at(me(), INBOX).head().unwrap().epoch, before.epoch);
    assert_eq!(x.pull(x.mine(), INBOX), set(&[&mine, &hers]));

    // My device with the administrator's key.
    let y = Inbox::new();
    y.scope();
    let (mine, hers) = (y.create(y.mine(), INBOX, "mine"), y.create(y.janes(), INBOX, "jane's"));
    y.push(y.mine(), INBOX);
    y.push(y.janes(), INBOX);
    assert_eq!(y.pull((y.mine().0, &people().admin_key), INBOX), set(&[&mine, &hers]));
}

// ts: AuthorScopedReadHttp › no read path reveals another person's document
#[test]
fn no_way_around_it() {
    let x = Inbox::new();
    x.scope();
    let db = x.lab.client.open_db(INBOX).unwrap();
    let secret = x.create(x.mine(), INBOX, "secret");
    let mut doc = db.get(&secret).unwrap();
    db.edit(&mut doc, |d| d.add_attachment("a.bin", "application/octet-stream", &[1, 2, 3, 4][..]).map(|_| ())).unwrap();
    x.push(x.mine(), INBOX);
    let files = x.at(me(), INBOX).of(Kind::Attachments);
    assert!(db.push_to(&files, &Default::default()).unwrap().transferred > 0);
    let entries = x.at(me(), INBOX).scan(None, 100).unwrap().entries;
    let chunks = files.scan(None, 100).unwrap().entries;
    assert!(!entries.is_empty() && !chunks.is_empty());

    let jane = x.lab.login(&x.jane_key);
    for (kind, metas) in [("docs", &entries), ("attachments", &chunks)] {
        let names: Vec<&String> = metas.iter().map(|m| &m.id).collect();
        let last = names[names.len() - 1];
        let ask = |op: &str, mut more: Value| {
            more["dbId"] = json!(INBOX);
            let (status, v) = x.lab.call(&format!("/{T}/sync/{kind}/{op}"), &jane, Some(more));
            assert_eq!(status, 200, "{op}: {v}");
            let all = v.to_string();
            assert!(names.iter().all(|id| !all.contains(*id)), "{op}: {all}");
            v
        };
        let (status, all) = x.lab.call(&format!("/{T}/sync/{kind}/getAllIds?dbId={INBOX}"), &jane, None);
        assert_eq!((status, all), (200, json!({ "ids": [] })));
        let plan = json!({ "dbId": INBOX, "lastChunkId": last, "attachmentSize": 4, "options": { "startByte": 0 } });
        let (status, v) = x.lab.call(&format!("/{T}/sync/{kind}/planAttachmentReadByWalkingMetadata"), &jane, Some(plan));
        assert_eq!((status, &v["type"]), (403, &json!("ACCESS_DENIED")), "{v}");
        ask("scanEntriesSince", json!({ "cursor": null, "limit": 100 }));
        ask("getEntries", json!({ "ids": names }));
        ask("findNewEntries", json!({ "haveIds": [] }));
        ask("findNewEntriesForDoc", json!({ "haveIds": [], "docId": secret }));
        ask("getEntryMetadata", json!({ "id": last }));
        ask("resolveDependencies", json!({ "startId": last }));
        let plan = ask("planDocumentMaterialization", json!({ "docId": secret }));
        assert_eq!(plan["plan"]["entryIdsToApply"], json!([]));
    }
}

// ts: AuthorScopedReadHttp › pushes into another person's document are refused
#[test]
fn nobody_writes_what_they_cannot_read() {
    let x = Inbox::new();
    // From the time before.
    let old = x.create(x.mine(), INBOX, "mine");
    x.push(x.mine(), INBOX);
    assert_eq!(x.pull(x.janes(), INBOX), set(&[&old]));
    x.scope();
    let db = x.jane.open_db(INBOX).unwrap();
    db.change(&mut db.get(&old).unwrap(), &[("title", json!("changed by jane"))]).unwrap();
    let own = x.create(x.janes(), INBOX, "her own");
    let r = x.push(x.janes(), INBOX);
    assert!(!r.rejected.is_empty());
    for r in &r.rejected {
        assert!(r.class == Class::Policy && r.reason.contains("outside the principal's read scope"), "{r:?}");
    }
    assert_eq!(x.shown(&x.jane_key), set(&[&own]));
    x.pull(x.mine(), INBOX);
    let doc = x.lab.client.open_db(INBOX).unwrap().get(&old).unwrap();
    assert_eq!(doc.get("title").unwrap(), Some(json!("mine")));
    // She has a note of it, for when the rule changes.
    x.jane.record_refusals(INBOX, &r.rejected);
    assert_eq!(x.jane.refusals(Some(INBOX), None).unwrap()[0].doc, old);
}

// ---- DelegatedAdmins.test.ts

use mindoodb_core::admins::{AdminApproval, AdminRequest, AdminResponse, NewAdmin, Status};
use mindoodb_core::now_ms;
use mindoodb_core::people::Device;
use mindoodb_core::trust::HEAD;
use mindoodb_core::user::PrivateUserId;

/// Jane has become an administrator, with an identity just for that.
struct Admins {
    x: Inbox,
    id: PrivateUserId,
    key: Identity,
    answer: AdminResponse,
}
fn root() -> &'static Identity {
    &people().admin_key
}
fn pause(ms: u64) {
    std::thread::sleep(std::time::Duration::from_millis(ms));
}
impl Admins {
    fn new() -> Self {
        let x = Inbox::new();
        let id = PrivateUserId { username: "CN=jane-admin/O=testtenant".into(), ..crew::identity(1) };
        let asked = AdminRequest::new(&id, Some(T), Some("Jane"), Some("Laptop")).to_uri().unwrap();
        assert!(asked.starts_with("mdb://admin-request/"));
        let a = AdminApproval { server_url: Some(&x.url), ..Default::default() };
        let answer = x.lab.client.approve_admin(root(), &AdminRequest::from_uri(&asked).unwrap(), &a).unwrap().to_uri().unwrap();
        assert!(answer.starts_with("mdb://admin-response/"));
        let answer = AdminResponse::from_uri(&answer).unwrap();
        x.push_directory();
        answer.accept(&id, PW, None).unwrap();
        assert_eq!(answer.admin_signing_public_key, admin_pem());
        assert_eq!(answer.encrypted_doc_keys.iter().map(|k| k.key_id.as_str()).collect::<Vec<_>>(), [DEFAULT_KEY, PUBLIC_INFOS_KEY]);
        Self { x, key: id.unlock(PW).unwrap(), id, answer }
    }
    fn rule(&self, id: &str) -> anyhow::Result<()> {
        write_rule(&self.x.jane, &self.key, id)
    }
    fn push(&self) -> Outcome {
        self.x.push(self.x.janes(), "directory")
    }
    fn mine(&self) -> &Tenant {
        &self.x.lab.client
    }
    fn end(&self, at: i64) {
        self.mine().end_admin_key(root(), &self.key.signing_public_pem, at).unwrap();
        self.x.push(self.x.mine(), "directory");
        pause(10);
    }
    fn is_admin(&self, at: i64) -> bool {
        self.mine().directory().unwrap().is_admin_at(&self.key.signing_public_pem, at)
    }
    /// My rules after a sync.
    fn my_rules(&self) -> Vec<String> {
        self.x.pull(self.x.mine(), "directory");
        rules(self.mine())
    }
    fn status(&self) -> Status {
        self.mine().admin_keys_at(HEAD).unwrap()[0].status
    }
}
fn write_rule(t: &Tenant, by: &Identity, id: &str) -> anyhow::Result<()> {
    t.set_rule(by, &Rule { id, op: "doc_read", db: "main", users: &["$everyone"], ..Default::default() })
}
fn rules(t: &Tenant) -> Vec<String> {
    let mut all: Vec<String> = t.list_rules(None, None).unwrap().into_iter().map(|r| r.id).collect();
    all.sort();
    all
}
fn by_policy(o: &Outcome) -> usize {
    o.rejected.iter().filter(|r| r.class == Class::Policy).count()
}

// ts: DelegatedAdmins › a delegated admin's directory writes count everywhere once a witness stamped them
// ts: DelegatedAdmins › an entry relayed peer to peer without a witness stamp does not count
#[test]
fn administrators_write_through_the_server() {
    let a = Admins::new();
    let listed = a.mine().admin_keys_at(HEAD).unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!((listed[0].name.as_deref(), listed[0].label.as_deref()), (Some("Jane"), Some("Laptop")));
    assert_eq!((listed[0].status, listed[0].is_active(), listed[0].pending), (Status::Active, true, false));

    a.rule("jane_rule").unwrap();
    assert_eq!((rules(&a.x.jane), a.my_rules()), (vec!["jane_rule".to_string()], vec![]));
    // Straight from her device: nobody has checked when she wrote it.
    let third = tenant();
    let (from, to) = (a.x.jane.open_db("directory").unwrap(), third.open_db("directory").unwrap());
    pull(&to, &from);
    assert!(rules(&third).is_empty());
    let metas = from.store().scan(None, 1000).unwrap().0;
    let new = metas.iter().find(|m| m.created_by_public_key == a.key.signing_public_pem && m.received_at.is_none()).unwrap();
    let new = from.store().get(std::slice::from_ref(&new.id)).unwrap().remove(0);
    assert!(a.mine().open_db("directory").unwrap().refuses_from_peer(&new, &[]).unwrap().is_some());

    assert!(a.push().rejected.is_empty());
    assert_eq!(a.my_rules(), ["jane_rule"]);
    assert!(a.mine().administrators().unwrap().iter().any(|a| a.username.as_deref() == Some("Jane")));
}

// ts: DelegatedAdmins › the root stays unchanged
// ts: DelegatedAdmins › a delegated admin cannot write admin keys or trusted witnesses
#[test]
fn the_root_stays_the_root() {
    let a = Admins::new();
    let d = a.mine().directory().unwrap();
    assert!(d.is_admin_at(admin_pem(), 0) && d.is_admin_at(admin_pem(), HEAD));
    write_rule(a.mine(), root(), "root_rule").unwrap();
    assert!(a.x.push(a.x.mine(), "directory").rejected.is_empty());
    a.x.pull(a.x.janes(), "directory");
    assert_eq!(rules(&a.x.jane), ["root_rule"]);
    assert_eq!(a.x.jane.root_admin(), admin_pem());

    let other = crew::identity(2);
    let key = other.user_signing_key_pair.public_key.as_str();
    let new = NewAdmin {
        signing_public_key: key,
        encryption_public_key: &other.user_encryption_key_pair.public_key,
        name: "Mallory",
        ..Default::default()
    };
    let own = &a.key.signing_public_pem;
    for e in [
        a.x.jane.add_admin_key(&a.key, &new),
        a.x.jane.resume_admin_key(&a.key, own),
        a.x.jane.end_admin_key(&a.key, own, HEAD),
        a.x.jane.trust_witness(&a.key, key, None),
    ] {
        assert!(why(e).contains("Only the root admin key"));
    }
    // Written without asking: it counts nowhere.
    let compact: String = key.split_whitespace().collect();
    let id = format!("acl_adminkey_{}", mindoodb_core::crypto::sha256_hex(compact.as_bytes()));
    let fields = [("form", json!("accesscontrol")), ("type", json!("adminkey")), ("signingPublicKey", json!(key))];
    let (_, e) = Document::create_as(&id, PUBLIC_INFOS_KEY, &bag().ring(T), &a.key, &fields).unwrap();
    a.x.jane.open_db("directory").unwrap().store().put(&[e]).unwrap();
    assert!(!a.x.jane.directory().unwrap().is_admin_at(key, HEAD));
    let out = a.push();
    assert!(by_policy(&out) == 1 && out.rejected[0].reason.contains("Only the root admin key"), "{:?}", out.rejected);
}

// ts: DelegatedAdmins › an entry written offline before the deactivation and pushed after it is refused
// ts: DelegatedAdmins › reactivation starts a new window; the gap stays a gap
#[test]
fn an_end_and_a_new_beginning() {
    let a = Admins::new();
    a.rule("before").unwrap();
    assert!(a.push().rejected.is_empty());
    let inside = now_ms();
    a.rule("offline").unwrap();
    a.end(now_ms());
    // The server's clock decides, not when she says she wrote it.
    let out = a.push();
    assert!(by_policy(&out) > 0, "{:?}", out.rejected);
    assert_eq!(a.my_rules(), ["before"]);
    assert!(a.is_admin(inside) && !a.is_admin(HEAD));
    assert_eq!(a.status(), Status::Ended);
    a.x.pull(a.x.janes(), "directory");
    assert!(why(a.rule("after_end")).contains("Signing key pair mismatch"));

    let gap = now_ms();
    pause(10);
    a.mine().resume_admin_key(root(), &a.key.signing_public_pem).unwrap();
    assert!(a.mine().admin_keys_at(HEAD).unwrap()[0].pending);
    a.x.push_directory();
    let now = &a.mine().admin_keys_at(HEAD).unwrap()[0];
    assert_eq!((now.status, now.pending), (Status::Active, false));
    a.rule("again").unwrap();
    a.push();
    assert_eq!(a.my_rules(), ["again", "before"]);
    assert!(!a.is_admin(gap) && a.is_admin(HEAD) && a.is_admin(inside));
}

// ts: DelegatedAdmins › a deactivation in the future ends the admin at that time
#[test]
fn an_end_in_the_future() {
    let a = Admins::new();
    let ends = now_ms() + 2500;
    a.end(ends);
    a.x.pull(a.x.janes(), "directory");
    let now = &a.mine().admin_keys_at(HEAD).unwrap()[0];
    assert_eq!((now.status, now.is_active(), now.window.until), (Status::Ending, true, Some(ends)));
    a.rule("in_time").unwrap();
    assert!(a.push().rejected.is_empty());
    a.rule("too_late").unwrap();
    pause((ends - now_ms()).max(0) as u64 + 50);
    assert!(by_policy(&a.push()) > 0);
    assert!(why(a.rule("after_end")).contains("Signing key pair mismatch"));
    assert_eq!((a.my_rules(), a.status()), (vec!["in_time".to_string()], Status::Ended));
}

// ts: DelegatedAdmins › a userkey document a delegated admin created stays valid after the deactivation
#[test]
fn what_an_administrator_did_stays() {
    let a = Admins::new();
    let bob = PrivateUserId { username: "CN=bob/O=testtenant".into(), ..crew::identity(3) };
    // What a tenant has on record from the start.
    let p = &people().admin;
    let device = Device::new(admin_pem(), &p.user_encryption_key_pair.public_key, None);
    a.mine().add_administrator(root(), &p.username, &[device]).unwrap();
    a.x.push_directory();
    a.x.jane.approve_join(&a.key, &bob.join_request(Some("Bob")), &Default::default()).unwrap();
    assert_eq!(by_policy(&a.push()) + by_policy(&a.x.push(a.x.janes(), "userdirectory")), 0);
    a.x.pull(a.x.mine(), "directory");
    a.x.pull(a.x.mine(), "userdirectory");
    let before = a.mine().published_user_key(&bob.username).unwrap().unwrap();
    a.end(now_ms());
    assert!(!a.is_admin(HEAD));
    assert_eq!(a.mine().published_user_key(&bob.username).unwrap().unwrap().fingerprint, before.fingerprint);
}

// ts: DelegatedAdmins › the exceptions of the root apply to delegated admins
#[test]
fn administrators_without_a_grant() {
    let a = Admins::new();
    // The answer has all that the identity needs to open the tenant.
    let mut keys = a.id.new_key_bag(PW).unwrap();
    a.answer.accept(&a.id, PW, Some(&mut keys)).unwrap();
    let t = Tenant::open(T, admin_pem(), &a.id, PW, keys, None).unwrap();
    assert!(write_rule(&t, &a.key, "too_early").is_err());
    let login = |db: &str| HttpClient::login_as_admin(&a.x.url, T, db, &a.key);
    t.open_db("directory").unwrap().pull_from(&login("directory").unwrap(), &Default::default()).unwrap();
    write_rule(&t, &a.key, "from_the_answer").unwrap();
    assert_eq!(rules(&t), ["from_the_answer"]);
    // My mail: administrators read it, she herself may only drop some there.
    let mail = format!("mmail_{}", a.mine().grants(&people().me.username).unwrap()[0].0);
    let id = a.mine().open_db(&mail).unwrap().create(None, &[("subject", json!("hello"))]).unwrap().id;
    assert!(a.x.push(a.x.mine(), &mail).rejected.is_empty());
    let mode = |t: &Tenant, key: &Identity| t.db_access(&key.signing_public_pem, &mail).unwrap();
    assert!(mode(a.mine(), &a.key).reads() && !mode(a.mine(), &a.x.jane_key).reads());
    let found = login(&mail).unwrap().scan(None, 1000).unwrap().entries;
    assert!(found.iter().any(|m| m.doc_id == id));
    assert!(HttpClient::login(&a.x.url, T, &mail, &a.x.jane_key).and_then(|c| c.scan(None, 1000)).is_err());
    let policy = [("disableAllAccessChecksAndPolicies", json!(false)), ("denyDocRead", json!(true))];
    a.mine().set_policy(root(), None, &policy).unwrap();
    a.mine().set_rule(root(), &Rule { id: "secret", op: "doc_read", db: "secret", users: &["$admin"], ..Default::default() }).unwrap();
    a.x.push_directory();
    let client = login("secret").unwrap();
    client.head().unwrap();
    let jane = |t: &Tenant| t.db_access(&a.x.jane_key.signing_public_pem, "secret").unwrap().refusal("secret");
    assert!(jane(a.mine()).is_some() && a.mine().db_access(&a.key.signing_public_pem, "secret").unwrap().refusal("secret").is_none());
    // Afterwards it is a key like any other.
    a.end(now_ms());
    assert!(!mode(a.mine(), &a.key).reads());
    assert!(a.mine().db_access(&a.key.signing_public_pem, "secret").unwrap().refusal("secret").is_some());
    assert!(client.head().is_err() && login("secret").is_err());

    let e = a.answer.accept(&crew::identity(2), PW, None);
    assert!(why(e).contains("different admin key"));
}

/// Asking twice does not make an answer longer, and it may be larger than what the server keeps in memory.
#[test]
fn answers_have_a_size() {
    let lab = Lab::new(true);
    let token = lab.login(me());
    let (id, entries) = doc();
    lab.put(&token, "main", &entries);
    let first = entries[0].meta.id.as_str();
    let twice = json!({ "dbId": "main", "ids": [first, first, first] });
    assert_eq!(ids(&lab.sync(&token, "getEntries", twice.clone())["entries"]), [first]);
    assert_eq!(ids(&lab.sync(&token, "hasEntries", twice.clone())["ids"]), [first]);
    let r = Request::builder()
        .uri(format!("/{T}/sync/docs/getEntriesBinary"))
        .method("POST")
        .header("authorization", format!("Bearer {token}"));
    let m = Message::decode(&lab.send(r.body(twice.to_string().into()).unwrap()).2).unwrap();
    assert_eq!(m.entries.len(), 1);
    let plan = lab.sync(&token, "planDocumentMaterializationBatch", json!({ "dbId": "main", "docIds": [id, id] }));
    assert_eq!(plan["plan"]["plans"].as_array().unwrap().len(), 1);

    // 23 times 3 MB.
    let mut large = vec![];
    for i in 0..23 {
        let noise: Vec<u8> = (0..560).flat_map(|_| mindoodb_core::crypto::random::<4096>()).collect();
        let text = b64(&noise);
        let (_, e) = Document::create(&bag().ring(T), me(), &[("title", json!(format!("{i}{text}")))]).unwrap();
        lab.put(&token, "main", std::slice::from_ref(&e));
        large.push(e.meta.id);
    }
    let ask = |n: usize| {
        lab.call(&format!("/{T}/sync/docs/getEntries"), &token, Some(json!({ "dbId": "main", "ids": large[..n], "sessionKeyWrap": true })))
    };
    assert_eq!(ask(2).0, 200);
    let (status, answer) = ask(large.len());
    assert_eq!((status, ids(&answer["entries"])), (200, large.iter().map(String::as_str).collect()));
}

/// Whoever has not signed in sends little.
#[test]
fn small_bodies_before_a_login() {
    let lab = Lab::new(true);
    let large = || Some(json!({ "x": "x".repeat(100_000) }));
    let auth = [format!("/{T}/auth/challenge"), format!("/{T}/auth/authenticate"), format!("/{T}/guest-tickets/status")];
    let join = ["", "/summary", "/jr_aaaaaaaaaaaaaaaa/withdraw"].map(|p| format!("/{T}/join-requests{p}"));
    let other = ["/device/challenge", "/device/discover", "/system/auth/challenge", "/system/auth/authenticate"].map(String::from);
    let peer = ["/system/peer/challenge", "/system/peer/authenticate"].map(String::from);
    for path in auth.iter().chain(&join).chain(&other).chain(&peer) {
        assert_eq!(lab.call(path, "", large()).0, 413, "{path}");
    }
    // A member may send more.
    let token = lab.login(me());
    let asked = json!({ "dbId": "main", "ids": ["x".repeat(100_000)] });
    assert_eq!(ids(&lab.sync(&token, "hasEntries", asked)["ids"]), [""; 0]);
}
