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
use mindoodb_core::tenant::Kind;
use mindoodb_core::{Entry, HttpClient, Identity, Store, Tenant};
use serde_json::{json, Value};
use std::future::IntoFuture;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use tokio::runtime::Runtime;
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
        let app = http::router(Arc::new(http::Server::new(Hub::open(&dir, PW).unwrap(), Default::default()).unwrap()));
        let lab = Self { dir, app, client: tenant() };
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
    let mut mine = Store::in_memory().unwrap();
    // More than one page, so that receipts arrive while the scan goes on.
    let entries: Vec<Entry> = (0..60).flat_map(|_| doc().1).collect();
    mine.put(&entries).unwrap();
    let sent = client.push(&mut mine).unwrap();
    assert_eq!((sent.scanned, sent.transferred, sent.rejected), (120, 120, 0));
    let metas = mine.scan(None, 1000).unwrap().0;
    assert!(metas.len() == 120 && metas.iter().all(|m| m.verify_witness("main")));
    assert_eq!(client.push(&mut mine).unwrap().transferred, 0);

    let mut theirs = Store::in_memory().unwrap();
    assert_eq!(client.pull(&mut theirs, me()).unwrap().transferred, 120);
    theirs.put(&doc().1).unwrap();
    assert_eq!(client.push(&mut theirs).unwrap().transferred, 2);
    let got = client.pull(&mut mine, me()).unwrap();
    assert_eq!((got.transferred, mine.count().unwrap()), (2, 122));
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

/// What one run wrote, the next one finds; a wrong password opens nothing.
#[test]
fn restart() {
    let lab = Lab::new(true);
    lab.put(&lab.login(me()), "main", &doc().1);
    let keys = |t: &Tenant| t.keys().key_ids(T).contains(&DEFAULT_KEY.to_string());
    assert!(keys(&lab.client));
    let app = http::router(Arc::new(http::Server::new(Hub::open(&lab.dir, PW).unwrap(), Default::default()).unwrap()));
    let again = Lab { dir: PathBuf::from("/nonexistent"), app, client: tenant() };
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
    assert_eq!(client.push(&mut live.store()).unwrap().transferred, 1);
    let mut there = Store::in_memory().unwrap();
    client.pull(&mut there, me()).unwrap();
    assert_eq!(there.all_ids().unwrap(), live.store().all_ids().unwrap());
    let refused = |e: anyhow::Error| assert!(e.is::<mindoodb_core::draft::DraftNotAllowed>());
    refused(client.push(&mut mine.store()).map(|_| ()).unwrap_err());
    refused(client.pull(&mut mine.store(), me()).map(|_| ()).unwrap_err());
    // After the commit it goes like any other change.
    draft.commit(mindoodb_core::draft::Part::All).unwrap();
    assert_eq!(client.push(&mut live.store()).unwrap().transferred, 1);
}
