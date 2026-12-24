use mindoodb_core::crypto::*;
use mindoodb_core::framing::Reader;
use mindoodb_core::{doc::Document, Entry, EntryMeta, Identity, KeyRing, Store};
use rsa::pkcs8::EncodePrivateKey;
use serde_json::{json, Value};
use std::sync::OnceLock;

fn me() -> &'static Identity {
    static ID: OnceLock<Identity> = OnceLock::new();
    ID.get_or_init(|| {
        let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        let pem = Witness::from_seed(&[7; 32]).unwrap().public_pem;
        let rsa = rsa::PrivateKey::new(&mut getrandom::rand_core::UnwrapErr(getrandom::SysRng), 2048).unwrap();
        let der = ed25519_dalek::pkcs8::EncodePrivateKey::to_pkcs8_der(&key).unwrap();
        Identity::from_pkcs8("cn=t/o=t", &pem, der.as_bytes(), rsa.to_pkcs8_der().unwrap().as_bytes()).unwrap()
    })
}
fn keys() -> KeyRing {
    let mut k = KeyRing::default();
    k.add("default", vec![1; 32]);
    k
}
fn sample() -> (Document, Entry) {
    Document::create(&keys(), me(), &[("title", json!("Größe ✓"))]).unwrap()
}

#[test]
fn signing_bytes_match_typescript() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("vectors.json")).unwrap();
    assert_eq!(cases.len(), 7);
    for c in cases {
        let m: EntryMeta = serde_json::from_value(c["meta"].clone()).unwrap();
        assert_eq!(b64(&m.signing_bytes().unwrap()), c["bytes"].as_str().unwrap(), "{}", c["name"]);
    }
}

#[test]
fn changed_entries_are_rejected() {
    let (_, e) = sample();
    e.verify().unwrap();
    let broken: [fn(&mut Entry); 5] = [
        |e| e.data[20] ^= 1,
        |e| e.meta.doc_id.push('x'),
        |e| e.meta.created_at += 1,
        |e| e.meta.dependency_ids.push("other".into()),
        |e| e.meta.decryption_key_id = "other".into(),
    ];
    for f in broken {
        let mut x = e.clone();
        f(&mut x);
        assert!(x.verify().is_err());
    }
}

#[test]
fn key_versions_and_wrong_keys() {
    let old = keys();
    let sealed = old.encrypt("default", b"x").unwrap();
    let mut rotated = old.clone();
    rotated.add("default", vec![2; 32]);
    assert_eq!(rotated.decrypt("default", &sealed).unwrap(), b"x");
    assert!(old.decrypt("default", &rotated.encrypt("default", b"y").unwrap()).is_err());
    assert!(old.decrypt("default", &[0; 5]).is_err());
}

#[test]
fn store_deduplicates_and_keeps_order_across_reopen() {
    let dir = std::env::temp_dir().join(format!("mdbrs-{}", hex(&random::<8>())));
    let (mut d, a) = sample();
    let b = d.change(&keys(), me(), &[("title", json!("zwei"))]).unwrap();
    assert_eq!(b.meta.dependency_ids, std::slice::from_ref(&a.meta.id));
    let epoch = {
        let mut s = Store::open(&dir).unwrap();
        assert_eq!(s.put(&[a.clone(), a.clone()]).unwrap(), 1);
        s.epoch.clone()
    };
    let mut s = Store::open(&dir).unwrap();
    assert_eq!((s.epoch.clone(), s.max_order()), (epoch, 1));
    assert_eq!(s.put(&[a, b]).unwrap(), 1);
    let (first, cursor) = s.scan(None, 1).unwrap();
    let (rest, _) = s.scan(cursor.as_ref(), 10).unwrap();
    assert_eq!((first.len(), rest.len(), rest[0].receipt_order), (1, 1, Some(2)));
    assert_eq!(Document::load(&s, &keys(), &d.id, None).unwrap().to_json().unwrap()["title"], "zwei");
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", dir.display()));
    }
}

#[test]
fn concurrent_changes_merge() {
    let mut s = Store::in_memory().unwrap();
    let (d, first) = sample();
    s.put(&[first]).unwrap();
    let mut x = Document::load(&s, &keys(), &d.id, None).unwrap();
    let mut y = Document::load(&s, &keys(), &d.id, None).unwrap();
    let ex = x.change(&keys(), me(), &[("a", json!(1))]).unwrap();
    let ey = y.change(&keys(), me(), &[("b", json!(2))]).unwrap();
    s.put(&[ex, ey]).unwrap();
    let mut merged = Document::load(&s, &keys(), &d.id, None).unwrap();
    let j = merged.to_json().unwrap();
    assert_eq!((&j["a"], &j["b"]), (&json!(1), &json!(2)));
    assert_eq!(merged.change(&keys(), me(), &[("c", json!(3))]).unwrap().meta.dependency_ids.len(), 2);
}

#[test]
fn unknown_challenges_are_not_signed() {
    let uuid = "0b7a3c1e-1111-4222-8333-444455556666";
    assert!(challenge_bytes(uuid).is_ok());
    assert!(challenge_bytes(&format!("mindoodb-auth-challenge/v2:{uuid}")).unwrap().starts_with(b"mindoodb-auth/v2\0"));
    for bad in ["", "please sign this", "mindoodb-auth-challenge/v2:nope", "mindoodb-auth-challenge/v3:0b7a3c1e"] {
        assert!(challenge_bytes(bad).is_err());
    }
}

#[test]
fn truncated_messages_are_errors() {
    assert!(Reader(&[0, 0, 0, 9, 1]).require().is_err());
    assert!(Reader(&[0, 0]).require().is_err());
    assert_eq!(Reader(&[0, 0, 0, 1, 5]).require().unwrap(), [5]);
}
