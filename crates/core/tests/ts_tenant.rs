//! Ported from BaseMindooTenant, BaseMindooTenantFactory (openTenant),
//! PublicInfosKey and UsernameHashing.
use mindoodb_core::crypto::{sha256_hex, unb64, verify_ed25519};
use mindoodb_core::keys::{KeyBag, DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::people::Device;
use mindoodb_core::statement::*;
use mindoodb_core::trust::DIRECTORY_DB;
use mindoodb_core::{now_ms, Tenant};
use serde_json::{json, Value};
use std::path::PathBuf;

mod common;
use common::*;

fn is_hash(v: &Value) -> bool {
    v.as_str().is_some_and(|s| s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}
fn salted(name: &str) -> String {
    sha256_hex(format!("{T}/{}", name.to_lowercase()).as_bytes())
}
fn docs(t: &Tenant, form: &str) -> Vec<Value> {
    let db = t.open_db(DIRECTORY_DB).unwrap();
    let ids = db.store().doc_ids("", 1000).unwrap();
    ids.iter().map(|id| db.get(id).unwrap().to_json().unwrap()).filter(|v| v["form"] == form).collect()
}

// ts: BaseMindooTenant › should create a new tenant with factory, user ID and keyBag
// ts: BaseMindooTenant › should initialize tenant successfully
// ts: BaseMindooTenant › should return the correct tenant ID
// ts: BaseMindooTenant › should return the current user ID
#[test]
fn open_a_tenant() {
    let t = open_in(None);
    assert_eq!((t.id(), t.user()), (T, &people().me.to_public()));
    let p = people();
    assert!(Tenant::open(T, admin_pem(), &p.me, "wrong", bag(), None).is_err());
    let without_key = KeyBag::new(p.wrapping.clone());
    assert!(Tenant::open(T, admin_pem(), &p.me, PW, without_key, None).err().unwrap().to_string().contains("$publicinfos"));
}
// ts: BaseMindooTenantFactory › should reject opening tenant with admin identity as current user
// ts: BaseMindooTenantFactory › should prevent opening databases when admin identity is used as current user
#[test]
fn the_admin_is_not_a_user() {
    let e = Tenant::open(T, admin_pem(), &people().admin, PW, bag(), None).err().unwrap();
    assert!(e.to_string().contains("currentUser must not be the administration identity"));
}

// ts: BaseMindooTenant › should encrypt and decrypt payload with default key
// ts: BaseMindooTenant › should encrypt and decrypt different payloads correctly
// ts: BaseMindooTenant › should encrypt same payload differently each time (due to random IV)
// ts: BaseMindooTenant › should handle empty payload
// ts: BaseMindooTenant › should handle large payload
#[test]
fn encrypt_and_decrypt() {
    let t = open_in(None);
    let large: Vec<u8> = (0..10_000).map(|i| i as u8).collect();
    for plain in [b"Hello, World!".as_slice(), b"Second payload", b"", &large] {
        let (a, b) = (t.encrypt(plain, DEFAULT_KEY).unwrap(), t.encrypt(plain, DEFAULT_KEY).unwrap());
        assert!(a != b && a.len() > plain.len());
        assert_eq!((t.decrypt(&a, DEFAULT_KEY).unwrap(), t.decrypt(&b, DEFAULT_KEY).unwrap()), (plain.to_vec(), plain.to_vec()));
    }
}
// ts: BaseMindooTenant › should throw error when decrypting with wrong key ID
// ts: BaseMindooTenant › should throw error when decrypting corrupted data
#[test]
fn decrypt_what_does_not_fit() {
    let t = open_in(None);
    let sealed = t.encrypt(b"Test payload", DEFAULT_KEY).unwrap();
    assert!(t.decrypt(&sealed, "nonexistent-key").is_err() && t.decrypt(&sealed, PUBLIC_INFOS_KEY).is_err());
    assert!(t.decrypt(&[0; 20], DEFAULT_KEY).is_err());
}

// ts: BaseMindooTenant › should sign payload and verify signature
// ts: BaseMindooTenant › should reject signature for modified payload
// ts: BaseMindooTenant › should reject signature with wrong public key
// ts: BaseMindooTenant › should create different signatures for same payload (non-deterministic)
#[test]
fn sign_and_verify() {
    let (t, p) = (tenant(), people());
    let (sig, mine) = (t.sign(b"payload"), &p.me.user_signing_key_pair.public_key);
    assert!(t.verify(b"payload", &sig, mine).unwrap());
    assert!(!t.verify(b"other payload", &sig, mine).unwrap());
    assert_eq!(t.sign(b"payload"), sig);
    let other = &p.other.user_signing_key_pair.public_key;
    assert!(!t.verify(b"payload", &sig, other).unwrap());
    // A correct signature of a stranger, before and after they join.
    let theirs = p.other.unlock(PW).unwrap().sign(b"payload");
    assert!(!t.verify(b"payload", &theirs, other).unwrap());
    t.register_user(&p.admin_key, &p.other.to_public(), None).unwrap();
    assert!(t.verify(b"payload", &theirs, other).unwrap());
}
// ts: BaseMindooTenant › should reject signPayloadWithKey when claimed public key does not match private key
#[test]
fn nobody_signs_as_the_admin() {
    let mut fake = people().me.clone();
    fake.user_signing_key_pair.public_key = admin_pem().into();
    assert!(fake.unlock(PW).err().unwrap().to_string().contains("Signing key pair mismatch"));
}
// ts: BaseMindooTenant › should reject directory registerUser when a non-admin private key is supplied
#[test]
fn only_admins_register() {
    let (t, p) = (tenant(), people());
    let me = p.me.unlock(PW).unwrap();
    let before = t.open_db(DIRECTORY_DB).unwrap().store().count().unwrap();
    let results = [
        t.register_user(&me, &p.other.to_public(), None),
        t.revoke_user(&me, &p.me.username, None),
        t.add_to_group(&me, "g", &["x"]),
        t.open_db(DIRECTORY_DB).unwrap().create(None, &[("form", json!("x"))]).map(|_| ()),
    ];
    for r in results {
        assert!(r.unwrap_err().to_string().contains("Signing key pair mismatch"));
    }
    assert_eq!(t.open_db(DIRECTORY_DB).unwrap().store().count().unwrap(), before);
}

// ts: BaseMindooTenant › should open a database
// ts: BaseMindooTenant › should open multiple databases
// ts: BaseMindooTenant › should cache databases and return same instance
// ts: BaseMindooTenant › should open directory database
// ts: BaseMindooTenant › should open a database id containing dots
// ts: BaseMindooTenant › should open a database id containing uppercase letters
// ts: BaseMindooTenant › should open a database id containing underscores
#[test]
fn open_databases() {
    let t = tenant();
    let ids = ["test-database", "test.database", "TestDatabase", "test_database", DIRECTORY_DB];
    for id in ids {
        let db = t.open_db(id).unwrap();
        assert!(db.id() == id && std::ptr::eq(db.tenant(), &t) && db.is_same(&t.open_db(id).unwrap()));
    }
    assert!(!t.open_db(ids[0]).unwrap().is_same(&t.open_db(ids[1]).unwrap()));
}
// ts: BaseMindooTenant › should reject invalid database id %j
// ts: BaseMindooTenant › should reject invalid database ids during direct BaseMindooDB creation
#[test]
fn invalid_database_ids() {
    let t = tenant();
    for id in ["test database", "-test", ".test", "_test", "", "test$database", "../x"] {
        let e = t.open_db(id).err().unwrap().to_string();
        assert!(e.contains("contain only letters, digits, dots, hyphens, and underscores") || e.contains("required"), "{e}");
    }
}
// ts: BaseMindooTenant › opens time travel databases as isolated read-only snapshots
#[test]
fn time_travel() {
    let t = tenant();
    let live = t.open_db("timetravel").unwrap();
    let mut first = live.create(Some("first_doc"), &[("title", json!("one"))]).unwrap();
    let wait = || std::thread::sleep(std::time::Duration::from_millis(5));
    wait();
    let cutoff = now_ms();
    wait();
    live.create(Some("second_doc"), &[("title", json!("x"))]).unwrap();
    live.change(&mut first, &[("title", json!("two"))]).unwrap();

    let past = t.open_db_at("timetravel", cutoff).unwrap();
    assert!(past.is_read_only() && !past.is_same(&live) && live.is_same(&t.open_db("timetravel").unwrap()));
    assert_eq!(past.get("first_doc").unwrap().to_json().unwrap()["title"], "one");
    assert_eq!(live.get("first_doc").unwrap().to_json().unwrap()["title"], "two");
    assert!(past.get("second_doc").is_err() && live.get("second_doc").is_ok());
    assert!(past.create(Some("blocked"), &[("a", json!(1))]).err().unwrap().to_string().contains("read-only mode"));
    assert!(past.change(&mut first, &[("a", json!(1))]).is_err());
}
#[test]
fn documents_keep_every_kind_of_value() {
    let t = tenant();
    let db = t.open_db("values").unwrap();
    let v = json!({ "text": "Größe", "n": 3, "f": 1.5, "b": true, "z": null, "list": ["a", { "x": [1, 2] }, []], "map": { "k": "v" } });
    let fields: Vec<(&str, Value)> = v.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    let mut doc = db.create(Some("d"), &fields).unwrap();
    db.change(&mut doc, &[("list", json!(["b"]))]).unwrap();
    let got = db.get("d").unwrap().to_json().unwrap();
    for (k, v) in fields {
        assert_eq!(got[k], if k == "list" { json!(["b"]) } else { v });
    }
    // Again under the same id: the same document, changed.
    assert_eq!(db.create(Some("d"), &[("n", json!(4))]).unwrap().get("text").unwrap(), Some(json!("Größe")));
    assert_eq!(db.get("d").unwrap().get("n").unwrap(), Some(json!(4)));
    assert!(db.create(Some("Not-valid"), &[]).is_err());
}
#[test]
fn tenant_on_disk() {
    let dir = std::env::temp_dir().join(format!("mdbrs-tenant-{}", mindoodb_core::ids::uuid_v4()));
    {
        let t = open_in(Some(dir.clone()));
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        t.open_db("main").unwrap().create(Some("d"), &[("title", json!("kept"))]).unwrap();
    }
    let t = open_in(Some(dir.clone()));
    assert_eq!(t.open_db("main").unwrap().get("d").unwrap().to_json().unwrap()["title"], "kept");
    drop(t);
    std::fs::remove_dir_all(dir).unwrap();
}

// ts: PublicInfosKey › should be able to validate signing keys with only $publicinfos key
#[test]
fn servers_need_no_tenant_key() {
    let (t, p) = (tenant(), people());
    // Neither do documents it cannot read keep it from reading the others.
    t.change_settings(&p.admin_key, &[("tokenExpirationMinutes", json!(15))]).unwrap();
    let server = server_of(&t);
    assert_eq!((server.settings().unwrap(), server.directory().unwrap().unreadable.len()), (None, 1));
    assert!(server.is_trusted(admin_pem()).unwrap());
    assert!(server.is_trusted(&p.me.user_signing_key_pair.public_key).unwrap());
    assert!(!server.is_trusted(&p.other.user_signing_key_pair.public_key).unwrap());
    // Names and data stay closed to it.
    assert!(server.encrypt(b"x", DEFAULT_KEY).is_err());
    // An access rule it cannot read must not be skipped in silence.
    let (_, rule) =
        mindoodb_core::doc::Document::create_as("acl_rule_x", DEFAULT_KEY, &bag().ring(T), &p.admin_key, &[("form", json!("acl"))])
            .unwrap();
    server.open_db(DIRECTORY_DB).unwrap().store().put(&[rule]).unwrap();
    assert!(server.directory().is_err() && server.is_trusted(admin_pem()).is_err());
}
// ts: PublicInfosKey › grantaccess documents should have username_hash and user_details_encrypted
// ts: UsernameHashing › writes new grants with the salted, NFKC-normalized v3 hash and a version marker
#[test]
fn grants_hide_the_name() {
    let (t, me) = (tenant(), &people().me);
    let g = &t.grants(&me.username).unwrap()[0].1;
    assert!(is_hash(&g["username_hash"]) && g["username_hash_v"] == 3);
    assert_eq!(g["username_hash"], salted(&me.username));
    assert_ne!(g["username_hash"], sha256_hex(me.username.to_lowercase().as_bytes()));
    assert!(g["username"].is_null() && !g.to_string().to_lowercase().contains("testuser"));
    assert_eq!(g["userSigningPublicKey"], json!(me.user_signing_key_pair.public_key));
    assert_eq!(g["userEncryptionPublicKey"], json!(me.user_encryption_key_pair.public_key));
    let details = t.decrypt(&unb64(g["user_details_encrypted"].as_str().unwrap()).unwrap(), DEFAULT_KEY).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&details).unwrap(), json!({ "username": me.username }));
    // Rules for "*/O=testtenant" and "*" match in hash space.
    let ids = g["identity_hashes"].as_array().unwrap();
    assert!([&*me.username, "*/O=testtenant", "*"].iter().all(|n| ids.contains(&json!(salted(n)))));
}
/// Look-alike characters do not make a second user.
#[test]
fn names_are_normalized() {
    let (t, p) = (tenant(), people());
    let mut u = p.other.to_public();
    u.username = "CN=\u{ff34}estuser/O=testtenant".into();
    t.register_user(&p.admin_key, &u, None).unwrap();
    assert_eq!((t.grants(&p.me.username).unwrap().len(), t.user_devices(&p.me.username).unwrap().len()), (1, 2));
}
// ts: PublicInfosKey › username_hash should be deterministic (revoke and re-register produces same hash)
#[test]
fn revoke_and_register_again() {
    let (t, p) = (tenant(), people());
    let key = &p.me.user_signing_key_pair.public_key;
    let db = t.open_db("main").unwrap();
    t.revoke_user(&p.admin_key, &p.me.username, None).unwrap();
    assert!(!t.is_trusted(key).unwrap() && t.user_devices(&p.me.username).unwrap().is_empty());
    assert!(why(t.open_db("main")).starts_with("Device access revoked"));
    assert!(db.create(Some("d"), &[("a", json!(1))]).is_ok());
    assert!(db.get("d").is_err(), "a revoked device's entry must not count");
    t.register_user(&p.admin_key, &p.me.to_public(), None).unwrap();
    assert!(t.is_trusted(key).unwrap());
    let grants = t.grants(&p.me.username).unwrap();
    assert_eq!(grants.len(), 2);
    assert_eq!(grants[0].1["username_hash"], grants[1].1["username_hash"]);
    t.revoke_user(&p.admin_key, "CN=nobody/O=x", None).unwrap();
}
// ts: PublicInfosKey › should append a second device when registering same username with different keys
#[test]
fn second_device() {
    let (t, p) = (tenant(), people());
    let mut second = p.other.to_public();
    second.username = "CN=TESTUSER/O=TESTTENANT".into();
    t.register_user(&p.admin_key, &second, Some(" ipad ")).unwrap();
    let devices = t.user_devices("CN=testuser/O=testtenant").unwrap();
    let labels: Vec<_> = devices.iter().map(|d| d.label.as_deref().unwrap()).collect();
    assert_eq!(labels, ["desktop", "ipad"]);
    assert_eq!(docs(&t, "useroperation").len(), 1);
    let compact: String = second.user_signing_public_key.split_whitespace().collect();
    assert_eq!(t.device_by_signing_key(&compact).unwrap().unwrap().encryption_public_key, second.user_encryption_public_key);
    // Taking one away leaves the other.
    t.revoke_user(&p.admin_key, &p.me.username, Some(&[&second.user_signing_public_key])).unwrap();
    assert!(!t.is_trusted(&second.user_signing_public_key).unwrap());
    assert!(t.is_trusted(&p.me.user_signing_key_pair.public_key).unwrap());
}
// ts: PublicInfosKey › should skip re-registration of same user with same keys
#[test]
fn registering_twice_changes_nothing() {
    let (t, p) = (tenant(), people());
    let before = t.open_db(DIRECTORY_DB).unwrap().store().count().unwrap();
    let mut again = p.me.to_public();
    again.username = again.username.to_uppercase();
    t.register_user(&p.admin_key, &again, None).unwrap();
    assert_eq!(t.open_db(DIRECTORY_DB).unwrap().store().count().unwrap(), before);
}
// ts: UsernameHashing › still finds users stored under the legacy unsalted hash
#[test]
fn oldest_grant_form() {
    let (t, p) = (tenant(), people());
    let u = p.other.to_public();
    let hash = sha256_hex(u.username.to_lowercase().as_bytes());
    let fields = [
        ("form", json!("useroperation")),
        ("type", json!("grantaccess")),
        ("username_hash", json!(hash)),
        ("userSigningPublicKey", json!(u.user_signing_public_key)),
        ("userEncryptionPublicKey", json!(u.user_encryption_public_key)),
    ];
    write_as_admin(&t, "old_grant", &fields);
    assert_eq!(t.grants(&u.username).unwrap()[0].1["username_hash"], json!(hash));
    let devices = t.user_devices(&u.username).unwrap();
    assert_eq!(devices[0].signing_public_key, u.user_signing_public_key);
    assert!(t.is_trusted(&u.user_signing_public_key).unwrap());
    // Editing it writes the current form.
    t.revoke_user(&p.admin_key, &u.username, None).unwrap();
    assert!(!t.is_trusted(&u.user_signing_public_key).unwrap());
}
// ts: PublicInfosKey › group documents should have members_hashes and members_encrypted
// ts: PublicInfosKey › getGroupMembers should return decrypted member names
#[test]
fn groups() {
    let (t, admin) = (tenant(), &people().admin_key);
    let [alice, bob] = ["CN=alice/O=testtenant", "CN=bob/O=testtenant"];
    t.add_to_group(admin, "Developers", &[alice]).unwrap();
    t.add_to_group(admin, "developers", &[bob, &alice.to_uppercase()]).unwrap();
    assert_eq!(t.group_members("DEVELOPERS").unwrap(), [alice, bob]);
    let all = docs(&t, "group");
    assert_eq!((all.len(), &all[0]["groupName"], &all[0]["members"]), (1, &json!("developers"), &Value::Null));
    for list in ["members_hashes", "members_encrypted"] {
        assert_eq!(all[0][list].as_array().unwrap().len(), 2);
    }
    assert!(all[0]["members_hashes"].as_array().unwrap().iter().all(is_hash));
    t.remove_from_group(admin, "developers", &[alice, "CN=x"]).unwrap();
    assert_eq!((t.group_members("developers").unwrap(), t.groups().unwrap()), (vec![bob.to_string()], vec!["developers".to_string()]));
    assert!(t.group_members("none").unwrap().is_empty());
}

