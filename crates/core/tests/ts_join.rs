//! `MindooURI`, `JoinRequestUri`, `JoinFlow`, `CreateTenantIdentityUserKey` and the parts
//! of `BaseMindooTenantFactory` and `TenantSetupAdministrators` about new tenants.
mod common;
use common::*;
use mindoodb_core::crypto::{b64, fingerprint, rsa_wrap, unb64};
use mindoodb_core::join::{Approval, Delivery, JoinRequest, JoinResponse, NewTenant, SharedKey, SharedVersion, Welcome};
use mindoodb_core::keys::{KeyBag, DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::person::State;
use mindoodb_core::uri::{decode, decode_key_distribution, encode, is_uri};
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{Identity, Tenant};
use serde_json::json;
use std::sync::OnceLock;

const ALICE: &str = "cn=alice/o=acme";
const BOB: &str = "cn=bob/o=acme";
const ADMIN: &str = "cn=admin/o=acme";

/// Making keys is slow, so all tests use the same ones under different names. 0 is an
/// administrator, 1 works in the tenant, 2 to 4 want to join.
fn id(i: usize, name: &str) -> PrivateUserId {
    static P: [OnceLock<PrivateUserId>; 5] = [const { OnceLock::new() }; 5];
    PrivateUserId { username: name.into(), ..P[i].get_or_init(|| PrivateUserId::create("", PW).unwrap()).clone() }
}
/// With the keys of a person.
fn full(i: usize, name: &str) -> PrivateUserId {
    static P: [OnceLock<PrivateUserId>; 5] = [const { OnceLock::new() }; 5];
    let make = || {
        let mut u = id(i, "");
        u.ensure_user_key(PW).unwrap();
        u
    };
    PrivateUserId { username: name.into(), ..P[i].get_or_init(make).clone() }
}
fn admin() -> &'static Identity {
    static A: OnceLock<Identity> = OnceLock::new();
    A.get_or_init(|| id(0, ADMIN).unlock(PW).unwrap())
}
fn create_with(id_: &str, user: &PrivateUserId, keys: KeyBag) -> anyhow::Result<Tenant> {
    Tenant::create(new_tenant(id_, user, keys))
}
fn new_tenant<'a>(id_: &'a str, user: &'a PrivateUserId, keys: KeyBag) -> NewTenant<'a> {
    static ROOT: std::sync::OnceLock<PrivateUserId> = std::sync::OnceLock::new();
    NewTenant {
        id: id_,
        label: Some(" Join Lab "),
        admin: ROOT.get_or_init(|| id(0, ADMIN)),
        admin_password: PW,
        user,
        password: PW,
        keys,
        at: None.into(),
        admin_adds_devices: false,
        accept_old_entries: false,
    }
}
fn create() -> Tenant {
    let user = full(1, ALICE);
    create_with("acme", &user, user.new_key_bag(PW).unwrap()).unwrap()
}
fn approve(t: &Tenant, r: &JoinRequest) -> JoinResponse {
    t.approve_join(admin(), r, &Approval { admin_username: Some(ADMIN), ..Default::default() }).unwrap()
}
fn join(r: &JoinResponse, user: &PrivateUserId) -> anyhow::Result<Tenant> {
    Tenant::join(r, user, PW, user.new_key_bag(PW).unwrap(), None, None)
}
fn has(t: &Tenant, key: &str) -> bool {
    t.keys().get(t.id(), key).is_some()
}
fn sync(from: &Tenant, to: &Tenant, db: &str) {
    pull(&to.open_db(db).unwrap(), &from.open_db(db).unwrap());
}
/// What a device does after it joined.
fn settle(from: &Tenant, to: &Tenant) {
    sync(from, to, "directory");
    sync(from, to, "userdirectory");
    to.note_user_directory_fetched();
    assert_eq!(to.reconcile_user_keys(false).unwrap().state, State::Approved);
    to.reconcile_keys().unwrap();
}
fn signing(u: &PrivateUserId) -> &str {
    &u.user_signing_key_pair.public_key
}

// ---- MindooURI.test.ts

fn raw(kind: &str, text: &str) -> String {
    format!("mdb://{kind}/{}", b64(text.as_bytes()).replace('+', "-").replace('/', "_").trim_end_matches('='))
}

