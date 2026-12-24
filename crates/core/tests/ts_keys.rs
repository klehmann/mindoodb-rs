//! Ported from KeyBag and canonicalUsername. tests/keybag.json and
//! tests/names.json come from the TypeScript code (interop/vectors.cjs).
use mindoodb_core::crypto::{b64, lock_key, unb64, EncryptedPrivateKey, PBKDF2_ITERATIONS};
use mindoodb_core::keys::*;
use mindoodb_core::{names, now_ms};
use serde_json::{json, Value};
use std::sync::OnceLock;

const T: &str = "testtenant";
const PW: &str = "keypassword123";

fn user_key() -> EncryptedPrivateKey {
    serde_json::from_value(json!({ "ciphertext": "", "iv": "", "tag": "", "salt": "BwcHBwcHBwcHBwcHBwcHBw==" })).unwrap()
}
/// Derived once: that is the slow part.
fn wrapping() -> WrappingKey {
    static KEY: OnceLock<WrappingKey> = OnceLock::new();
    KEY.get_or_init(|| WrappingKey::derive(&user_key(), "userpassword123").unwrap()).clone()
}
fn bag() -> KeyBag {
    KeyBag::new(wrapping())
}
/// A bag with versions of one key: (byte, time).
fn with(id: &str, versions: &[(u8, Option<i64>)]) -> KeyBag {
    let mut b = bag();
    for (k, at) in versions {
        b.set(T, id, vec![*k], *at).unwrap();
    }
    b
}
fn all(b: &KeyBag, id: &str) -> Vec<Vec<u8>> {
    b.versions(T, id).iter().map(|v| v.key.clone()).collect()
}
fn reload(b: &KeyBag) -> KeyBag {
    KeyBag::load(wrapping(), &b.save().unwrap()).unwrap()
}
/// A saved bag with any content, as older versions may have written it.
fn load_raw(content: Value) -> KeyBag {
    // The wrapping key is private, so derive it the documented way.
    let salt = [unb64(&user_key().salt).unwrap(), b"key-bag-encryption".to_vec()].concat();
    let key = mindoodb_core::crypto::derive_key("userpassword123:key-bag-encryption", &salt, PBKDF2_ITERATIONS);
    let sealed = mindoodb_core::crypto::aes_seal(&key, &[3; 12], content.to_string().as_bytes()).unwrap();
    let (data, tag) = sealed.split_at(sealed.len() - 16);
    KeyBag::load(wrapping(), &[&[3; 12], tag, data].concat()).unwrap()
}

