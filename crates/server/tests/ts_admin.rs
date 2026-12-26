//! Administration over HTTP. Ported from SystemAdmin, CapabilityMatcher, UrlSafety, ExampleServer.
use axum::body::{to_bytes, Body};
use axum::http::{HeaderMap, Request};
use axum::Router;
use mdb_server::config::{backup_time, iso, tenant_in, Config};
use mdb_server::hub::{Hub, StoreType};
use mdb_server::limits::AllowList;
use mdb_server::{http, peer_url};
use mindoodb_core::crypto::{b64, challenge_bytes, seal_for, unb64};
use mindoodb_core::keys::{KeyBag, WrappingKey, PUBLIC_INFOS_KEY};
use mindoodb_core::tenant::Kind;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::Identity;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceExt;
use url::Url;

#[path = "../../core/tests/common/mod.rs"]
mod common;
use common::*;

/// A server without tenants. Its administrator is `people().admin`, the server is
/// `people().other`, and `people().me` is somebody else.
struct Lab {
    dir: PathBuf,
    app: Router,
    server: Arc<http::Server>,
}
impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
fn who(p: &PrivateUserId) -> Value {
    json!({ "username": p.username, "publicsignkey": p.user_signing_key_pair.public_key })
}
fn key(p: &PrivateUserId) -> Identity {
    p.unlock(PW).unwrap()
}
/// `more` is added to what the administrator may do.
fn rules(more: Value) -> Value {
    let mut caps = json!({ "ALL:/system/*": [who(&people().admin)] });
    caps.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    json!({ "capabilities": caps, "rateLimits": { "system": { "windowMs": 60_000, "max": 10_000 } } })
}
fn anyone(rule: &str) -> Value {
    json!({ rule: [{ "username": "*", "publicsignkey": "*" }] })
}
impl Lab {
    fn new(config: Value) -> Self {
        Self::with(Some(config), http::Options::default())
    }
    fn with(config: Option<Value>, options: http::Options) -> Self {
        Self::made(config, options, |_| ())
    }
    fn made(config: Option<Value>, options: http::Options, change: impl FnOnce(&mut Hub)) -> Self {
        let dir = std::env::temp_dir().join(format!("mdb-admin-{}", mindoodb_core::ids::uuid_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("server.identity.json"), serde_json::to_vec(&people().other).unwrap()).unwrap();
        if let Some(c) = config {
            std::fs::write(dir.join("config.json"), c.to_string()).unwrap();
        }
        let mut hub = Hub::open(&dir, PW).unwrap();
        change(&mut hub);
        let server = Arc::new(http::Server::new(hub, options).unwrap());
        Self { dir, app: http::router(server.clone()), server }
    }
    fn send(&self, method: &str, path: &str, token: &str, body: Option<Value>) -> (u16, HeaderMap, Value) {
        let mut r = Request::builder().uri(path).method(method);
        if !token.is_empty() {
            r = r.header("authorization", format!("Bearer {token}"));
        }
        let r = r.body(body.map_or(Body::empty(), |b| b.to_string().into())).unwrap();
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let (head, body) = self.app.clone().oneshot(r).await.unwrap().into_parts();
            let bytes = to_bytes(body, usize::MAX).await.unwrap();
            (head.status.as_u16(), head.headers, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
        })
    }
    fn call(&self, method: &str, path: &str, token: &str, body: Option<Value>) -> (u16, Value) {
        let (status, _, body) = self.send(method, path, token, body);
        (status, body)
    }
    fn get(&self, path: &str, token: &str) -> (u16, Value) {
        self.call("GET", path, token, None)
    }
    fn challenge(&self, who: Value) -> (u16, Value) {
        self.call("POST", "/system/auth/challenge", "", Some(who))
    }
    fn answer(&self, challenge: &Value, signature: &[u8]) -> (u16, Value) {
        self.call("POST", "/system/auth/authenticate", "", Some(json!({ "challenge": challenge, "signature": b64(signature) })))
    }
    fn login(&self, p: &PrivateUserId) -> String {
        let (status, v) = self.challenge(who(p));
        assert_eq!(status, 200, "{v}");
        let c = &v["challenge"];
        let (status, v) = self.answer(c, &key(p).sign(&challenge_bytes(c.as_str().unwrap()).unwrap()));
        assert_eq!((status, &v["success"]), (200, &json!(true)));
        v["token"].as_str().unwrap().into()
    }
    fn admin(&self) -> String {
        self.login(&people().admin)
    }
    /// Signs in to a tenant.
    fn member(&self, tenant: &str, p: &PrivateUserId) -> String {
        let v = self
            .call("POST", &format!("/{tenant}/auth/challenge"), "", Some(json!({ "signingPublicKey": p.user_signing_key_pair.public_key })))
            .1;
        let c = v["challenge"].as_str().unwrap_or_else(|| panic!("{v}"));
        let answer = json!({ "challenge": c, "signature": b64(&key(p).sign(&challenge_bytes(c).unwrap())) });
        self.call("POST", &format!("/{tenant}/auth/authenticate"), "", Some(answer)).1["token"].as_str().unwrap().into()
    }
    /// `owner` becomes the tenant's administrator.
    fn create(&self, token: &str, id: &str, owner: &PrivateUserId, seed: u8) -> (u16, Value) {
        self.call("POST", &format!("/system/tenants/{id}"), token, Some(tenant_of(owner, seed)))
    }
    fn stored_keys(&self, id: &str) -> Vec<Vec<u8>> {
        let wrapping = WrappingKey::derive(&people().other.user_encryption_key_pair.private_key, PW).unwrap();
        let bag = KeyBag::load(wrapping, &std::fs::read(self.dir.join("server.keybag")).unwrap()).unwrap();
        bag.versions(id, PUBLIC_INFOS_KEY).iter().map(|v| v.key.to_vec()).collect()
    }
    fn file(&self, name: &str) -> Value {
        serde_json::from_slice(&std::fs::read(self.dir.join(name)).unwrap()).unwrap()
    }
}
fn tenant_of(owner: &PrivateUserId, seed: u8) -> Value {
    json!({ "adminSigningPublicKey": owner.user_signing_key_pair.public_key,
            "adminEncryptionPublicKey": owner.user_encryption_key_pair.public_key, "publicInfosKey": b64(&[seed; 32]) })
}
fn error(v: &(u16, Value)) -> &str {
    v.1["error"].as_str().unwrap_or_default()
}