// ts: MindooURI › should encode a join-request payload
// ts: MindooURI › should encode a join-response payload
// ts: MindooURI › should roundtrip a join-request
// ts: MindooURI › should roundtrip a join-response
// ts: MindooURI › should handle payloads with unicode characters
// ts: MindooURI › should return true for valid join-request URI
// ts: MindooURI › should return true for valid join-response URI
#[test]
fn links_there_and_back() {
    let keys = json!([{ "keyId": "$publicinfos", "versions": [{ "createdAt": 2, "encryptedKey": { "ciphertext": "ct2", "iterations": 100000 } }] }]);
    let content = json!({ "v": 1, "username": "cn=müller/o=städte ÿ?>", "signingPublicKey": "pk", "encryptionPublicKey": "pk" });
    for (kind, content) in [("join-request", content), ("join-response", json!({ "v": 2, "tenantId": "acme", "encryptedDocKeys": keys }))] {
        let uri = encode(kind, &content).unwrap();
        assert!(uri.starts_with(&format!("mdb://{kind}/")) && is_uri(&uri));
        assert!(!uri.contains(['+', '=', ' ']) && uri.matches('/').count() == 3);
        let link = decode(&uri).unwrap();
        assert_eq!((link.kind.as_str(), json!(link.version), link.content), (kind, content["v"].clone(), content));
    }
}

// ts: MindooURI › should reject an invalid type
// ts: MindooURI › should reject a payload with v = 0
// ts: MindooURI › should reject a payload with non-integer v
// ts: MindooURI › should reject a payload without v field
// ts: MindooURI › should reject a string that does not start with mdb://
// ts: MindooURI › should reject a URI with no type/payload separator
// ts: MindooURI › should reject an unknown type
// ts: MindooURI › should reject an empty payload
// ts: MindooURI › should reject invalid base64url payload
// ts: MindooURI › should reject non-JSON payload
// ts: MindooURI › should reject a payload that is not an object
// ts: MindooURI › should return false for non-mdb URIs
// ts: MindooURI › should return false for malformed payload
#[test]
fn bad_links() {
    assert!(why(encode("invalid-type", &json!({ "v": 1 }))).contains("Invalid MindooDB URI type"));
    for bad in [json!({ "username": "x" }), json!({ "v": 0 }), json!({ "v": 1.5 }), json!({ "v": "1" })] {
        assert!(why(encode("join-request", &bad)).contains("must contain a \"v\" field"));
    }
    let r = "join-request";
    for (uri, message) in [
        ("https://example.com".to_string(), "must start with \"mdb://\""),
        (String::new(), "must start with"),
        ("mdb://".into(), "missing type/payload separator"),
        ("mdb://noslash".into(), "missing type/payload separator"),
        ("mdb://unknown-type/eyJ2IjoxfQ".into(), "Invalid MindooDB URI type"),
        ("mdb://join-request/".into(), "empty payload"),
        ("mdb://join-request/!!!invalid!!!".into(), "not valid"),
        ("mdb://join-request/not-base64!!!".into(), "not valid"),
        (raw(r, "not json"), "not valid JSON"),
        (raw(r, "[1,2,3]"), "must be a JSON object"),
        (raw(r, "{\"foo\":\"bar\"}"), "must contain a \"v\" field"),
    ] {
        assert!(why(decode(&uri)).contains(message), "{uri}");
        assert!(!is_uri(&uri));
    }
}

// ts: MindooURI › round-trips a full request through the URI
// ts: MindooURI › decodes via the generic decoder with the right type
// ts: MindooURI › rejects a non key-distribution URI
// ts: MindooURI › rejects a structurally invalid request payload
#[test]
fn key_distribution_links() {
    let (a, b) = ("aa".repeat(32), "bb".repeat(32));
    let request = json!({
        "v": 1, "tenantId": "acme", "keyId": "team-key", "title": "Team key",
        "keyVersions": [{ "createdAt": 1000, "fingerprint": a }, { "createdAt": 2000, "fingerprint": b }],
        "pushto": [{ "username": "CN=alice/O=acme", "username_hash": "h", "devices": { "aa:bb": { a.clone(): "w1", b.clone(): "w2" } } }],
        "pullfrom": [{ "username": "CN=mallory/O=acme", "username_hash": "m" }],
    });
    let uri = encode("key-distribution", &request).unwrap();
    assert_eq!(decode_key_distribution(&uri).unwrap(), request);
    let link = decode(&uri).unwrap();
    assert_eq!((link.kind.as_str(), link.version, &link.content["keyId"]), ("key-distribution", 1, &json!("team-key")));
    assert!(decode_key_distribution(&encode("join-request", &json!({ "v": 1 })).unwrap()).is_err());
    for bad in [json!({ "v": 1, "keyId": "" }), json!({ "v": 1, "keyId": "k", "keyVersions": [] })] {
        assert!(decode_key_distribution(&encode("key-distribution", &bad).unwrap()).is_err());
    }
}