// ts: KeyBag › should create a KeyBag instance with user encryption key
// ts: KeyBag › should return empty array for empty key bag
// ts: KeyBag › should return null for non-existent key
// ts: KeyBag › should return empty array for non-existent key
#[test]
fn new_bag_is_empty() {
    let b = bag();
    assert!(b.scoped_ids().is_empty() && b.get(T, "nope").is_none() && b.versions(T, "nope").is_empty());
}
// ts: KeyBag › ignores guest share keys, so a secured message does not void every warm-start skip
#[test]
fn fingerprint_ignores_guest_shares() {
    let mut b = with("named", &[(1, None)]);
    let before = b.fingerprint(T);
    b.set(T, "gshare_0123456789abcdef01234567", vec![2], None).unwrap();
    assert_eq!(b.fingerprint(T), before);
    b.set("other-tenant", "x", vec![2], None).unwrap();
    assert_eq!(b.fingerprint(T), before);
    b.set(T, "other", vec![3], None).unwrap();
    assert_ne!(b.fingerprint(T), before);
}
// ts: KeyBag › should set and get a key
// ts: KeyBag › should set and get a key with createdAt timestamp
// ts: KeyBag › should return single key when only one exists
#[test]
fn set_and_get() {
    for at in [None, Some(now_ms())] {
        let b = with("k", &[(42, at)]);
        assert_eq!(b.get(T, "k"), Some(&[42][..]));
        assert_eq!(all(&b, "k"), [[42]]);
    }
}
// ts: KeyBag › should support multiple keys per keyId (key rotation)
// ts: KeyBag › should return newest key when multiple keys have timestamps
// ts: KeyBag › should return all keys for a keyId sorted by createdAt (newest first)
#[test]
fn newest_key_first() {
    let b = with("k", &[(1, Some(100)), (2, Some(300)), (3, Some(200))]);
    assert_eq!(b.get(T, "k"), Some(&[2][..]));
    assert_eq!(all(&b, "k"), [[2], [3], [1]]);
}
// ts: KeyBag › should handle keys without timestamps (returns first)
// ts: KeyBag › should handle mixed keys with and without timestamps
#[test]
fn keys_without_time() {
    assert_eq!(all(&with("k", &[(1, None), (2, None)]), "k"), [[1], [2]]);
    assert_eq!(all(&with("k", &[(1, None), (2, Some(2000)), (3, None)]), "k"), [[2], [1], [3]]);
}
// ts: KeyBag › should create and store a tenant key without password wrapper
// ts: KeyBag › should create and store a doc key without password wrapper
#[test]
fn create_keys() {
    let mut b = bag();
    b.create("tenant-a", DEFAULT_KEY, None).unwrap();
    b.create(T, "doc-key-a", None).unwrap();
    let (x, y) = (b.get("tenant-a", DEFAULT_KEY).unwrap(), b.get(T, "doc-key-a").unwrap());
    assert_eq!((x.len(), y.len()), (32, 32));
    assert_ne!(x, y);
    assert!(b.create(T, "", None).is_err());
}

// ts: KeyBag › should decrypt and import an encrypted key
// ts: KeyBag › should encrypt and export a key
// ts: KeyBag › should preserve createdAt timestamp when exporting
// ts: KeyBag › should preserve createdAt timestamp when importing
// ts: KeyBag › should round-trip: export and import back
// ts: KeyBag › should round-trip with createdAt timestamp
// ts: KeyBag › should stamp addedAt when importing a password-wrapped key
#[test]
fn export_and_import() {
    for at in [None, Some(5000)] {
        let mut b = with("k", &[(1, at)]);
        let out = b.export(T, "k", 0, PW).unwrap().unwrap();
        assert_eq!((out.created_at, &out.iterations), (at, &json!(310_000)));
        b.delete(T, "k");
        assert!(b.get(T, "k").is_none());
        let before = now_ms();
        b.import(T, "k", &out, PW).unwrap();
        let v = b.versions(T, "k")[0];
        assert_eq!((v.key.as_slice(), v.created_at), (&[1][..], at));
        assert!(v.added_at.unwrap() >= before);
    }
}
// ts: KeyBag › should support importing multiple versions of the same key
#[test]
fn import_two_versions() {
    let a = with("k", &[(1, Some(1000)), (2, Some(2000))]);
    let mut b = bag();
    for v in [1, 0] {
        b.import(T, "k", &a.export(T, "k", v, PW).unwrap().unwrap(), PW).unwrap();
    }
    assert_eq!(all(&b, "k"), [[2], [1]]);
}
// ts: KeyBag › should throw error with wrong password
#[test]
fn import_with_a_wrong_password() {
    let out = with("k", &[(1, None)]).export(T, "k", 0, PW).unwrap().unwrap();
    let mut b = bag();
    assert!(b.import(T, "k", &out, "wrongpassword123").is_err());
    // An export opens only as the key it was made for.
    assert!(b.import(T, "other", &out, PW).is_err());
    assert!(b.import("other-tenant", "k", &out, PW).is_err());
    assert!(b.scoped_ids().is_empty());
}
// ts: KeyBag › should return null for non-existent key
#[test]
fn export_of_an_unknown_key() {
    let b = with("k", &[(1, None)]);
    assert!(b.export(T, "nope", 0, PW).unwrap().is_none() && b.export(T, "k", 1, PW).unwrap().is_none());
}
// ts: KeyBag › should export newest key when multiple keys exist
// ts: KeyBag › should export a specific key version
#[test]
fn export_a_version() {
    let a = with("k", &[(1, Some(1000)), (2, Some(2000))]);
    assert_eq!(a.export(T, "k", 0, PW).unwrap().unwrap().created_at, Some(2000));
    let old = a.export(T, "k", 1, PW).unwrap().unwrap();
    let mut b = bag();
    b.import(T, "k", &old, PW).unwrap();
    assert_eq!((b.get(T, "k"), old.created_at), (Some(&[1][..]), Some(1000)));
}
// ts: KeyBag › should produce different encrypted output each time (due to random salt/IV)
// ts: KeyBag › skips re-importing identical key bytes (join-retry safe)
#[test]
fn exports_differ_and_import_once() {
    let a = with("k", &[(1, None)]);
    let (x, y) = (a.export(T, "k", 0, PW).unwrap().unwrap(), a.export(T, "k", 0, PW).unwrap().unwrap());
    assert!(x.salt != y.salt && x.iv != y.iv);
    let mut b = bag();
    for e in [&x, &y, &x] {
        b.import(T, "k", e, PW).unwrap();
    }
    assert_eq!(all(&b, "k"), [[1]]);
    assert_eq!(b.cursor(), 1);
}