// ts: SystemAdmin › successful challenge-sign-authenticate roundtrip
// ts: SystemAdmin › JWT contains both username and publicsignkey
// ts: SystemAdmin › unknown username rejected
// ts: SystemAdmin › unknown publicsignkey rejected
// ts: SystemAdmin › correct username but wrong publicsignkey rejected
// ts: SystemAdmin › wrong signature rejected
// ts: SystemAdmin › replayed challenge rejected
// ts: AuthChallenge › issues v2 challenges and accepts the domain signature
#[test]
fn administrators_log_in_by_signing_a_challenge() {
    let (lab, p) = (Lab::new(rules(json!({}))), people());
    let token = lab.admin();
    let parts: Vec<&str> = token.split('.').collect();
    assert_eq!(parts.len(), 3);
    let body = parts[1].replace('-', "+").replace('_', "/");
    let body = format!("{body}{}", "=".repeat((4 - body.len() % 4) % 4));
    let payload: Value = serde_json::from_slice(&unb64(&body).unwrap()).unwrap();
    assert_eq!((&payload["sub"], &payload["publicsignkey"]), (&who(&p.admin)["username"], &who(&p.admin)["publicsignkey"]));
    assert_eq!(lab.get("/system/tenants", &token), (200, json!({ "tenants": [] })));

    for (name, key) in
        [("cn=unknown/o=test", admin_pem()), (&p.admin.username, "unknown"), (&p.admin.username, &p.me.user_signing_key_pair.public_key)]
    {
        let r = lab.challenge(json!({ "username": name, "publicsignkey": key }));
        assert_eq!((r.0, error(&r)), (404, "System admin principal not found"));
    }
    assert_eq!(lab.challenge(json!({ "username": p.admin.username })).0, 400);
    assert_eq!(lab.challenge(json!({ "publicsignkey": admin_pem() })).0, 400);
    assert_eq!(lab.challenge(json!({ "username": p.admin.username, "publicsignkey": "x".repeat(8193) })).0, 400);

    let c = lab.challenge(who(&p.admin)).1["challenge"].clone();
    assert!(c.as_str().unwrap().starts_with("mindoodb-auth-challenge/v2:"), "{c}");
    let bytes = challenge_bytes(c.as_str().unwrap()).unwrap();
    let r = lab.answer(&c, &key(&p.me).sign(&bytes));
    assert_eq!((r.0, &r.1["success"], error(&r)), (401, &json!(false), "Invalid signature"));
    let c = lab.challenge(who(&p.admin)).1["challenge"].clone();
    let signature = p.admin_key.sign(&challenge_bytes(c.as_str().unwrap()).unwrap());
    assert_eq!(lab.answer(&c, &signature).0, 200);
    let again = lab.answer(&c, &signature);
    assert_eq!((again.0, &again.1["success"]), (401, &json!(false)));
    assert_eq!(lab.answer(&json!("unknown"), &signature).0, 401);
    // A token of the administration is none for a tenant, and the other way round.
    assert_eq!(lab.create(&token, "a", &p.me, 1).0, 201);
    assert_eq!(lab.call("POST", "/a/sync/docs/findNewEntries", &token, Some(json!({ "dbId": "x", "haveIds": [] }))).0, 401);
}

// ts: AuthChallenge › refuses raw signatures for every login of the process when switched off
#[test]
fn old_signatures_can_be_switched_off_everywhere() {
    use mindoodb_core::login::LegacySignatures;
    let p = people();
    for on in [true, false] {
        let lab =
            Lab::made(Some(rules(json!({}))), Default::default(), |hub| hub.legacy = Arc::new(LegacySignatures::new((!on).then_some("0"))));
        assert_eq!(lab.create(&lab.admin(), "a", &p.admin, 1).0, 201);
        let raw = |path: &str, who: Value| {
            let c = lab.call("POST", &format!("/{path}/challenge"), "", Some(who)).1["challenge"].clone();
            let signature = b64(&p.admin_key.sign(c.as_str().unwrap().as_bytes()));
            lab.call("POST", &format!("/{path}/authenticate"), "", Some(json!({ "challenge": c, "signature": signature }))).0 == 200
        };
        assert_eq!(raw("system/auth", who(&p.admin)), on);
        assert_eq!(raw("a/auth", json!({ "signingPublicKey": admin_pem() })), on);
    }
}

// ts: AuthChallenge › never signs a challenge it does not recognise
#[test]
fn a_client_signs_only_challenges() {
    use mindoodb_core::lock::Mutex;
    let m: mindoodb_core::EntryMeta = {
        let bag = bag();
        mindoodb_core::doc::Document::create(&bag.ring(T), &key(&people().me), &[]).unwrap().1.meta
    };
    // An entry, disguised as a challenge.
    let entry = String::from_utf8_lossy(&m.signing_bytes().unwrap()).into_owned();
    let asked: Arc<Mutex<Vec<String>>> = Default::default();
    let seen = asked.clone();
    let app = Router::new().fallback(move |r: Request<Body>| {
        seen.lock().unwrap().push(r.uri().path().into());
        let answer = json!({ "challenge": entry, "success": true, "token": "t" });
        async move { axum::Json(answer) }
    });
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    rt.spawn(async move { axum::serve(listener, app).await.unwrap() });
    let r = mindoodb_core::HttpClient::login(&url, T, "db", &key(&people().me));
    assert!(why(r).contains("unknown format"));
    assert_eq!(*asked.lock().unwrap(), [format!("/{T}/auth/challenge")]);
}

// ts: SystemAdmin › uses configured auth rate limits for repeated system challenges
// ts: SystemAdmin › challenge limiting is isolated by username to avoid cross-user collisions
// ts: ExampleServer › should return rate limit headers on responses
#[test]
fn requests_are_limited() {
    let limited = |limits: Value| {
        let mut c = rules(json!({}));
        c["rateLimits"] = limits;
        Lab::new(c)
    };
    let (lab, p) = (limited(json!({ "auth": { "windowMs": 60_000, "max": 1 } })), people());
    assert_eq!(lab.challenge(who(&p.admin)).0, 200);
    let (status, headers, body) = lab.send("POST", "/system/auth/challenge", "", Some(who(&p.admin)));
    assert_eq!((status, &body["error"]), (429, &json!("Too many authentication attempts, please try again later")));
    let header = |h: &HeaderMap, name: &str| h.get(name).map(|v| v.to_str().unwrap().to_string());
    assert_eq!(header(&headers, "ratelimit-policy").unwrap(), "1;w=60");
    assert_eq!(header(&headers, "ratelimit-remaining").unwrap(), "0");
    assert!((1..=60).contains(&header(&headers, "retry-after").unwrap().parse::<u32>().unwrap()));
    for name in ["someone-else", "another-user"] {
        assert_eq!(lab.challenge(json!({ "username": name, "publicsignkey": admin_pem() })).0, 404);
    }

    let (_, headers, _) = lab.send("GET", "/health", "", None);
    for name in ["ratelimit-limit", "ratelimit-remaining", "ratelimit-reset"] {
        assert!(header(&headers, name).is_some(), "{name}");
    }
    assert_eq!(header(&headers, "retry-after"), None);

    let lab = limited(json!({ "system": { "windowMs": 60_000, "max": 1 } }));
    assert_eq!(lab.get("/system/tenants", "").0, 401);
    let r = lab.get("/system/tenants", "");
    assert_eq!((r.0, error(&r)), (429, "Too many system requests, please try again later"));
    let lab = limited(
        json!({ "global": { "windowMs": 60_000, "max": 2 }, "sync": { "windowMs": 60_000, "max": 1 }, "auth": { "windowMs": 60_000, "max": 1 } }),
    );
    lab.get("/health", "");
    lab.get("/nowhere", "");
    let r = lab.get("/health", "");
    assert_eq!((r.0, error(&r)), (429, "Too many requests, please try again later"));

    // A sync request without a login counts too.
    let lab = limited(json!({ "sync": { "windowMs": 60_000, "max": 1 } }));
    assert_eq!(lab.create(&lab.admin(), "a", &p.me, 1).0, 201);
    let sync = || lab.call("POST", "/a/sync/docs/findNewEntries", "", Some(json!({ "dbId": "x", "haveIds": [] })));
    assert_eq!(sync().0, 401);
    let r = sync();
    assert_eq!((r.0, error(&r)), (429, "Too many sync requests, please try again later"));
}