// ---- JoinRequestUri.test.ts

fn pem(body: &str) -> String {
    let lines: Vec<String> = body.as_bytes().chunks(64).map(|c| String::from_utf8(c.to_vec()).unwrap()).collect();
    format!("-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----", lines.join("\n"))
}
fn body(n: u8) -> String {
    b64(&(0..n).map(|i| i.wrapping_mul(7)).collect::<Vec<_>>())
}
fn request() -> JoinRequest {
    JoinRequest {
        v: 1,
        username: Some("cn=user2/o=acme".into()),
        signing_public_key: pem(&body(44)),
        encryption_public_key: pem(&body(250)),
        label: None,
        user_public_key: None,
        device_self_grant_public_key: None,
        requested_doc_key_ids: None,
    }
}
fn again(r: &JoinRequest) -> JoinRequest {
    JoinRequest::from_uri(&r.to_uri().unwrap()).unwrap()
}

// ts: JoinRequestUri › restores both PEM keys byte for byte
// ts: JoinRequestUri › keeps a nameless request nameless (v2 semantics)
// ts: JoinRequestUri › round-trips the optional device label
// ts: JoinRequestUri › round-trips a directory-only key hint and implies $publicinfos
// ts: JoinRequestUri › omits the key hint when the requester did not name any keys
// ts: JoinRequestUri › emits the compact v3 transport version
// ts: JoinRequestUri › drops the PEM overhead from a realistic request
#[test]
fn compact_requests() {
    let r = request();
    assert_eq!(again(&r), r);
    let nameless = JoinRequest { v: 2, username: None, ..request() };
    assert_eq!(again(&nameless), nameless);
    let all = JoinRequest {
        label: Some("iPad".into()),
        user_public_key: Some(pem(&body(200))),
        device_self_grant_public_key: Some(pem(&body(40))),
        requested_doc_key_ids: Some(vec!["$publicinfos".into()]),
        ..request()
    };
    assert_eq!(again(&all), all);
    let hint = |ids: &[&str]| again(&JoinRequest { requested_doc_key_ids: Some(ids.iter().map(|i| i.to_string()).collect()), ..request() });
    assert_eq!(hint(&["notes", " notes ", "a b", ""]).requested_doc_key_ids.unwrap(), ["$publicinfos", "notes"]);
    assert_eq!(hint(&["a b"]).requested_doc_key_ids, None);
    let uri = r.to_uri().unwrap();
    assert_eq!(decode(&uri).unwrap().version, 3);
    assert!(encode("join-request", &json!(r)).unwrap().len() - uri.len() > 180);
}

// ts: JoinRequestUri › falls back to the verbose encoding rather than reformatting the key
// ts: JoinRequestUri › decodes a v1 request produced by an older client
// ts: JoinRequestUri › decodes a nameless v2 request
#[test]
fn verbose_requests() {
    let odd = JoinRequest { signing_public_key: pem(&body(44)).replace("\n-----END", "\n\n-----END"), ..request() };
    assert_eq!(decode(&odd.to_uri().unwrap()).unwrap().version, 1);
    assert_eq!(again(&odd), odd);
    for old in [request(), JoinRequest { v: 2, username: None, ..request() }] {
        assert_eq!(JoinRequest::from_uri(&encode("join-request", &json!(old)).unwrap()).unwrap(), old);
    }
}

// ts: JoinRequestUri › rejects an unknown future version instead of guessing
// ts: JoinRequestUri › rejects a non-base64 compact key
// ts: JoinRequestUri › rejects a compact payload with a missing key
// ts: JoinRequestUri › rejects a URI of a different type
#[test]
fn bad_requests() {
    for (content, message) in [
        (json!({ "v": 99, "s": "AAAA", "e": "AAAA" }), "Unsupported join request version 99"),
        (json!({ "v": 3, "s": "not base64!!", "e": "AAAA" }), "not a base64 public key body"),
        (json!({ "v": 3, "s": "AAAA" }), "missing \"e\""),
        (json!({ "v": 1, "signingPublicKey": "k" }), "missing \"encryptionPublicKey\""),
    ] {
        assert!(why(JoinRequest::from_uri(&encode("join-request", &content).unwrap())).contains(message));
    }
    assert!(why(JoinRequest::from_uri(&encode("join-response", &json!({ "v": 1 })).unwrap())).contains("expected \"join-request\""));
}

// ---- new tenants