// ts: KeyBag › should delete a key
// ts: KeyBag › should delete all versions of a key
// ts: KeyBag › should not throw when deleting non-existent key
#[test]
fn delete_a_key() {
    let mut b = with("k", &[(1, Some(1000)), (2, Some(2000))]);
    b.delete(T, "nope");
    assert_eq!(all(&b, "k").len(), 2);
    b.delete(T, "k");
    assert!(b.get(T, "k").is_none() && b.versions(T, "k").is_empty());
}
// ts: KeyBag › should list all key IDs
// ts: KeyBag › should not list deleted keys
#[test]
fn list_ids() {
    let mut b = bag();
    for k in ["key1", "key2", "key3"] {
        b.set(T, k, vec![1], None).unwrap();
    }
    assert_eq!(b.scoped_ids(), ["doc:testtenant:key1", "doc:testtenant:key2", "doc:testtenant:key3"]);
    b.delete(T, "key2");
    assert_eq!(b.key_ids(T), ["key1", "key3"]);
}
#[test]
fn delete_a_tenant() {
    let mut b = with("k", &[(1, None)]);
    b.set("other", "k", vec![1], None).unwrap();
    b.delete_tenant(T);
    assert_eq!(b.scoped_ids(), ["doc:other:k"]);
}
#[test]
fn changes_are_counted() {
    let mut b = with("k", &[(1, None), (2, None)]);
    let at = b.cursor();
    b.delete_version(T, "k", 0);
    b.delete(T, "k");
    let left: Vec<_> = b.changes_since(at).iter().map(|c| (c.seq, c.added, c.versions_left)).collect();
    assert_eq!(left, [(3, false, 1), (4, false, 0)]);
    assert!(b.changes_since(b.cursor()).is_empty());
}

// ts: KeyBag › should clone key entries in memory
// ts: KeyBag › should keep clone independent from original mutations
// ts: KeyBag › clones a wrapping-key bag without re-derivation
#[test]
fn clone_is_independent() {
    let mut a = with("doc-1", &[(9, Some(1000))]);
    let copy = a.clone();
    a.delete(T, "doc-1");
    a.set(T, "doc-2", vec![8], None).unwrap();
    assert_eq!((copy.get(T, "doc-1"), copy.get(T, "doc-2")), (Some(&[9][..]), None));
    assert_eq!((a.get(T, "doc-1"), a.get(T, "doc-2")), (None, Some(&[8][..])));
    assert_eq!(reload(&copy).get(T, "doc-1"), Some(&[9][..]));
}