#[test]
fn only_allowed_addresses_may_administer() {
    // Requests of these tests have no address.
    let options = http::Options { admin_ips: AllowList::new(Some("10.0.0.0/8")), ..Default::default() };
    let lab = Lab::with(Some(rules(json!({}))), options);
    for path in ["/system/tenants", "/system/auth/challenge"] {
        let r = lab.call("POST", path, "", Some(json!({})));
        assert_eq!((r.0, error(&r)), (403, "Forbidden: system admin IP not allowed"));
    }
    assert_eq!(lab.get("/health", "").0, 200);
}

// ts: SystemAdmin › super-admin (ALL:/system/*) can access everything
// ts: SystemAdmin › scoped admin can access granted route
// ts: SystemAdmin › scoped admin is denied on non-granted routes
// ts: SystemAdmin › unauthenticated requests return 401
// ts: SystemAdmin › authenticated but unauthorized returns 403
#[test]
fn administrators_may_do_what_the_rules_say() {
    let p = people();
    let lab = Lab::new(rules(json!({ "POST:/system/tenants/*": [who(&p.me)] })));
    assert_eq!(lab.get("/system/tenants", &lab.admin()).0, 200);
    let scoped = lab.login(&p.me);
    assert_eq!(lab.create(&scoped, "scoped-test-tenant", &p.other, 5).0, 201);
    for path in ["/system/tenants", "/system/trusted-servers", "/system/config", "/system/config/backups"] {
        let r = lab.get(path, &scoped);
        assert_eq!((r.0, error(&r)), (403, "Forbidden: insufficient capabilities"), "{path}");
        let r = lab.get(path, "");
        assert_eq!((r.0, error(&r)), (401, "Missing or invalid Authorization header"), "{path}");
        let r = lab.get(path, "a.b.c");
        assert_eq!((r.0, error(&r)), (401, "Invalid or expired token"), "{path}");
    }
    // Without a configuration nobody gets in.
    let locked = Lab::with(None, http::Options::default());
    assert_eq!(locked.challenge(who(&p.admin)).0, 404);
}

// ts: SystemAdmin › wildcard principal can authenticate and create a tenant
// ts: SystemAdmin › wildcard principal cannot call GET /system/tenants
// ts: SystemAdmin › wildcard principal cannot call PUT /system/config
// ts: SystemAdmin › wildcard principal can delete the tenant they registered as admin
// ts: SystemAdmin › wildcard principal cannot delete a tenant they do not administer
// ts: SystemAdmin › wildcard principal can create demo_foo when only demo_* is allowed
// ts: SystemAdmin › wildcard principal cannot create prod_foo when only demo_* is allowed
// ts: SystemAdmin › tenant admin can delete own tenant without a DELETE capability
// ts: SystemAdmin › tenant admin cannot delete a different tenant
#[test]
fn a_server_can_let_anyone_create_tenants_and_delete_their_own() {
    let p = people();
    let lab = Lab::new(rules(anyone("POST:/system/tenants/*")));
    let (me, admin) = (lab.login(&p.me), lab.admin());
    assert_eq!(lab.create(&me, "mine", &p.me, 1).0, 201);
    assert_eq!(lab.create(&admin, "theirs", &p.other, 2).0, 201);
    assert_eq!(lab.get("/system/tenants", &me).0, 403);
    assert_eq!(lab.call("PUT", "/system/config", &me, Some(rules(json!({})))).0, 403);
    assert_eq!(lab.call("PUT", "/system/tenants/mine", &me, Some(json!({}))).0, 403);
    let delete = |id: &str, token: &str| lab.call("DELETE", &format!("/system/tenants/{id}"), token, None);
    for id in ["theirs", "missing", "..", "%2e%2e", "theirs%2f..%2fmine"] {
        assert_ne!(delete(id, &me).0, 200, "{id}");
    }
    assert_eq!(delete("theirs", &me).0, 403);
    assert_eq!(delete("mine", &me), (200, json!({ "success": true, "message": "Tenant mine removed" })));
    assert_eq!(lab.get("/system/tenants", &admin).1, json!({ "tenants": ["theirs"] }));
    assert_eq!(delete("theirs", &lab.login(&p.other)).0, 200);

    // The administrator of a tenant may log in even if no rule names them.
    let lab = Lab::new(rules(json!({})));
    assert_eq!(lab.challenge(who(&p.me)).0, 404);
    let admin = lab.admin();
    assert_eq!((lab.create(&admin, "a", &p.me, 1).0, lab.create(&admin, "b", &p.other, 2).0), (201, 201));
    let me = lab.login(&p.me);
    let delete = |id: &str| lab.call("DELETE", &format!("/system/tenants/{id}"), &me, None).0;
    assert_eq!((delete("b"), delete("a")), (403, 200));

    let lab = Lab::new(rules(anyone("POST:/system/tenants/demo_*")));
    let me = lab.login(&p.me);
    assert_eq!((lab.create(&me, "demo_foo", &p.me, 1).0, lab.create(&me, "prod_foo", &p.me, 1).0), (201, 403));
}