// ts: JoinFlow › should create a tenant with all required artifacts
// ts: JoinFlow › should have the admin registered in the directory (admin's public key is trusted)
// ts: JoinFlow › should reject tenant ids that do not match server tenant id rules
// ts: BaseMindooTenantFactory › reuses existing identities when provided
// ts: BaseMindooTenantFactory › falls back to a fresh KeyBag when existingKeyBag is omitted
// ts: TenantSetupAdministrators › tenant creation records the admin with an encrypted name and its keys
#[test]
fn a_new_tenant() {
    let t = create();
    let (a, u) = (id(0, ADMIN), full(1, ALICE));
    assert_eq!((t.id(), t.root_admin(), t.user()), ("acme", signing(&a), &u.to_public()));
    assert_eq!(t.label().unwrap().as_deref(), Some("Join Lab"));
    assert!(has(&t, DEFAULT_KEY) && has(&t, PUBLIC_INFOS_KEY));
    assert!(t.key_versions(DEFAULT_KEY)[0].created_at > 0);
    let devices = t.user_devices(ALICE).unwrap();
    assert_eq!(
        (devices.len(), devices[0].signing_public_key.as_str(), devices[0].label.as_deref()),
        (1, signing(&u), Some("First device"))
    );
    assert_eq!(t.known_databases().unwrap(), ["directory", "userdirectory"]);
    assert!(!t.directory().unwrap().is_enforced());
    assert!(!t.require_signed_user_keys(admin()).unwrap().1, "already required");
    t.open_db("notes").unwrap().create(None, &[("a", json!(1))]).unwrap();

    let admins = t.administrators().unwrap();
    assert_eq!((admins.len(), admins[0].username.as_deref(), admins[0].devices.len()), (1, Some(ADMIN), 1));
    assert_eq!(admins[0].devices[0].signing_public_key, signing(&a));
    assert_eq!(admins[0].devices[0].encryption_public_key, a.user_encryption_key_pair.public_key);
    let stored = t.open_db("directory").unwrap().get("tenantsetup").unwrap().get("administrators").unwrap().unwrap();
    assert_eq!(stored[0]["username_encrypted_key"], DEFAULT_KEY);
    assert!(stored[0]["userKeyPairs"].is_array() && !stored.to_string().contains(ADMIN));
    // A server does not see the name.
    t.keys().delete("acme", DEFAULT_KEY);
    let seen = t.administrators().unwrap();
    assert_eq!((seen[0].username.as_ref(), seen[0].devices[0].signing_public_key.as_str()), (None, signing(&a)));

    let bad = create_with("Acme.Corp", &u, u.new_key_bag(PW).unwrap());
    assert!(why(bad).contains("must start with a letter or digit and contain only lowercase letters, digits, hyphens, and underscores"));
}

// ts: BaseMindooTenantFactory › mutates an existingKeyBag in place across two consecutive createTenant calls
#[test]
fn one_key_bag_for_two_tenants() {
    let u = full(1, ALICE);
    let a = create_with("tenant-a", &u, u.new_key_bag(PW).unwrap()).unwrap();
    let bag = a.keys().clone();
    let b = create_with("tenant-b", &u, bag).unwrap();
    let saved = b.keys().save().unwrap();
    let wrapping = mindoodb_core::keys::WrappingKey::derive(&u.user_encryption_key_pair.private_key, PW).unwrap();
    let back = KeyBag::load(wrapping, &saved).unwrap();
    for tenant in ["tenant-a", "tenant-b"] {
        for key in [DEFAULT_KEY, PUBLIC_INFOS_KEY] {
            assert!(back.get(tenant, key).is_some());
            assert_eq!(back.get(tenant, key), b.keys().get(tenant, key));
        }
    }
    assert_eq!(a.keys().get("tenant-a", DEFAULT_KEY), back.get("tenant-a", DEFAULT_KEY));
}

// ts: CreateTenantIdentityUserKey › empty live-bag password still wraps default to the existing identity pair
// ts: CreateTenantIdentityUserKey › refuses to mint a second pair when the identity User-Key cannot be opened
#[test]
fn the_key_of_the_first_user() {
    let t = create();
    let u = full(1, ALICE);
    let key = &u.user_key_pair.as_ref().unwrap().public_key;
    assert_eq!(t.local_user_key().as_ref(), Some(key));
    let wrap = t.wrap_key_for_user(DEFAULT_KEY, ALICE).unwrap().unwrap();
    assert_eq!(wrap.wraps.keys().collect::<Vec<_>>(), [&fingerprint(key)]);
    assert!(t.is_key_for_user_key(DEFAULT_KEY, ALICE).unwrap());
    let granted = t.device_self_grant(ALICE).unwrap().unwrap().signing_public_key;
    assert_eq!(granted, u.device_self_grant_key_pair.as_ref().unwrap().public_key);

    let mut locked = u.clone();
    locked.user_key_pair.as_mut().unwrap().private_key = full(2, "").user_signing_key_pair.private_key;
    let bag = locked.new_key_bag(PW).unwrap();
    assert!(why(create_with("acme", &locked, bag)).contains("second pair"));
}