// ts: KeyBag › should save and load an empty key bag
// ts: KeyBag › should save and load keys
// ts: KeyBag › should preserve createdAt timestamps when saving and loading
// ts: KeyBag › should save and load multiple versions of the same key
// ts: KeyBag › should handle save/load with encrypted keys
#[test]
fn save_and_load() {
    assert!(reload(&bag()).scoped_ids().is_empty());
    let mut b = with("k", &[(1, Some(1000)), (3, Some(3000)), (2, Some(2000))]);
    b.set(T, "other", vec![7, 8, 9], None).unwrap();
    let c = reload(&b);
    assert_eq!(all(&c, "k"), [[3], [2], [1]]);
    assert_eq!(c.details(), b.details());
}
// ts: KeyBag › should collapse duplicate key material versions on load
// ts: KeyBag › should keep the oldest addedAt when collapsing duplicate versions on load
#[test]
fn repeated_keys_are_merged() {
    let v = |k: u8, at: i64, added: Option<i64>| json!({ "key": b64(&[k]), "createdAt": at, "addedAt": added });
    let b = load_raw(json!([["doc:testtenant:k", [v(9, 1000, None), v(9, 2000, Some(5000)), v(9, 1500, Some(1000)), v(1, 3000, None)]]]));
    let got: Vec<_> = b.versions(T, "k").iter().map(|v| (v.key[0], v.created_at, v.added_at)).collect();
    assert_eq!(got, [(1, Some(3000), None), (9, Some(2000), Some(1000))]);
}
// ts: KeyBag › should preserve addedAt across save and load
// ts: KeyBag › should stamp addedAt when a version is written and keep a supplied stamp
#[test]
fn arrival_time() {
    let before = now_ms();
    let mut b = with("stamped", &[(1, None)]);
    b.set_added(T, "copied", Version { key: vec![2], created_at: Some(3000), added_at: Some(1234) }).unwrap();
    let b = reload(&b);
    let stamped = b.versions(T, "stamped")[0];
    assert_eq!(stamped.created_at, None);
    assert!((before..=now_ms()).contains(&stamped.added_at.unwrap()));
    assert_eq!(b.versions(T, "copied")[0].added_at, Some(1234));
}
// ts: KeyBag › should leave versions stored before addedAt existed without a stamp
#[test]
fn old_bag_has_no_arrival_time() {
    let b = load_raw(json!([["doc:testtenant:legacy", [{ "key": "BA==", "createdAt": 1000 }]]]));
    assert_eq!(reload(&b).versions(T, "legacy"), [&Version { key: vec![4], created_at: Some(1000), added_at: None }]);
}
// ts: KeyBag › should normalize legacy tenant scoped keys during load
#[test]
fn old_tenant_keys_are_renamed() {
    let b = load_raw(json!([["tenant:legacy-tenant", [{ "key": "AQIDBA==", "createdAt": 1234 }]]]));
    assert_eq!(b.scoped_ids(), ["doc:legacy-tenant:default"]);
    assert_eq!(b.get("legacy-tenant", DEFAULT_KEY), Some(&[1, 2, 3, 4][..]));
}
// ts: KeyBag › should throw error when loading data that is too short
#[test]
fn truncated_bag() {
    let e = KeyBag::load(wrapping(), &[0; 10]).err().unwrap();
    assert!(e.to_string().contains("Encrypted data too short"));
}
// ts: KeyBag › should throw error when loading with wrong password
#[test]
fn load_with_a_wrong_password() {
    let saved = with("k", &[(1, None)]).save().unwrap();
    assert!(KeyBag::load(WrappingKey::derive(&user_key(), "wrongpassword").unwrap(), &saved).is_err());
}