/// Two devices that choose the same id apart get one document.
// ts: CustomIdInitialChange › merges deterministically when applied into independent replicas
// ts: CustomIdInitialChange › loads into a fresh Automerge document with the empty MindooDoc shape
#[test]
fn documents_with_a_chosen_id_converge() {
    let (a, b) = (tenant(), tenant());
    let write = |t: &Tenant, field: &str| t.open_db("main").unwrap().create(Some("shared"), &[(field, json!("x"))]).unwrap();
    let (mut one, mut two) = (write(&a, "a"), write(&b, "b"));
    let first = |t: &Tenant| t.open_db("main").unwrap().store().all_ids().unwrap()[0].clone();
    assert_eq!(first(&a), first(&b));
    assert!(first(&a).ends_with("b55efb45769e62bff921fd6f4fbb325a446d788ded077ec2a625c32e7631a190"));
    use automerge::ReadDoc;
    one.am.merge(&mut two.am).unwrap();
    let v = one.to_json().unwrap();
    assert_eq!((&v["a"], &v["b"], &v["_attachments"]), (&json!("x"), &json!("x"), &json!([])));
    assert_eq!(one.am.get_all(automerge::ROOT, "_attachments").unwrap().len(), 1);
}

/// Writes a directory and its keys for interop/directory.cjs.
#[test]
#[ignore]
fn directory_for_typescript() {
    let dir = PathBuf::from(std::env::var("MDB_TENANT").unwrap());
    let plain = mindoodb_core::store::SqliteStores::plain(&dir);
    let (t, p) = (open_in(Some(dir.clone())).with_stores(Box::new(plain)), people());
    t.register_user(&p.admin_key, &p.me.to_public(), Some("desktop")).unwrap();
    t.register_user(&p.admin_key, &p.other.to_public(), None).unwrap();
    t.revoke_user(&p.admin_key, &p.other.username, None).unwrap();
    t.add_to_group(&p.admin_key, "Developers", &["CN=alice/O=x", "CN=bob/O=x"]).unwrap();
    t.remove_from_group(&p.admin_key, "developers", &["CN=alice/O=x"]).unwrap();
    t.open_db("main").unwrap().create(Some("d"), &[("title", json!("from Rust")), ("list", json!(["a", { "b": 1 }]))]).unwrap();
    t.set_label(&p.admin_key, "Acme").unwrap();
    let admin = Device::new(admin_pem(), &p.admin.user_encryption_key_pair.public_key, None);
    t.add_administrator(&p.admin_key, &p.admin.username, &[admin]).unwrap();
    t.change_db_settings(&p.admin_key, "main", &[("maxDocuments", json!(7))]).unwrap();
    let info = json!({ "tenantId": T, "password": PW, "admin": p.admin, "me": p.me, "other": p.other });
    std::fs::write(dir.join("info.json"), info.to_string()).unwrap();
}