// ---- JoinFlow.test.ts

// ts: JoinFlow › should create a JoinRequest object by default
// ts: JoinFlow › should create a JoinRequest object with format='object'
// ts: JoinFlow › should create a mdb://join-request/... URI with format='uri'
// ts: JoinFlow › should emit a nameless v2 request for an identity without a username
// ts: JoinFlow › should still emit a v1 request when the identity has a username
#[test]
fn requests_of_an_identity() {
    let (u, r) = (id(2, BOB), id(2, BOB).join_request(None));
    assert_eq!((r.v, r.username.as_deref(), r.signing_public_key.as_str()), (1, Some(BOB), signing(&u)));
    assert_eq!((&r.encryption_public_key, &r.user_public_key), (&u.user_encryption_key_pair.public_key, &None));
    assert_eq!(decode(&r.to_uri().unwrap()).unwrap().version, 3);
    assert_eq!(again(&r), r);
    let nameless = id(2, " ").join_request(Some(" "));
    assert_eq!((nameless.v, &nameless.username, &nameless.label), (2, &None, &None));
    let whole = full(2, BOB).join_request(Some(" laptop "));
    assert!(whole.user_public_key.is_some() && whole.device_self_grant_public_key.is_some() && whole.label.as_deref() == Some("laptop"));
    assert_eq!(again(&whole), whole);
}

// ts: JoinFlow › should produce a valid JoinResponse
// ts: JoinFlow › should register user2 in the directory
// ts: JoinFlow › stores a device-decryptable join bootstrap on the grant
// ts: JoinFlow › bootstrapTenantFromDelivery adopts username from wrappedJoinResponse
// ts: JoinFlow › should auto-publish acl_keydistribution_default for the joiner
#[test]
fn answer_to_a_request() {
    let t = create();
    let bob = full(2, BOB);
    let r = approve(&t, &bob.join_request(Some("laptop")));
    assert_eq!((r.v, r.tenant_id.as_str(), r.tenant_label.as_deref(), r.username.as_deref()), (3, "acme", Some("Join Lab"), Some(BOB)));
    let a = id(0, ADMIN);
    assert_eq!(
        (r.admin_signing_public_key.as_str(), &r.admin_encryption_public_key),
        (signing(&a), &a.user_encryption_key_pair.public_key)
    );
    assert_eq!((r.encrypted_doc_keys.len(), r.encrypted_doc_keys[0].key_id.as_str()), (1, PUBLIC_INFOS_KEY));
    assert_eq!(r.encrypted_doc_keys[0].versions.len(), 1);
    let device = t.device_by_signing_key(signing(&bob)).unwrap().unwrap();
    assert_eq!(t.user_devices(BOB).unwrap(), std::slice::from_ref(&device));

    let sealed = device.welcome().unwrap();
    let welcome: Welcome = serde_json::from_slice(&bob.unlock(PW).unwrap().open_sealed(&unb64(sealed).unwrap()).unwrap()).unwrap();
    assert_eq!(welcome, Welcome { username: BOB.into(), tenant_label: Some("Join Lab".into()), admin_username: Some(ADMIN.into()) });
    let key = t.keys().get("acme", PUBLIC_INFOS_KEY).unwrap().to_vec();
    let delivery = |to: &PrivateUserId| Delivery {
        tenant_id: "acme".into(),
        admin_signing_public_key: t.root_admin().into(),
        wrapped_public_infos_key: b64(&rsa_wrap(&to.user_encryption_key_pair.public_key, &key).unwrap()),
        wrapped_join_response: Some(sealed.into()),
        ..Default::default()
    };
    let nameless = full(2, "");
    let (found, w) = Tenant::from_delivery(&delivery(&bob), &nameless, PW, nameless.new_key_bag(PW).unwrap(), None).unwrap();
    assert_eq!((found.user().username.as_str(), w), (BOB, Some(welcome)));
    let eve = full(3, "");
    for d in [delivery(&bob), delivery(&eve)] {
        assert!(why(Tenant::from_delivery(&d, &eve, PW, eve.new_key_bag(PW).unwrap(), None)).contains("bound to a different device"));
    }

    let d = t.key_distributions().unwrap().remove(0);
    assert_eq!((d.key_id.as_str(), d.push_names.unwrap()), (DEFAULT_KEY, vec![ALICE.to_string(), BOB.into()]));
    assert_eq!(d.push_keys.len(), 2);
}