// ts: KeyBag › should list key details with version metadata
#[test]
fn details_of_all_versions() {
    let mut b = bag();
    b.set("tenant-1", DEFAULT_KEY, vec![0; 32], Some(2000)).unwrap();
    b.set(T, "alpha", vec![0; 16], Some(1000)).unwrap();
    b.set(T, "alpha", vec![0; 24], Some(3000)).unwrap();
    let got: Vec<_> = b.details().into_iter().map(|d| (d.scoped_id, d.created_at, d.bits, d.version)).collect();
    let alpha = "doc:testtenant:alpha".to_string();
    assert_eq!(
        got,
        [("doc:tenant-1:default".into(), Some(2000), 256, 0), (alpha.clone(), Some(3000), 192, 0), (alpha, Some(1000), 128, 1)]
    );
    assert!(b.details().iter().all(|d| d.added_at.is_some()));
}
// ts: KeyBag › should delete only the selected key version
#[test]
fn delete_a_version() {
    let mut b = with("k", &[(1, Some(1000)), (2, Some(2000))]);
    b.delete_version(T, "k", 0);
    b.delete_version(T, "k", 5);
    assert_eq!(all(&b, "k"), [[1]]);
    b.delete_version(T, "k", 0);
    assert!(b.scoped_ids().is_empty());
}
// ts: KeyBag › should handle complex key rotation scenario
#[test]
fn rotation() {
    let mut b = with("k", &[(1, Some(1000))]);
    let mut out = b.export(T, "k", 0, PW).unwrap().unwrap();
    out.created_at = Some(2000);
    b.import(T, "k", &out, PW).unwrap();
    assert_eq!(all(&b, "k").len(), 1);
    b.set(T, "k", vec![5; 32], Some(3000)).unwrap();
    assert_eq!((all(&b, "k").len(), b.get(T, "k")), (2, Some(&[5; 32][..])));
}
/// What is encrypted with an old version opens, new data uses the newest one.
#[test]
fn ring_for_documents() {
    let mut b = bag();
    b.set(T, "k", vec![1; 32], Some(1000)).unwrap();
    let old = b.ring(T).encrypt("k", b"old").unwrap();
    b.set(T, "k", vec![2; 32], Some(2000)).unwrap();
    let new = b.ring(T).encrypt("k", b"new").unwrap();
    assert_eq!((b.ring(T).decrypt("k", &old).unwrap(), b.ring(T).decrypt("k", &new).unwrap()), (b"old".to_vec(), b"new".to_vec()));
    b.delete_version(T, "k", 0);
    assert!(b.ring(T).decrypt("k", &old).is_ok() && b.ring(T).decrypt("k", &new).is_err());
    assert!(b.ring("other").decrypt("k", &old).is_err());
}

// ts: KeyBag › derives a wrapping key with the documented PBKDF2 parameters
// ts: KeyBag › save+load is interchangeable between password and wrapping-key constructors
#[test]
fn bag_from_typescript() {
    let v: Value = serde_json::from_str(include_str!("keybag.json")).unwrap();
    let key: EncryptedPrivateKey = serde_json::from_value(v["userKey"].clone()).unwrap();
    let wrapping = WrappingKey::derive(&key, "vector-password").unwrap();
    let b = KeyBag::load(wrapping, &unb64(v["saved"].as_str().unwrap()).unwrap()).unwrap();
    let got: Vec<_> = b.versions("t1", DEFAULT_KEY).iter().map(|v| (v.key[0], v.created_at, v.added_at)).collect();
    assert_eq!(got, [(2, Some(2000), Some(6)), (1, Some(1000), Some(5))]);
    assert_eq!(b.get("t:2", "named"), Some(&[9][..]));
    assert_eq!(b.fingerprint("t1"), v["fingerprint"].as_str().unwrap());
    let mut c = bag();
    c.import("t1", DEFAULT_KEY, &serde_json::from_value(v["exported"].clone()).unwrap(), "export-password").unwrap();
    assert_eq!((c.get("t1", DEFAULT_KEY), c.versions("t1", DEFAULT_KEY)[0].created_at), (Some(&[2; 32][..]), Some(2000)));
}
// ts: KeyBag › wrapping-key constructor without a password makes resolveWrappingKey skip PBKDF2
#[test]
fn saving_does_not_derive_again() {
    let b = with("k", &[(1, None)]);
    let t = std::time::Instant::now();
    lock_key(&[1], PW, "x").unwrap();
    let one = t.elapsed();
    let t = std::time::Instant::now();
    for _ in 0..20 {
        reload(&b);
    }
    assert!(t.elapsed() < one * 5, "20 saves took {:?}, one derivation {one:?}", t.elapsed());
}