// ---- DomainStatement.test.ts

// ts: DomainStatement › prefixes the domain and a NUL separator
// ts: DomainStatement › cannot collide with the store-entry signing layout
// ts: DomainStatement › cannot be steered into another domain by a crafted statement
// ts: DomainStatement › rejects domain %p
// ts: DomainStatement › rejects an oversized statement
// ts: DomainStatement › accepts only the declared domains
#[test]
fn bytes_of_a_statement() {
    let signed = statement_bytes(SEAL, b"{}").unwrap();
    assert_eq!(signed, b"mindoodb-seal/v1\0{}");
    let t = tenant();
    let doc = t.open_db("main").unwrap().create(None, &[]).unwrap();
    let entry = t.open_db("main").unwrap().store().doc_entries(&doc.id).unwrap()[0].meta.signing_bytes().unwrap();
    assert!(entry[0] == 1 && signed[0] != 1);
    // One that names a purpose itself still gets the real one in front.
    assert_eq!(statement_bytes(SEAL, &signed).unwrap(), [b"mindoodb-seal/v1\0", &signed[..]].concat());
    for purpose in ["", "mindoodb-seal", "mindoodb-seal/v2", "auth-challenge", "../seal", "whatever"] {
        assert!(!is_known_purpose(purpose));
        assert!(statement_bytes(purpose, b"x").unwrap_err().is::<UnknownPurpose>());
    }
    assert!(is_known_purpose(SEAL));
    assert!(statement_bytes(SEAL, &vec![0; MAX_STATEMENT + 1]).unwrap_err().to_string().contains("too large"));
}
// ts: DomainStatement › signs a statement that verifies against the author's key
// ts: DomainStatement › fails verification when the statement is altered by one byte
// ts: DomainStatement › refuses to sign under an unlisted domain
// ts: DomainStatement › does not produce a signature valid over the bare statement
#[test]
fn signing_a_statement() {
    let t = tenant();
    let (me, text) = (&t.user().user_signing_public_key, br#"{"version":1,"kind":"page"}"#);
    let signature = t.sign_statement(SEAL, text).unwrap();
    assert!(verify_statement(SEAL, text, &signature, me).unwrap());
    assert!(!verify_statement(SEAL, br#"{"version":2,"kind":"page"}"#, &signature, me).unwrap());
    assert!(!verify_statement(SEAL, text, &signature, "no key").unwrap());
    assert!(t.sign_statement("attacker-chosen", b"{}").unwrap_err().is::<UnknownPurpose>());
    assert!(!verify_ed25519(me, text, &signature).unwrap());
    assert!(verify_ed25519(me, &statement_bytes(SEAL, text).unwrap(), &signature).unwrap());
}