// ts: JoinFlow › rejects a join request that carries no userPublicKey
// ts: JoinFlow › should refuse to approve a nameless request without an override
// ts: JoinFlow › should refuse to approve a request without a device label
#[test]
fn requests_that_cannot_be_approved() {
    let t = create();
    let fail = |r: &JoinRequest| why(t.approve_join(admin(), r, &Approval::default()));
    assert!(fail(&id(2, "cn=eve/o=acme").join_request(Some("phone"))).contains("userPublicKey"));
    assert!(fail(&full(2, "").join_request(Some("phone"))).contains("carries no username"));
    assert!(fail(&full(2, BOB).join_request(None)).contains("Device label is required"));
    assert!(t.user_devices("cn=eve/o=acme").unwrap().is_empty() && t.user_devices(BOB).unwrap().is_empty());
}

// ts: JoinFlow › first device imports default via the User-Key after writing its wrap
// ts: JoinFlow › should allow both users to create, modify, and sync documents through a shared store
#[test]
fn both_work_together() {
    let t = create();
    let bob = full(2, BOB);
    // The answer goes by mail.
    let answer = JoinResponse::from_uri(&approve(&t, &again(&bob.join_request(Some("laptop")))).to_uri().unwrap()).unwrap();
    let b = join(&answer, &bob).unwrap();
    assert!(!has(&b, DEFAULT_KEY));
    settle(&t, &b);
    assert_eq!(b.keys().get("acme", DEFAULT_KEY), t.keys().get("acme", DEFAULT_KEY));

    let mine = t.open_db("todos").unwrap();
    let todo = mine.create(None, &[("title", json!("Buy groceries")), ("done", json!(false))]).unwrap();
    sync(&t, &b, "todos");
    let theirs = b.open_db("todos").unwrap();
    let mut seen = theirs.get(&todo.id).unwrap();
    assert_eq!((seen.get("title").unwrap(), seen.get("done").unwrap()), (Some(json!("Buy groceries")), Some(json!(false))));
    theirs.change(&mut seen, &[("done", json!(true))]).unwrap();
    sync(&b, &t, "todos");
    assert_eq!(mine.get(&todo.id).unwrap().get("done").unwrap(), Some(json!(true)));
}

/// Somebody tries again when the last step failed. What is there already is not written once more.
#[test]
fn approved_twice() {
    let t = create();
    let written = || ["directory", "userdirectory"].map(|db| t.open_db(db).unwrap().store().count().unwrap());
    let how = Approval { admin_username: Some(ADMIN), allow_self_grant: true, ..Default::default() };
    // A new person, another one, and a further device of the one who approves.
    for (i, name) in [(2, BOB), (3, "cn=eve/o=acme"), (4, ALICE)] {
        let user = full(i, name);
        let request = user.join_request(Some("laptop"));
        t.approve_join(admin(), &request, &how).unwrap();
        let before = written();
        for _ in 0..2 {
            let answer = t.approve_join(admin(), &request, &how).unwrap();
            assert_eq!(written(), before, "{name}");
            join(&answer, &user).unwrap();
        }
    }
    // Changes since then do count.
    let request = full(2, BOB).join_request(Some("laptop"));
    t.keys().create("acme", DEFAULT_KEY, None).unwrap();
    t.approve_join(admin(), &request, &how).unwrap();
    let d = t.key_distributions().unwrap().remove(0);
    assert_eq!(d.versions.len(), 2);
    assert!(d.push_keys.values().all(|k| k.as_object().unwrap().len() == 2));
}

// ts: JoinFlow › should export all versions for selected key ids and omit unselected default
#[test]
fn only_chosen_keys() {
    let t = create();
    for at in [1000, 2000] {
        t.keys().create("acme", "finance", Some(at)).unwrap();
    }
    let bob = full(2, BOB);
    let r =
        t.approve_join(admin(), &bob.join_request(Some("laptop")), &Approval { keys: Some(&["finance"]), ..Default::default() }).unwrap();
    assert_eq!(r.encrypted_doc_keys.iter().map(|k| k.key_id.as_str()).collect::<Vec<_>>(), [PUBLIC_INFOS_KEY]);
    assert_eq!(join(&r, &bob).unwrap().keys().key_ids("acme"), [PUBLIC_INFOS_KEY]);
    assert!(t.managed_keys(BOB).unwrap().is_empty());
}