// ts: SystemAdmin › POST /system/tenants/:tenantId creates tenant
// ts: SystemAdmin › TenantManager rejects tenant paths that escape the data directory
// ts: SystemAdmin › tenant registration stores $publicinfos in the server keybag, not config.json
// ts: SystemAdmin › POST /system/tenants/:tenantId is idempotent for the same $publicinfos key and rejects mismatches
// ts: SystemAdmin › public well-known fingerprints reflect stored keys and tenant deletion removes them
// ts: SystemAdmin › public well-known fingerprints return a stable not-found message for unknown tenants
// ts: SystemAdmin › tenant auth challenge includes tenant and server name when the tenant is unknown
// ts: SystemAdmin › GET /system/tenants lists tenants
// ts: SystemAdmin › PUT /system/tenants/:tenantId updates config
// ts: SystemAdmin › DELETE /system/tenants/:tenantId removes tenant
// ts: SystemAdmin › old /admin/register-tenant no longer exists
// ts: ExampleServer › should register a new tenant
// ts: ExampleServer › should reject duplicate tenant registration
// ts: ExampleServer › should reject registration with missing fields
// ts: ExampleServer › should list registered tenants
// ts: ExampleServer › should reject tenant registration with path traversal in tenantId
// ts: ExampleServer › should not leak file paths in errors
#[test]
fn tenants_are_created_changed_and_deleted() {
    let (lab, p) = (Lab::new(rules(json!({}))), people());
    let token = lab.admin();
    let r = lab.create(&token, "crud-test", &p.me, 9);
    assert_eq!((r.0, &r.1["success"], &r.1["tenantId"], &r.1["created"]), (201, &json!(true), &json!("crud-test"), &json!(true)));
    let config = lab.file("crud-test/config.json");
    assert_eq!((&config["publicInfosKey"], &config["defaultStoreType"]), (&Value::Null, &json!("sqlite")));
    assert_eq!(lab.stored_keys("crud-test"), [vec![9; 32]]);
    let r = lab.create(&token, "crud-test", &p.me, 9);
    assert_eq!((r.0, &r.1["success"], &r.1["created"]), (200, &json!(true), &json!(false)));
    assert_eq!(lab.create(&token, "crud-test", &p.me, 10).0, 409);
    assert_eq!(lab.stored_keys("crud-test"), [vec![9; 32]]);

    // As clients send it: encrypted for the server.
    let sealed = |to: &PrivateUserId| {
        let mut body = tenant_of(&p.me, 0);
        body.as_object_mut().unwrap().remove("publicInfosKey");
        body["encryptedPublicInfosKey"] = json!(b64(&seal_for(&to.user_encryption_key_pair.public_key, &[7; 32]).unwrap()));
        body["adminUsername"] = json!("CN=boss/O=test");
        body
    };
    assert_eq!(lab.call("POST", "/system/tenants/Sealed", &token, Some(sealed(&p.other))).0, 201);
    assert_eq!(
        (lab.stored_keys("sealed"), lab.file("sealed/config.json")["adminUsername"].clone()),
        (vec![vec![7; 32]], json!("CN=boss/O=test"))
    );
    assert_eq!(lab.call("POST", "/system/tenants/other", &token, Some(sealed(&p.me))).0, 400);

    let prints = |id: &str| lab.get(&format!("/.well-known/mindoodb-tenants/{id}/publicinfos-fingerprints"), "");
    assert_eq!(prints("crud-test").1["fingerprints"].as_array().unwrap().len(), 1);
    assert_ne!(prints("crud-test").1["fingerprints"], prints("sealed").1["fingerprints"]);
    let r = prints("missing-tenant");
    assert_eq!((r.0, error(&r)), (404, "Tenant not found on server"));
    let r = lab.call("POST", "/missing-tenant/auth/challenge", "", Some(json!({ "username": "cn=user/o=test" })));
    assert_eq!((r.0, error(&r)), (404, &*format!("Tenant missing-tenant not found on server {}", p.other.username)));

    for (id, field) in
        [("x", "adminSigningPublicKey"), ("x", "adminEncryptionPublicKey"), ("x", "publicInfosKey"), ("system", ""), ("..%2f..%2fetc", "")]
    {
        let mut body = tenant_of(&p.me, 1);
        body.as_object_mut().unwrap().remove(field);
        assert_eq!(lab.call("POST", &format!("/system/tenants/{id}"), &token, Some(body)).0, 400, "{id} {field}");
    }
    let r = lab.create(&token, &"a".repeat(65), &p.me, 1);
    assert_eq!(r.0, 400);
    assert!(!error(&r).contains('/') && !error(&r).is_empty(), "{r:?}");
    assert_ne!(lab.call("POST", "/system/tenants/../../../etc", &token, Some(tenant_of(&p.me, 1))).0, 201);
    let hub = Hub::open(&lab.dir, PW).unwrap();
    assert!(hub.set_store_type("../escape", "file").is_err() && hub.remove("../escape").is_err());

    // The tenant's administrator logs in, which opens the tenant.
    let into = |id: &str| {
        lab.call("POST", &format!("/{id}/auth/challenge"), "", Some(json!({ "signingPublicKey": p.me.user_signing_key_pair.public_key }))).0
    };
    assert_eq!(into("crud-test"), 200);
    let put = |id: &str, body: Value| lab.call("PUT", &format!("/system/tenants/{id}"), &token, Some(body));
    assert_eq!(put("crud-test", json!({ "defaultStoreType": "inmemory" })).1["success"], json!(true));
    assert_eq!(lab.file("crud-test/config.json")["defaultStoreType"], json!("inmemory"));
    assert_eq!((into("crud-test"), put("missing", json!({})).0, put("crud-test", json!({ "defaultStoreType": "x" })).0), (200, 404, 400));

    let delete = || lab.call("DELETE", "/system/tenants/crud-test", &token, None);
    assert_eq!((delete().0, delete().0), (200, 404));
    assert_eq!(lab.get("/system/tenants", &token).1, json!({ "tenants": ["sealed"] }));
    assert!(!lab.dir.join("crud-test").exists() && lab.stored_keys("crud-test").is_empty());
    assert_eq!((into("crud-test"), prints("crud-test").0), (404, 404));
    // The name is free again, also for somebody with another key.
    assert_eq!(lab.create(&token, "crud-test", &p.other, 10).0, 201);
    assert_eq!(lab.stored_keys("crud-test"), [vec![10; 32]]);
    assert_eq!(lab.call("POST", "/admin/register-tenant", "", Some(json!({ "tenantId": "should-fail" }))).0, 404);
}

#[test]
fn trusted_servers_take_effect_at_once() {
    let (lab, p) = (Lab::new(rules(json!({}))), people());
    let token = lab.admin();
    assert_eq!(lab.create(&token, "a", &p.admin, 1).0, 201);
    let into = || lab.call("POST", "/a/auth/challenge", "", Some(json!({ "signingPublicKey": p.me.user_signing_key_pair.public_key }))).0;
    let server = |more: Value| {
        let mut v = json!({ "name": "CN=peer", "signingPublicKey": p.me.user_signing_key_pair.public_key,
                            "encryptionPublicKey": p.me.user_encryption_key_pair.public_key });
        v.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        v
    };
    let add = |v: Value| lab.call("POST", "/system/trusted-servers", &token, Some(v));
    assert_eq!(into(), 404);
    for bad in [
        json!({ "url": "http://sync.example.com" }),
        json!({ "url": "https://127.0.0.1" }),
        json!({ "direction": "up" }),
        json!({ "role": 1 }),
        json!({ "name": "" }),
        json!({ "signingPublicKey": null }),
    ] {
        assert_eq!(add(server(bad.clone())).0, 400, "{bad}");
    }
    let full = server(json!({ "url": "https://sync.example.com", "direction": "pull", "role": "hub", "attachments": "lazy" }));
    assert_eq!((add(full.clone()).0, into()), (201, 200));
    assert_eq!(add(server(json!({ "name": "cn=PEER" }))).0, 409);
    assert_eq!(lab.get("/system/trusted-servers", &token), (200, json!({ "servers": [full] })));
    assert_eq!(lab.file("trusted-servers.json"), json!([full]));
    let remove = || lab.call("DELETE", "/system/trusted-servers/cn%3Dpeer", &token, None).0;
    assert_eq!((remove(), into(), remove()), (200, 404, 404));
}