// ts: canonicalUsername › abbreviates canonical names by stripping prefixes case-insensitively
#[test]
fn abbreviate_names() {
    for (full, short) in [
        ("cn=abc/o=def", "abc/def"),
        ("CN=Karsten Lehmann/OU=mysuborg/O=Mindoo", "Karsten Lehmann/mysuborg/Mindoo"),
        ("CN=server1", "server1"),
        ("UID=karsten/OU=dev/O=Mindoo", "karsten/dev/Mindoo"),
    ] {
        assert_eq!(names::abbreviate(full), short);
    }
}
// ts: canonicalUsername › expands abbreviated Notes names to canonical form
// ts: canonicalUsername › does not double-prefix segments that already carry a key
// ts: canonicalUsername › returns single-segment input unchanged
#[test]
fn expand_names() {
    for (short, full) in [
        ("Karsten Lehmann/Mindoo", "cn=Karsten Lehmann/o=Mindoo"),
        ("Karsten Lehmann/mysuborg/Mindoo", "cn=Karsten Lehmann/ou=mysuborg/o=Mindoo"),
        ("cn=Karsten Lehmann/o=Mindoo", "cn=Karsten Lehmann/o=Mindoo"),
        ("CN=Karsten Lehmann/O=Mindoo", "CN=Karsten Lehmann/O=Mindoo"),
        ("test/o=myorg", "cn=test/o=myorg"),
        ("cn=test/myorg", "cn=test/o=myorg"),
        ("Peter Smith", "Peter Smith"),
    ] {
        assert_eq!(names::expand(short), full);
    }
}
fn parts(cn: &str, ou: &str, o: &str) -> names::Parts {
    names::Parts { cn: cn.into(), ou: ou.into(), o: o.into() }
}
// ts: canonicalUsername › builds a canonical name from separate fields
// ts: canonicalUsername › strips structure-breaking characters when building a canonical name
#[test]
fn build_names() {
    for (p, name) in [
        (parts("Jane Doe", "", "Acme"), "cn=Jane Doe/o=Acme"),
        (parts("Jane Doe", "Sales", "Acme"), "cn=Jane Doe/ou=Sales/o=Acme"),
        (parts("  Jane Doe  ", "  ", "  Acme  "), "cn=Jane Doe/o=Acme"),
        (parts("", "", "Acme"), ""),
        (parts("Jane/Doe", "", "o=Acme"), "cn=JaneDoe/o=oAcme"),
    ] {
        assert_eq!(names::build(&p), name);
    }
    assert_eq!((names::sanitize("a/b=c"), names::sanitize("")), ("abc".into(), "".into()));
}
// ts: canonicalUsername › parses a canonical name back into separate fields
#[test]
fn parse_names() {
    assert_eq!(names::parse("cn=Jane Doe/ou=Sales/o=Acme"), parts("Jane Doe", "Sales", "Acme"));
    assert_eq!(names::parse("Jane Doe/Acme"), parts("Jane Doe", "", "Acme"));
    assert_eq!(names::parse(""), parts("", "", ""));
}
// ts: canonicalUsername › detects whether a Notes name is already canonical
#[test]
fn canonical_or_not() {
    assert!(names::is_canonical("cn=Karsten Lehmann/o=Mindoo") && names::is_canonical("CN=Karsten Lehmann/OU=mysuborg/O=Mindoo"));
    assert!(!["Karsten Lehmann/Mindoo", "cn=/o=Mindoo", ""].iter().any(|n| names::is_canonical(n)));
}
// ts: canonicalUsername › formats canonical display names with abbreviation fallback
#[test]
fn display_names() {
    let url = "https://sync.example.com";
    assert_eq!(names::display(Some("cn=Server1/o=Mindoo"), url), "Server1/Mindoo");
    assert_eq!(names::display(Some("CN=server1"), url), "server1");
    assert_eq!((names::display(None, url), names::display(Some(" "), url)), (url.into(), url.into()));
}
// ts: canonicalUsername › returns canonical, abbreviated, and common-name variants in order
#[test]
fn name_variants() {
    let name = "cn=Server1/ou=Prod/o=Mindoo";
    assert_eq!(names::variants(name), [name, "Server1/Prod/Mindoo", "Server1"]);
    assert_eq!(names::variants("CN=server1"), ["CN=server1", "server1"]);
    assert!(names::variants("").is_empty());
}
// ts: canonicalUsername › normalizes canonical names for case-insensitive comparison using abbreviated form
#[test]
fn comparison_keys() {
    for (name, key) in [
        ("cn=Server1/o=Mindoo", "server1/mindoo"),
        ("CN=server1/O=mindoo", "server1/mindoo"),
        ("server1/Mindoo", "server1/mindoo"),
        ("CN=server1", "server1"),
    ] {
        assert_eq!(names::comparison_key(name), key);
    }
}
// ts: canonicalUsername › uppercases attribute types and lowercases values
// ts: canonicalUsername › expands abbreviated Notes names the same way as Haven
#[test]
fn canonical_form() {
    for (name, want) in [
        ("cn=Alice/ou=HR/o=ACME", "CN=alice/OU=hr/O=acme"),
        ("Alice/Acme", "CN=alice/O=acme"),
        ("Alice/HR/Acme", "CN=alice/OU=hr/O=acme"),
        ("test/o=myorg", "CN=test/O=myorg"),
    ] {
        assert_eq!(names::canonicalize(name).unwrap(), want);
    }
}
// ts: canonicalUsername › treats mixed-case and abbreviated DNs as equal
#[test]
fn equal_names() {
    for (a, b) in
        [("CN=Alice/O=Acme", "cn=alice/o=acme"), ("Alice/Acme", "CN=alice/O=acme"), ("UID=karsten/O=Mindoo", "CN=karsten/O=mindoo")]
    {
        assert!(names::equal(a, b));
    }
    assert!(!names::equal("a/b", "a/c") && !names::equal("", ""));
}
// ts: canonicalUsername › throws when no organization can be derived from the value
#[test]
fn organization_is_required() {
    for name in ["alice", "CN=alice"] {
        for r in [names::canonicalize(name), names::label(name)] {
            assert!(r.unwrap_err().to_string().contains("organization"));
        }
    }
    assert!(names::label("").unwrap_err().to_string().contains("empty"));
}
// ts: canonicalUsername › lowercases attribute types and keeps value case
// ts: canonicalUsername › expands abbreviated names without lowercasing values
// ts: canonicalUsername › does not recover case from a persist key
#[test]
fn labels() {
    for (name, want) in [
        ("CN=Maya Chen/O=Acme", "cn=Maya Chen/o=Acme"),
        ("cn=Ada Lovelace/ou=HR/o=Acme", "cn=Ada Lovelace/ou=HR/o=Acme"),
        ("Maya Chen/Acme", "cn=Maya Chen/o=Acme"),
        ("Ada Lovelace/HR/Acme", "cn=Ada Lovelace/ou=HR/o=Acme"),
        ("CN=maya chen/O=acme", "cn=maya chen/o=acme"),
    ] {
        assert_eq!(names::label(name).unwrap(), want);
    }
}
/// Odd input too: a name that both sides read differently would be two users.
#[test]
fn names_equal_typescript() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("names.json")).unwrap();
    for c in cases {
        let n = c["input"].as_str().unwrap();
        let p = names::parse(n);
        let got = json!({
            "input": n, "abbreviate": names::abbreviate(n), "expand": names::expand(n), "isCanonical": names::is_canonical(n),
            "parse": { "cn": p.cn, "ou": p.ou, "o": p.o }, "variants": names::variants(n), "key": names::comparison_key(n),
            "canonical": names::canonicalize(n).ok(), "label": names::label(n).ok()
        });
        assert_eq!(got, c);
    }
}