// ts: JoinFlow › should reject joinTenant with wrong URI type
// ts: JoinFlow › should reject joinTenant with invalid URI
// ts: JoinFlow › should include adminUsername when provided
// ts: JoinFlow › should omit adminUsername when not provided
// ts: JoinFlow › should round-trip adminUsername through URI encoding
// ts: JoinFlow › rejects a join response on a device that did not create the request
#[test]
fn answers_as_links() {
    let t = create();
    let bob = full(2, BOB);
    let request = bob.join_request(Some("laptop"));
    assert!(why(JoinResponse::from_uri(&request.to_uri().unwrap())).contains("expected \"join-response\""));
    assert!(why(JoinResponse::from_uri("not-a-valid-uri")).contains("expected a JoinResponse"));
    let named = approve(&t, &request);
    assert_eq!(JoinResponse::from_uri(&named.to_uri().unwrap()).unwrap().admin_username.as_deref(), Some(ADMIN));
    let bare = t.approve_join(admin(), &request, &Approval::default()).unwrap();
    assert_eq!(bare.admin_username, None);
    assert!(why(join(&bare, &full(3, "cn=eve/o=acme"))).contains("bound to a different device"));
}

// ts: JoinFlow › should append a new device key pair when approving a join request for an already-registered username
// ts: JoinFlow › should register a nameless request under the supplied name and echo it back
// ts: JoinFlow › should turn a mistyped request into a second device when the admin corrects the name
#[test]
fn names_come_from_the_administrator() {
    let t = create();
    let named = Approval { username: Some(BOB), label: Some("desktop"), ..Default::default() };
    let first = full(2, "");
    let r = t.approve_join(admin(), &first.join_request(None), &named).unwrap();
    assert_eq!(r.username.as_deref(), Some(BOB));
    let b = join(&r, &first).unwrap();
    assert_eq!((b.user().username.as_str(), b.user().user_signing_public_key.as_str()), (BOB, signing(&first)));

    let second = full(3, "cn=bobb/o=acme");
    let r = t.approve_join(admin(), &second.join_request(Some("ignored")), &Approval { label: Some("ipad"), ..named }).unwrap();
    assert!(t.user_devices("cn=bobb/o=acme").unwrap().is_empty());
    let devices = t.user_devices(BOB).unwrap();
    let list: Vec<_> = devices.iter().map(|d| (d.signing_public_key.as_str(), d.label.as_deref().unwrap())).collect();
    assert_eq!(list, [(signing(&first), "desktop"), (signing(&second), "ipad")]);
    // Its own key does not become the person's.
    let published = t.published_user_key(BOB).unwrap().unwrap().public_key;
    assert_eq!(published, first.user_key_pair.unwrap().public_key);
    let b2 = join(&r, &second).unwrap();
    assert_eq!(b2.user().username, BOB);
    sync(&t, &b2, "directory");
    assert!(b2.open_db("shared-db").is_ok());
}

// ts: JoinFlow › still accepts a legacy v2 share-password join response
#[test]
fn answers_with_a_password() {
    let t = create();
    let bob = full(2, BOB);
    approve(&t, &bob.join_request(Some("laptop")));
    let version = |id: &str| {
        let key = t.keys().export("acme", id, 0, "shared-secret-789").unwrap().unwrap();
        SharedVersion { created_at: key.created_at, wrapped_key: None, encrypted_key: Some(key) }
    };
    let r = JoinResponse {
        v: 2,
        tenant_id: "acme".into(),
        admin_signing_public_key: t.root_admin().into(),
        admin_encryption_public_key: String::new(),
        username: Some(BOB.into()),
        encrypted_doc_keys: [PUBLIC_INFOS_KEY, DEFAULT_KEY].map(|k| SharedKey { key_id: k.into(), versions: vec![version(k)] }).into(),
        server_url: None,
        admin_username: None,
        tenant_label: None,
    };
    let r: JoinResponse = serde_json::from_value::<JoinResponse>(serde_json::to_value::<&JoinResponse>(&r).unwrap()).unwrap();
    let open = |password| Tenant::join(&r, &bob, PW, bob.new_key_bag(PW).unwrap(), password, None);
    assert!(why(open(None)).contains("requires a sharePassword"));
    assert!(open(Some("wrong")).is_err());
    let b = open(Some("shared-secret-789")).unwrap();
    assert_eq!(b.key_versions(DEFAULT_KEY), t.key_versions(DEFAULT_KEY));
    assert!(why(join(&JoinResponse { v: 4, ..r.clone() }, &bob)).contains("v2 or v3"));
}