// ts: SystemAdmin › GET /system/config returns current config
// ts: SystemAdmin › PUT /system/config with valid config updates immediately
// ts: SystemAdmin › PUT /system/config rejects self-lockout
// ts: SystemAdmin › PUT /system/config rejects invalid config body
// ts: SystemAdmin › PUT /system/config rejects wildcard principals on non-tenant routes
// ts: SystemAdmin › GET /system/config reflects updated config
// ts: SystemAdmin › GET /system/config/backups/:backupFile rejects invalid filenames
#[test]
fn the_configuration_can_be_changed_and_keeps_backups() {
    let (lab, p) = (Lab::new(rules(json!({}))), people());
    let token = lab.admin();
    let get = |path: &str| lab.get(path, &token);
    let put = |v: Value| lab.call("PUT", "/system/config", &token, Some(v));
    assert_eq!(get("/system/config"), (200, rules(json!({}))));
    assert_eq!(get("/system/config/backups").1, json!({ "backups": [] }));

    let both = json!({ "rateLimits": { "sync": { "windowMs": 120_000, "max": 2_000 } }, "capabilities": { "ALL:/system/*": [who(&p.admin), who(&p.me)] } });
    let r = put(both.clone());
    assert_eq!((r.0, &r.1["success"]), (200, &json!(true)));
    let file = r.1["backupFile"].as_str().unwrap();
    assert_eq!(lab.file(file), rules(json!({})));
    assert_eq!((lab.file("config.json"), get("/system/config").1), (both.clone(), both.clone()));
    let second = lab.login(&p.me);
    assert_eq!(lab.get("/system/tenants", &second).0, 200);
    let list = get("/system/config/backups").1;
    assert_eq!((list["backups"].as_array().unwrap().len(), &list["backups"][0]["file"]), (1, &json!(file)));
    assert_eq!(list["backups"][0]["createdAt"].as_str(), backup_time(file).as_deref());
    assert_eq!(get(&format!("/system/config/backups/{file}")).1, json!({ "file": file, "config": rules(json!({})) }));
    assert_eq!(get("/system/config/backups/config.2020-01-01T00-00-00.000Z.json").0, 404);
    for name in ["not-a-backup.json", "config.json", "server.identity.json", "..%2fconfig.2020-01-01T00-00-00.000Z.json"] {
        let r = get(&format!("/system/config/backups/{name}"));
        assert_eq!((r.0, error(&r)), (400, "Invalid config backup filename"), "{name}");
    }

    let mine = json!([who(&p.admin)]);
    let star = json!([{ "username": "*", "publicsignkey": "*" }]);
    for (bad, why) in [
        (json!({ "capabilities": { "GET:/system/tenants": [who(&p.me)] } }), "remove your own access"),
        (json!({ "notCapabilities": true }), "capabilities"),
        (json!({ "capabilities": { "INVALID": [] } }), "METHOD:PATH"),
        (json!({ "capabilities": { "HEAD:/system/*": [] } }), "invalid method"),
        (json!({ "capabilities": { "GET:system": [] } }), "must start with"),
        (json!({ "capabilities": { "ALL:/system/*": mine }, "rateLimits": { "sync": { "max": 0 } } }), "rateLimits.sync.max"),
        (json!({ "capabilities": { "ALL:/system/*": mine }, "cluster": { "role": "boss" } }), "cluster.role"),
        (
            json!({ "capabilities": { "ALL:/system/*": mine, "GET:/system/tenants": star } }),
            "wildcard principal \"*\" is only allowed for POST:/system/tenants/... rules",
        ),
        (
            json!({ "capabilities": { "ALL:/system/*": mine, "POST:/system/tenants/*": [{ "username": "*", "publicsignkey": "x" }] } }),
            "for both",
        ),
    ] {
        let r = put(bad);
        assert!(r.0 == 400 && error(&r).contains(why), "{why}: {r:?}");
    }
    assert_eq!(get("/system/config").1, both);
    // Whoever is no longer named is out at once, although the token is still good.
    assert_eq!(put(rules(json!({}))).0, 200);
    assert_eq!(lab.get("/system/tenants", &second).0, 403);
    assert_eq!(get("/system/config/backups").1["backups"].as_array().unwrap().len(), 2);
}

#[test]
fn times_are_written_as_javascript_does() {
    for (ms, text) in [
        (0, "1970-01-01T00:00:00.000Z"),
        (951_782_400_000, "2000-02-29T00:00:00.000Z"),
        (1_735_689_599_999, "2024-12-31T23:59:59.999Z"),
        (1_772_323_200_000, "2026-03-01T00:00:00.000Z"),
        (-1, "1969-12-31T23:59:59.999Z"),
    ] {
        assert_eq!(iso(ms), text);
    }
}

fn may(rules: Value, method: &str, path: &str, user: &str, key: &str) -> bool {
    Config::parse(&json!({ "capabilities": rules }), "test").unwrap().allows(method, path, user, key)
}
fn named(list: &[(&str, &str)]) -> Value {
    list.iter().map(|(u, k)| json!({ "username": u, "publicsignkey": k })).collect()
}

// ts: CapabilityMatcher › should allow exact path match
// ts: CapabilityMatcher › should deny different path
// ts: CapabilityMatcher › should match wildcard at end of path
// ts: CapabilityMatcher › should match prefix wildcard for tenant creation
// ts: CapabilityMatcher › wildcard should not match paths that don't start with prefix
// ts: CapabilityMatcher › should match any HTTP method
// ts: CapabilityMatcher › should only match specified method
// ts: CapabilityMatcher › should deny when no rules match
// ts: CapabilityMatcher › should deny with empty capabilities
// ts: CapabilityMatcher › should deny when username matches but key does not
// ts: CapabilityMatcher › should deny when key matches but username does not
// ts: CapabilityMatcher › should match usernames case-insensitively
// ts: CapabilityMatcher › trailing slashes should not match
// ts: CapabilityMatcher › method comparison should be case-insensitive
#[test]
fn a_rule_fits_by_method_path_name_and_key() {
    let one = |rule: &str, method: &str, path: &str| {
        may(json!({ rule: named(&[("CN=Admin/O=Org", "k1")]) }), method, path, "cn=admin/o=ORG", "k1")
    };
    for (rule, method, path, fits) in [
        ("GET:/system/tenants", "GET", "/system/tenants", true),
        ("GET:/system/tenants", "GET", "/system/tenants/", false),
        ("GET:/system/tenants", "GET", "/system/trusted-servers", false),
        ("GET:/system/tenants", "DELETE", "/system/tenants/x", false),
        ("ALL:/system/*", "GET", "/system/tenants", true),
        ("ALL:/system/*", "POST", "/system/tenants/x", true),
        ("ALL:/system/*", "PUT", "/system/tenants/x", true),
        ("ALL:/system/*", "DELETE", "/system/tenants/my-tenant/subresource/foo", true),
        ("POST:/system/tenants/company-*", "POST", "/system/tenants/company-acme", true),
        ("POST:/system/tenants/company-*", "POST", "/system/tenants/other-org", false),
        ("GET:/system/tenants/*", "GET", "/system/trusted-servers", false),
        ("POST:/system/tenants/*", "GET", "/system/tenants", false),
        ("POST:/system/tenants/*", "DELETE", "/system/tenants/x", false),
        ("post:/system/tenants/*", "POST", "/system/tenants/x", true),
        ("post:/system/tenants/*", "post", "/system/tenants/x", true),
        ("GET:/a*a", "GET", "/a", false),
        ("GET:/a*a", "GET", "/aa", true),
    ] {
        assert_eq!(one(rule, method, path), fits, "{rule} {method} {path}");
    }
    let all = || json!({ "ALL:/system/*": named(&[("admin", "k1")]) });
    assert!(!may(all(), "GET", "/system/tenants", "admin", "k2"));
    assert!(!may(all(), "GET", "/system/tenants", "other-user", "k1"));
    assert!(!may(json!({}), "GET", "/system/tenants", "anyone", "k1"));
}

// ts: CapabilityMatcher › should union principals from all matching rules
// ts: CapabilityMatcher › should allow access when any overlapping rule grants it
// ts: CapabilityMatcher › an auditor may read status, topology, jobs and audit
// ts: CapabilityMatcher › an auditor may not act
// ts: CapabilityMatcher › a cluster admin may both read and act
// ts: CapabilityMatcher › cluster capabilities do not leak into other /system routes
// ts: CapabilityMatcher › authorizes creation of a tenant (single segment)
// ts: CapabilityMatcher › does NOT authorize sub-resources of an existing tenant
// ts: CapabilityMatcher › does NOT authorize a non-creation method on the tenant path
// ts: CapabilityMatcher › an explicit (non-wildcard) principal is still bound to its rule path
// ts: CapabilityMatcher › should return true for existing principal
// ts: CapabilityMatcher › should return false for unknown principal
// ts: CapabilityMatcher › parses a tenant id and optional trailing slash
// ts: CapabilityMatcher › rejects collection, sub-resources, and unrelated paths
#[test]
fn rules_add_up() {
    let mix = || json!({ "ALL:/system/*": named(&[("super", "k1")]), "GET:/system/*": named(&[("reader", "k2")]), "POST:/system/tenants/*": named(&[("reader", "k2"), ("creator", "k3")]) });
    for (method, path, user, key, ok) in [
        ("POST", "/system/tenants/x", "super", "k1", true),
        ("POST", "/system/tenants/x", "creator", "k3", true),
        ("GET", "/system/tenants", "creator", "k3", false),
        ("GET", "/system/tenants", "reader", "k2", true),
        ("POST", "/system/tenants/x", "reader", "k2", true),
        ("DELETE", "/system/tenants/x", "reader", "k2", false),
        ("POST", "/system/tenants/x/subresource", "creator", "k3", true),
        ("POST", "/system/tenants/x", "other", "k2", false),
    ] {
        assert_eq!(may(mix(), method, path, user, key), ok, "{user} {method} {path}");
    }
    let cluster = |method: &str, path: &str, user: &str, key: &str| {
        let chief = named(&[("chief", "k2")]);
        let rules = json!({ "GET:/system/cluster/*": named(&[("auditor", "k1"), ("chief", "k2")]), "POST:/system/cluster/*": chief, "DELETE:/system/cluster/*": chief });
        may(rules, method, path, user, key)
    };
    for path in ["status", "status/tenants/acme", "topology", "jobs", "audit"] {
        assert!(cluster("GET", &format!("/system/cluster/{path}"), "auditor", "k1"), "{path}");
    }
    assert!(!cluster("POST", "/system/cluster/actions/pause", "auditor", "k1"));
    assert!(!cluster("DELETE", "/system/cluster/peers/CN=p1", "auditor", "k1"));
    assert!(cluster("GET", "/system/cluster/status", "chief", "k2") && cluster("POST", "/system/cluster/actions/sync", "chief", "k2"));
    assert!(!cluster("GET", "/system/tenants", "chief", "k2") && !cluster("POST", "/system/trusted-servers", "chief", "k2"));

    let open = |method: &str, path: &str| may(anyone("POST:/system/tenants/*"), method, path, "anyone", "k3");
    assert!(open("POST", "/system/tenants/new-tenant"));
    assert!(!open("POST", "/system/tenants/acme/subresource") && !open("POST", "/system/tenants/acme/subresource/item"));
    assert!(!open("DELETE", "/system/tenants/acme"));

    let c = Config::parse(&json!({ "capabilities": mix() }), "test").unwrap();
    assert!(c.knows("super", "k1") && c.knows("SUPER", "k1"));
    assert!(!c.knows("unknown", "k1") && !c.knows("super", "k2"));
    assert_eq!((tenant_in("/system/tenants/acme"), tenant_in("/system/tenants/acme/")), (Some("acme"), Some("acme")));
    for path in ["/system/tenants", "/system/tenants/", "/system/tenants/acme/subresource", "/system/config"] {
        assert_eq!(tenant_in(path), None);
    }
}