// ts: TenantSetupAdministrators › approving a join request heals a tenant that has no administrators yet
#[test]
fn an_administrator_is_recorded_later() {
    // Set up step by step, as before there was such a record.
    let (t, p) = (tenant(), people());
    assert!(t.administrators().unwrap().is_empty());
    let a = Approval { admin_username: Some(ADMIN), ..Default::default() };
    t.approve_join(&p.admin_key, &full(2, BOB).join_request(Some("Bob Laptop")), &a).unwrap();
    let healed = t.administrators().unwrap();
    assert_eq!((healed.len(), healed[0].username.as_deref()), (1, Some(ADMIN)));
    assert_eq!(healed[0].devices[0].signing_public_key, admin_pem());
}

// ts: UserKeyGenerationSignature › carries the self-grant key in the join request and names it in the grant on approval
#[test]
fn a_new_person_may_add_devices() {
    let t = create();
    let bob = full(2, BOB);
    let request = again(&bob.join_request(Some("laptop")));
    let key = bob.device_self_grant_key_pair.unwrap().public_key;
    assert_eq!(request.device_self_grant_public_key.as_ref(), Some(&key));
    t.approve_join(admin(), &request, &Approval { allow_self_grant: true, ..Default::default() }).unwrap();
    let grant = t.device_self_grant(BOB).unwrap().unwrap();
    assert_eq!((&grant.signing_public_key, grant.revoked_at), (&key, None));
    t.set_device_self_grant(admin(), BOB, None).unwrap();
    let ended = t.device_self_grant(BOB).unwrap().unwrap();
    assert!(ended.signing_public_key == key && ended.revoked_at.unwrap() >= ended.granted_at);
}

// ts: JoinUserKeyWrap › wraps the current person's User-Key to the joining device
// ts: JoinUserKeyWrap › leaves another person's additional device pending until they wrap it
#[test]
fn who_gives_the_key_to_a_new_device() {
    let t = create();
    let phone = full(3, "");
    let named = |name| Approval { username: Some(name), label: Some("phone"), ..Default::default() };
    t.approve_join(admin(), &phone.join_request(None), &named(ALICE)).unwrap();
    assert!(t.pending_user_key_devices().unwrap().is_empty());
    let mine = t.open_db("userdirectory").unwrap();
    assert_eq!(mine.doc_ids(&["userkey"]).unwrap().len(), 1);
    assert!(t.devices_with_user_key().unwrap().iter().any(|d| d.signing_public_key == signing(&phone)));

    let t = create();
    let bob = full(2, BOB);
    let b = join(&approve(&t, &bob.join_request(Some("desk"))), &bob).unwrap();
    settle(&t, &b);
    sync(&b, &t, "userdirectory");
    t.approve_join(admin(), &phone.join_request(None), &named(BOB)).unwrap();
    assert!(t.pending_user_key_devices().unwrap().is_empty());
    settle(&t, &b);
    let waiting = b.pending_user_key_devices().unwrap();
    assert_eq!(waiting.iter().map(|d| d.label.as_deref()).collect::<Vec<_>>(), [Some("phone")]);
}

// ts: V2FormatFloorTenant › sets requireMetadataSignatureSince=now by default without activating ACL
// ts: V2FormatFloorTenant › leaves a tenant that already has a floor alone
// ts: V2FormatFloorTenant › writes no floor when requireV2Entries is false
// ts: V2FormatFloorTenant › lets an admin turn the floor on for a tenant created without it
#[test]
fn entries_must_be_signed_as_a_whole() {
    let before = mindoodb_core::now_ms();
    let t = create();
    let since = t.directory().unwrap().metadata_signature_since().unwrap();
    assert!((before..=mindoodb_core::now_ms()).contains(&since));
    let works = |t: &Tenant| {
        assert!(!t.directory().unwrap().is_enforced());
        let db = t.open_db("main").unwrap();
        let id = db.create(None, &[("title", serde_json::json!("hello"))]).unwrap().id;
        assert_eq!(db.get(&id).unwrap().get("title").unwrap(), Some("hello".into()));
    };
    works(&t);
    assert_eq!(t.require_signed_metadata(admin()).unwrap(), (since, false));

    let user = full(1, ALICE);
    let keys = user.new_key_bag(PW).unwrap();
    let t = Tenant::create(NewTenant { accept_old_entries: true, ..new_tenant("later", &user, keys) }).unwrap();
    assert_eq!(t.directory().unwrap().metadata_signature_since(), None);
    works(&t);
    let before = mindoodb_core::now_ms();
    let (since, is_new) = t.require_signed_metadata(admin()).unwrap();
    assert!(is_new && since >= before);
    assert_eq!(t.directory().unwrap().metadata_signature_since(), Some(since));
    works(&t);
    assert_eq!(t.require_signed_metadata(admin()).unwrap(), (since, false));
}