// ts: UrlSafety › blocks internal host %s
// ts: UrlSafety › allows public host %s
// ts: UrlSafety › accepts https public URL
// ts: UrlSafety › rejects http when https required
// ts: UrlSafety › rejects loopback even over https
// ts: UrlSafety › rejects the cloud metadata address
// ts: UrlSafety › rejects non-http(s) schemes
// ts: UrlSafety › allowPrivate + http permits localhost (dev)
// ts: UrlSafety › same scheme/host/port is same origin
// ts: UrlSafety › different host/scheme/port is cross origin
#[test]
fn other_servers_must_be_public() {
    let internal = "localhost foo.localhost service.local metadata.google.internal 127.0.0.1 127.5.5.5 0.0.0.0 10.1.2.3 172.16.0.1 \
                    172.31.255.255 192.168.1.1 169.254.169.254 100.64.0.1 ::1 fe80::1 fd00::1 ::ffff:127.0.0.1";
    for host in internal.split_whitespace() {
        assert!(peer_url::is_internal(host), "{host}");
    }
    for host in ["example.com", "sync.example.com", "8.8.8.8", "172.32.0.1", "192.169.0.1", "2606:4700:4700::1111"] {
        assert!(!peer_url::is_internal(host), "{host}");
    }
    let ok = |url: &str| peer_url::check(url, false).is_ok();
    assert!(ok("https://sync.example.com/path"));
    for url in "http://sync.example.com https://127.0.0.1:8443 https://localhost https://localhost. https://2130706433 https://0x7f.1 https://[::1] \
                https://[::ffff:10.0.0.1] https://169.254.169.254/latest/meta-data file:///etc/passwd ftp://example.com nonsense"
        .split_whitespace()
    {
        assert!(!ok(url), "{url}");
    }
    assert!(peer_url::check("http://localhost:3000", true).is_ok() && peer_url::check("ftp://localhost", true).is_err());
    let same = |a: &str, b: &str| peer_url::same_origin(&Url::parse(a).unwrap(), &Url::parse(b).unwrap());
    assert!(same("https://a.com/x", "https://a.com/y") && same("https://a.com:443/x", "https://a.com/y"));
    assert!(
        !same("https://a.com", "https://b.com") && !same("https://a.com", "http://a.com") && !same("https://a.com:8443", "https://a.com")
    );
}

// ts: SystemAdmin › allows requests from configured CORS origins and rejects others
// ts: SystemAdmin › without MINDOODB_CORS_ORIGIN the built-in Haven origins are allowed, others are not
#[test]
fn web_pages_from_known_places_only() {
    let allowed = |lab: &Lab, origin: &str| {
        let r = Request::builder().uri("/health").header("origin", origin).body(Body::empty()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let r = rt.block_on(lab.app.clone().oneshot(r)).unwrap();
        assert_eq!(r.status(), 200);
        r.headers().get("access-control-allow-origin").is_some_and(|v| v == origin)
    };
    let own = http::Options { origins: http::origins(Some("https://mindoodb-haven.pages.dev")), ..Default::default() };
    let lab = Lab::with(None, own);
    assert!(allowed(&lab, "https://mindoodb-haven.pages.dev"));
    assert!(!allowed(&lab, "https://evil.example.com"));
    let lab = Lab::with(None, Default::default());
    for origin in ["https://haven.mindoodb.com", "https://haven-ext.mindoodb.com", "https://mindoodb-haven-develop.pages.dev"] {
        assert!(allowed(&lab, origin), "{origin}");
    }
    assert!(!allowed(&lab, "https://evil.example.com"));
}

// ts: ExampleServer › GET /system/cluster/topology reports this node and its peers
// ts: ExampleServer › GET /system/cluster/status is healthy with no peers configured
// ts: ExampleServer › PATCH /system/cluster/peers rejects an unknown peer
// ts: ExampleServer › POST /system/cluster/peers stores url and role, and shows up in topology
// ts: ExampleServer › POST /system/cluster/peers rejects an invalid role
// ts: ExampleServer › a cluster action returns a job id and is written to the audit log
// ts: ExampleServer › an action against an unknown peer is rejected and audited as such
// ts: ExampleServer › DELETE /system/cluster/peers removes the peer
// ts: ExampleServer › an unknown signing key gets no challenge
// ts: ExampleServer › peer routes reject a system-admin token
#[test]
fn the_cluster_is_administered() {
    let lab = Lab::new(rules(json!({})));
    let token = lab.admin();
    let topology = || lab.get("/system/cluster/topology", &token).1;
    let name = &people().other.username;
    assert_eq!(topology(), json!({ "server": { "name": name, "role": "peer" }, "peers": [] }));
    let (status, v) = lab.get("/system/cluster/status", &token);
    assert_eq!((status, &v["health"], &v["peers"]), (200, &json!("ok"), &json!([])));
    assert_eq!(lab.get("/system/cluster/status", "").0, 401);
    let peer = "/system/cluster/peers/peer-1";
    assert_eq!(lab.call("PATCH", peer, &token, Some(json!({ "role": "hub" }))).0, 404);

    let body = json!({ "signingPublicKey": "s", "encryptionPublicKey": "e", "url": "https://peer1.example.com", "role": "hub", "attachments": "lazy" });
    assert_eq!(lab.call("POST", peer, &token, Some(body.clone())).0, 201);
    let expected = json!([{ "name": "peer-1", "url": "https://peer1.example.com", "role": "hub", "attachments": "lazy",
        "direction": "bidirectional", "sessionActive": false }]);
    assert_eq!(topology()["peers"], expected);
    assert_eq!(lab.get("/system/cluster/peers", &token).1["peers"], expected);
    for (field, bad) in [("role", "overlord"), ("direction", "up"), ("attachments", "some"), ("url", "http://localhost")] {
        let mut b = body.clone();
        b[field] = json!(bad);
        let r = lab.call("POST", "/system/cluster/peers/peer-2", &token, Some(b));
        assert_eq!(r.0, 400, "{field}");
        assert!(field == "url" || error(&r).contains(field), "{}", error(&r));
    }
    assert_eq!(lab.call("POST", "/system/cluster/peers/peer-2", &token, Some(json!({}))).0, 400);

    let act =
        |action: &str, peer: &str| lab.call("POST", &format!("/system/cluster/actions/{action}"), &token, Some(json!({ "peer": peer })));
    let last = || lab.get("/system/cluster/audit?limit=1", &token).1["records"][0].clone();
    let (status, v) = act("refresh-intersection", "peer-1");
    assert_eq!(status, 202);
    let r = last();
    assert_eq!([&r["action"], &r["jobId"], &r["outcome"]], [&json!("refresh-intersection"), &v["jobId"], &json!("accepted")]);
    assert_eq!(r["scope"], json!({ "peer": "peer-1" }));
    assert!(v["jobId"].is_string() && !r.to_string().contains("docId"));
    assert_eq!(act("sync", "nobody").0, 400);
    let r = last();
    assert_eq!([&r["action"], &r["outcome"], &r["jobId"]], [&json!("sync"), &json!("rejected"), &Value::Null]);
    assert_eq!(act("explode", "peer-1").0, 404);

    assert_eq!(lab.call("DELETE", peer, &token, None).0, 200);
    assert_eq!(lab.call("DELETE", peer, &token, None).0, 404);
    assert_eq!(topology()["peers"], json!([]));

    assert_eq!(lab.call("POST", "/system/peer/challenge", "", Some(json!({ "publicsignkey": "unknown" }))).0, 401);
    assert_eq!(lab.get("/system/peer/databases?tenantId=x", &token).0, 401);
}

// ts: ServerCoreInMemory › server info comes from the identity in the data store
// ts: ServerCoreInMemory › unknown tenants are rejected by the tenant guard
// ts: ServerCoreInMemory › register a tenant, authenticate its admin and read a store head
#[test]
fn a_tenant_from_first_to_last() {
    let (lab, p) = (Lab::new(rules(json!({}))), people());
    let info = lab.get("/.well-known/mindoodb-server-info", "").1;
    assert_eq!((&info["name"], &info["maxJsonRequestBodyBytes"]), (&json!(p.other.username), &json!(5 << 20)));
    assert_eq!(lab.call("POST", "/nope/auth/challenge", "", Some(json!({ "username": "x" }))).0, 404);
    let system = lab.admin();
    assert_eq!(lab.create(&system, "Core-Tenant", &p.admin, 1).0, 201);
    assert!(lab.file("core-tenant/config.json")["adminSigningPublicKey"].is_string());
    assert_eq!(lab.get("/system/tenants", &system).1["tenants"], json!(["core-tenant"]));

    let token = lab.member("core-tenant", &p.admin);
    let head = |token: &str| lab.call("POST", "/core-tenant/sync/docs/getStoreHead", token, Some(json!({ "dbId": "directory" })));
    let (status, v) = head(&token);
    assert!(status == 200 && v["head"]["maxReceiptOrder"].is_number(), "{v}");
    assert_eq!(head("").0, 401);
    assert_eq!(lab.call("DELETE", "/system/tenants/core-tenant", &system, None).0, 200);
    assert!(!lab.dir.join("core-tenant").exists());
    assert_eq!(head(&token).0, 404);
}

// ts: ServerCoreInMemory › parallel first requests share one tenant load and one server store
// ts: ServerCoreInMemory › idle tenants are unloaded and come back on the next request
#[test]
fn idle_tenants_are_unloaded() {
    let p = people();
    let lab = Lab::made(Some(rules(json!({}))), http::Options::default(), |_| ());
    let system = lab.admin();
    for id in ["idle", "volatile"] {
        assert_eq!(lab.create(&system, id, &p.admin, 1).0, 201);
    }
    let hub = lab.server.hub.clone();
    hub.set_store_type("volatile", "inmemory").unwrap();
    assert_eq!(hub.loaded(), 0);
    std::thread::scope(|s| {
        let all: Vec<_> = (0..6).map(|_| s.spawn(|| hub.host("idle").unwrap())).collect();
        let all: Vec<_> = all.into_iter().map(|t| t.join().unwrap()).collect();
        assert!(all.iter().all(|h| Arc::ptr_eq(h, &all[0])));
        let (a, b) = (all[0].store("notes", Kind::Docs).unwrap(), all[1].store("notes", Kind::Docs).unwrap());
        assert!(Arc::ptr_eq(&a, &b));
    });
    let (token, volatile) = (lab.member("idle", &p.admin), lab.member("volatile", &p.admin));
    let open = lab
        .call("POST", "/idle/auth/challenge", "", Some(json!({ "signingPublicKey": p.admin.user_signing_key_pair.public_key })))
        .1["challenge"]
        .clone();
    let head =
        |id: &str, token: &str| lab.call("POST", &format!("/{id}/sync/docs/getStoreHead"), token, Some(json!({ "dbId": "directory" }))).0;
    assert_eq!((head("idle", &token), head("volatile", &volatile), hub.loaded()), (200, 200, 2));

    // Used a moment ago, or right now.
    assert!(hub.unload_idle(60_000).is_empty());
    let busy = hub.host("idle").unwrap();
    assert!(hub.unload_idle(0).is_empty());
    drop(busy);
    // What is only in memory would be lost.
    assert_eq!((hub.unload_idle(0), hub.loaded()), (vec!["idle".to_string()], 1));
    assert!(hub.unload_idle(0).is_empty());

    // Who was signed in still is, and who was about to can go on.
    assert_eq!((head("idle", &token), hub.loaded()), (200, 2));
    hub.unload_idle(0);
    let answer = json!({ "challenge": open, "signature": b64(&p.admin_key.sign(&challenge_bytes(open.as_str().unwrap()).unwrap())) });
    assert_eq!(lab.call("POST", "/idle/auth/authenticate", "", Some(answer)).0, 200);
    // Not after a change of the tenant.
    hub.set_store_type("idle", "inmemory").unwrap();
    assert_eq!(head("idle", &token), 401);
}

/// Like the Node server: the type of the tenant, another one for some databases, and what is in
/// SQLite already stays there.
#[test]
fn stores_as_the_tenant_wants_them() {
    let p = people();
    let lab = Lab::made(Some(rules(json!({}))), http::Options::default(), |h| h.new_tenants = StoreType::Files);
    let system = lab.admin();
    assert_eq!(lab.create(&system, "files", &p.admin, 1).0, 201);
    let file = "files/config.json";
    assert_eq!(lab.file(file)["defaultStoreType"], json!("file"));
    let hub = lab.server.hub.clone();
    let has = |db: &str, name: &str| lab.dir.join(format!("files/stores/{db}/docs/{name}")).exists();
    let open = |db: &str| drop(hub.host("files").unwrap().store(db, Kind::Docs).unwrap());
    open("old");
    assert!(has("old", "entries") && !has("old", "store.db"));

    hub.set_store_type("files", "sqlite").unwrap();
    open("old");
    assert!(has("old", "store.db") && has("old", "legacy-file-store/entries"));
    hub.set_store_type("files", "file").unwrap();
    let change = |stores: Value| {
        let mut config = lab.file(file);
        config["databaseStores"] = stores;
        std::fs::write(lab.dir.join(file), config.to_string()).unwrap();
    };
    change(json!({ "small": { "storeType": "sqlite" }, "short": { "storeType": "inmemory" } }));
    ["old", "new", "small", "short"].into_iter().for_each(open);
    assert!(has("old", "store.db") && !has("old", "entries"));
    assert!(has("new", "entries") && !has("new", "store.db"));
    assert!(has("small", "store.db") && !lab.dir.join("files/stores/short").exists());
    // One of them would be lost.
    assert!(hub.unload_idle(0).is_empty());
    // The setting of the tenant does not take the others away.
    hub.set_store_type("files", "sqlite").unwrap();
    assert_eq!(lab.file(file)["databaseStores"]["short"]["storeType"], json!("inmemory"));
    change(json!({ "small": { "storeType": "paper" } }));
    hub.set_store_type("files", "file").unwrap();
    assert!(format!("{:#}", hub.host("files").err().unwrap()).contains("Unknown store type: paper"));
}

// ts: ServerSqliteStore › defaults new tenants to sqlite and accepts file, case-insensitively
// ts: ServerSqliteStore › rejects unknown values instead of silently using file
#[test]
fn how_new_tenants_are_kept() {
    let of = |v| StoreType::from_env(v);
    assert_eq!(of(Some(" SQLite ")).unwrap(), StoreType::Sqlite);
    assert_eq!((of(None).unwrap(), of(Some(" File ")).unwrap()), (StoreType::Sqlite, StoreType::Files));
    let e = of(Some("tape")).unwrap_err().to_string();
    assert_eq!(e, "MINDOODB_DEFAULT_STORE_TYPE must be one of file, sqlite, inmemory, got \"tape\"");
}
