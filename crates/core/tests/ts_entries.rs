//! Ported from EntrySignatureHardening, IdGeneration, Ed25519WitnessProvider,
//! SqliteWitnessSignature, WitnessFieldPersistence and the verifier part of
//! V2FormatFloor.
use mindoodb_core::crypto::*;
use mindoodb_core::receipt::{Receipt, ReceiptValidator, SCHEME};
use mindoodb_core::{ids, Entry, EntryMeta, Store};
use serde_json::{json, Value};

const DB: &str = "crm";
const AT: i64 = 1_700_000_005_000;
const NOW: i64 = 1_700_000_010_000;

/// Signs with a throwaway Ed25519 key; `Witness` is the only signer that needs no RSA key.
struct Author(ed25519_dalek::SigningKey, String);
fn author() -> Author {
    let seed = random::<32>();
    Author(ed25519_dalek::SigningKey::from_bytes(&seed), Witness::from_seed(&seed).unwrap().public_pem)
}
impl Author {
    fn sign(&self, msg: &[u8]) -> String {
        b64(&ed25519_dalek::Signer::sign(&self.0, msg).to_bytes())
    }
    /// An entry by this author with a metadata signature.
    fn entry(&self, extra: Value) -> Entry {
        let mut e = entry(extra);
        e.meta.created_by_public_key = self.1.clone();
        e.meta.metadata_signature = Some(self.sign(&e.meta.signing_bytes().unwrap()));
        e
    }
}
fn entry(extra: Value) -> Entry {
    let data = vec![1, 2, 3, 4, 5];
    let mut v = json!({
        "entryType": "doc_change", "id": "docS_d_0_HASH", "contentHash": sha256_hex(&data), "docId": "docS",
        "dependencyIds": ["dep-a", "dep-b"], "createdAt": 1_700_000_000_000i64, "createdByPublicKey": "k",
        "decryptionKeyId": "default", "originalSize": 5, "encryptedSize": 5, "signature": ""
    });
    v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    Entry { meta: serde_json::from_value(v).unwrap(), data }
}
fn changed(e: &Entry, f: impl FnOnce(&mut EntryMeta)) -> Entry {
    let mut c = e.clone();
    f(&mut c.meta);
    c
}
fn signed_bytes(extra: Value) -> Vec<u8> {
    entry(extra).meta.signing_bytes().unwrap()
}

// ts: EntrySignatureHardening › v2 metadata-binding signature round-trips and verifies
#[test]
fn metadata_signature_verifies() {
    author().entry(json!({})).verify().unwrap();
}
// ts: EntrySignatureHardening › tampering any bound metadata field invalidates the v2 signature
#[test]
fn bound_metadata_cannot_change() {
    let e = author().entry(json!({}));
    let edits: [fn(&mut EntryMeta); 8] = [
        |m| m.entry_type = "doc_delete".into(),
        |m| m.doc_id = "doc-evil".into(),
        |m| m.id.push('x'),
        |m| m.decryption_key_id.push('x'),
        |m| m.created_at += 1,
        |m| m.dependency_ids.truncate(1),
        |m| m.content_hash = sha256_hex(b"other"),
        |m| m.created_by_public_key = author().1,
    ];
    for f in edits {
        assert!(changed(&e, f).verify().is_err());
    }
}
// ts: EntrySignatureHardening › legacy entries (no metadataSignature) verify via the ciphertext signature
#[test]
fn legacy_signature_covers_the_content() {
    let a = author();
    let mut e = entry(json!({ "createdByPublicKey": a.1 }));
    e.meta.signature = a.sign(&e.data);
    e.verify().unwrap();
    let mut other = e.clone();
    other.data = vec![9, 9, 9];
    assert!(other.verify().is_err());
    // Also when the attacker makes the hash fit.
    other.meta.content_hash = sha256_hex(&other.data);
    assert!(other.verify().is_err());
}
// ts: EntrySignatureHardening › buildEntrySigningBytes is deterministic and order-sensitive on deps
#[test]
fn dependency_order_is_signed() {
    let a = signed_bytes(json!({ "dependencyIds": ["a", "b"] }));
    assert_eq!(a, signed_bytes(json!({ "dependencyIds": ["a", "b"] })));
    assert_ne!(a, signed_bytes(json!({ "dependencyIds": ["b", "a"] })));
}

fn refs(list: &[(&str, &str, i64)]) -> Value {
    let list: Vec<Value> = list.iter().map(|(a, c, s)| json!({ "attachmentId": a, "lastChunkId": c, "size": s })).collect();
    json!({ "attachmentRefs": list })
}
// ts: EntrySignatureHardening › empty, undefined, and absent attachmentRefs all produce identical (legacy) bytes
#[test]
fn no_attachments_keep_the_old_bytes() {
    let absent = signed_bytes(json!({}));
    assert_eq!(signed_bytes(refs(&[])), absent);
    assert_eq!(signed_bytes(json!({ "attachmentRefs": null })), absent);
}
// ts: EntrySignatureHardening › non-empty attachmentRefs change the signed bytes (the block is bound)
#[test]
fn attachments_are_signed() {
    assert_ne!(signed_bytes(refs(&[("att-1", "chunk-1", 42)])), signed_bytes(json!({})));
}
// ts: EntrySignatureHardening › ref order, ids, and size are all order/content sensitive
#[test]
fn every_part_of_a_ref_is_signed() {
    let (a, b) = (("att-a", "chunk-a", 10), ("att-b", "chunk-b", 20));
    let ab = signed_bytes(refs(&[a, b]));
    for other in [[b, a], [("att-a", "chunk-a", 11), b], [("att-a", "chunk-evil", 10), b], [("att-x", "chunk-a", 10), b]] {
        assert_ne!(signed_bytes(refs(&other)), ab);
    }
}
// ts: EntrySignatureHardening › a signed attachment-bearing entry verifies; tampering or stripping refs fails
#[test]
fn attachments_cannot_be_changed_or_dropped() {
    let e = author().entry(refs(&[("att-1", "chunk-1", 42)]));
    e.verify().unwrap();
    assert!(changed(&e, |m| m.attachment_refs.as_mut().unwrap()[0].last_chunk_id = "chunk-evil".into()).verify().is_err());
    assert!(changed(&e, |m| m.attachment_refs = None).verify().is_err());
}
// ts: EntrySignatureHardening › a legacy entry (no attachmentRefs) still verifies after the layout extension
#[test]
fn entry_without_attachments_verifies() {
    let e = author().entry(json!({}));
    assert!(e.meta.attachment_refs.is_none());
    e.verify().unwrap();
}

fn recipients() -> Value {
    json!({ "recipients": { "epoch": 1, "bundle": "bundle-b64", "wraps": [{ "kind": "user", "keyFingerprint": "fp-alice", "wrapped": "wrap-alice" }] } })
}
// ts: EntrySignatureHardening › empty wraps, undefined, and absent recipients all produce identical (legacy) bytes
#[test]
fn no_recipients_keep_the_old_bytes() {
    let absent = signed_bytes(json!({}));
    assert_eq!(signed_bytes(json!({ "recipients": { "epoch": 1, "bundle": "", "wraps": [] } })), absent);
    assert_eq!(signed_bytes(json!({ "recipients": null })), absent);
}
// ts: EntrySignatureHardening › non-empty recipients change the signed bytes (the block is bound)
#[test]
fn recipients_are_signed() {
    assert_ne!(signed_bytes(recipients()), signed_bytes(json!({})));
}
// ts: EntrySignatureHardening › a signed recipient-bearing entry verifies; stripping recipients fails
#[test]
fn recipients_cannot_be_dropped() {
    let e = author().entry(recipients());
    e.verify().unwrap();
    assert!(changed(&e, |m| m.recipients = None).verify().is_err());
}

// ts: EntrySignatureHardening › floors an attacker-lowered iteration count to the minimum
#[test]
fn iteration_count_has_a_floor() {
    for n in [json!(1), json!(0), json!(-5)] {
        assert_eq!(stored_iterations(&n), MIN_PBKDF2_ITERATIONS);
    }
}
// ts: EntrySignatureHardening › preserves a legitimate (>= floor) iteration count
#[test]
fn iteration_count_is_kept() {
    for n in [PBKDF2_ITERATIONS, MIN_PBKDF2_ITERATIONS + 1] {
        assert_eq!(stored_iterations(&json!(n)), n);
    }
}
// ts: EntrySignatureHardening › falls back for missing / non-finite values
#[test]
fn iteration_count_may_be_missing() {
    for n in [Value::Null, json!("NaN"), json!({})] {
        assert!(stored_iterations(&n) >= MIN_PBKDF2_ITERATIONS);
    }
}

// ts: V2FormatFloor › rejects a legacy v1 entry when requireMetadataSignature is set
#[test]
fn old_signature_can_be_refused() {
    let a = author();
    let mut e = entry(json!({ "createdByPublicKey": a.1 }));
    e.meta.signature = a.sign(&e.data);
    e.verify().unwrap();
    assert!(e.verify_metadata_signed().is_err());
}
// ts: V2FormatFloor › accepts a v2 entry regardless of the floor
#[test]
fn metadata_signature_passes_the_floor() {
    author().entry(json!({})).verify_metadata_signed().unwrap();
}

fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
fn is_uuid(s: &str, version: u8) -> bool {
    let p: Vec<&str> = s.split('-').collect();
    p.iter().map(|x| x.len()).eq([8, 4, 4, 4, 12])
        && is_hex(&p.concat(), 32)
        && p[2].as_bytes()[0] == version
        && b"89ab".contains(&p[3].as_bytes()[0])
}
// ts: IdGeneration › generates attachment ids as ObjectIds and parses new and legacy chunk ids
#[test]
fn chunk_ids_parse() {
    let attachment = ids::object_id();
    assert!(is_hex(&attachment, 24));
    let id = ids::chunk_id(&ids::doc_id(Some("cls")), &attachment, &ids::object_id());
    assert_eq!(ids::parse_chunk_id(&id).unwrap().attachment_id, attachment);
    let old = format!("doc1_a_01923f4e-7b2c-7d3e-8f40-123456789abc_{}", ids::object_id());
    let p = ids::parse_chunk_id(&old).unwrap();
    assert_eq!((p.doc_id, p.attachment_id), ("doc1", "01923f4e-7b2c-7d3e-8f40-123456789abc"));
    assert_eq!(ids::parse_chunk_id("doc1_d_0_ff"), None);
}
// ts: IdGeneration › generates RFC 4122 v4 random uuids
#[test]
fn random_uuids() {
    let id = ids::uuid_v4();
    assert!(is_uuid(&id, b'4'), "{id}");
    assert_ne!(id, ids::uuid_v4());
}
// ts: IdGeneration › generates v7 uuids carrying the current millisecond timestamp
#[test]
fn time_uuids() {
    let before = mindoodb_core::now_ms();
    let id = ids::uuid_v7();
    let after = mindoodb_core::now_ms();
    assert!(is_uuid(&id, b'7'), "{id}");
    let ms = i64::from_str_radix(&id.replace('-', "")[..12], 16).unwrap();
    assert!((before..=after).contains(&ms));
}
// ts: IdGeneration › generates doc ids as 24-char lowercase ObjectIds with optional prefix
#[test]
fn doc_ids() {
    assert!(is_hex(&ids::doc_id(None), 24));
    assert!(is_hex(ids::doc_id(Some("cls")).strip_prefix("cls_").unwrap(), 24));
}
// ts: IdGeneration › generates tenant ids as 24-char lowercase ObjectIds
#[test]
fn tenant_ids() {
    let id = ids::object_id();
    assert!(is_hex(&id, 24));
    assert_ne!(id, ids::object_id());
}
// ts: IdGeneration › generates lowercase-only ids
#[test]
fn ids_are_lowercase() {
    for id in [ids::doc_id(None), ids::object_id()] {
        assert_eq!(id, id.to_lowercase());
    }
}
// ts: IdGeneration › generates lexicographically increasing doc ids over time
// ts: IdGeneration › encodes increasing timestamps to lexicographically increasing ObjectIds
#[test]
fn ids_sort_by_time() {
    let seconds = (0..50).map(|i| 1_700_000_000 + i);
    let made: Vec<String> = [1, 2].into_iter().chain(seconds).chain([0x7fff_ffff, u32::MAX]).map(ids::object_id_at).collect();
    assert!(made.iter().all(|i| is_hex(i, 24)));
    assert!(made.is_sorted());
}
// ts: IdGeneration › generates attachment chunk ids without relying on Buffer
#[test]
fn chunk_id_format() {
    assert_eq!(ids::chunk_id("019d-0e0d", "019d-aaaa", "65f"), "019d-0e0d_a_019d-aaaa_65f");
}

fn stamped(w: &Witness) -> Entry {
    let mut e = entry(json!({ "signature": "AQIDBA==" }));
    w.stamp(&mut e.meta, DB, AT);
    e
}
fn validate(m: &EntryMeta, trusted: Option<&Witness>) -> Receipt {
    ReceiptValidator::default().validate(m, DB, |k| trusted.is_some_and(|w| w.public_pem == k), NOW)
}
const VALID: Receipt = Receipt::Valid { implausible_past: false };

// ts: Ed25519WitnessProvider › stamps a receipt that round-trips through its own verifier
// ts: Ed25519WitnessProvider › exposes the issuer public key and can stamp when a signer is configured
#[test]
fn stamp_verifies() {
    let w = Witness::from_seed(&random()).unwrap();
    let m = stamped(&w).meta;
    assert_eq!(m.received_by_public_key.as_ref(), Some(&w.public_pem));
    assert_eq!((m.received_at, m.receipt_scheme()), (Some(AT), Some(SCHEME)));
    assert_eq!(validate(&m, Some(&w)), VALID);
}
// ts: Ed25519WitnessProvider › verifies a legacy entry that carries no receiptScheme
#[test]
fn receipt_without_scheme() {
    let w = Witness::from_seed(&random()).unwrap();
    let mut m = stamped(&w).meta;
    m.extra.remove("receiptScheme").unwrap();
    assert_eq!(validate(&m, Some(&w)), VALID);
}
// ts: Ed25519WitnessProvider › rejects a receipt declaring an unknown scheme
#[test]
fn receipt_with_unknown_scheme() {
    let w = Witness::from_seed(&random()).unwrap();
    let mut m = stamped(&w).meta;
    m.extra.insert("receiptScheme".into(), "rfc3161-tsa".into());
    assert_eq!(validate(&m, Some(&w)), Receipt::Invalid("unsupported receipt scheme: rfc3161-tsa".into()));
}
// ts: Ed25519WitnessProvider › rejects a receipt from an untrusted witness key
#[test]
fn receipt_from_a_stranger() {
    let m = stamped(&Witness::from_seed(&random()).unwrap()).meta;
    let Receipt::Invalid(why) = validate(&m, None) else { panic!() };
    assert!(why.contains("untrusted witness"));
}
// ts: Ed25519WitnessProvider › is verify-only (no stamping) when constructed without a signer
#[test]
fn verifying_needs_no_signer() {
    // The validator has no way to stamp; only a `Witness`, which holds a key, does.
    let w = Witness::from_seed(&random()).unwrap();
    let m = stamped(&w).meta;
    let key = w.public_pem.clone();
    drop(w);
    assert_eq!(ReceiptValidator::default().validate(&m, DB, |k| k == key, NOW), VALID);
}

/// A store file that is removed at the end.
struct File(std::path::PathBuf);
impl File {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("mdb-test-{}.db", ids::uuid_v4())))
    }
    fn open(&self) -> Store {
        Store::open(&self.0).unwrap()
    }
    fn sql(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(&self.0).unwrap()
    }
}
impl Drop for File {
    fn drop(&mut self) {
        for end in ["", "-wal", "-shm"] {
            let mut p = self.0.clone().into_os_string();
            p.push(end);
            let _ = std::fs::remove_file(p);
        }
    }
}

// ts: SqliteWitnessSignature › keeps a receipt verifiable after putEntries and reopen
#[test]
fn stored_receipt_stays_valid() {
    let (w, f) = (Witness::from_seed(&random()).unwrap(), File::new());
    let e = stamped(&w);
    f.open().put(std::slice::from_ref(&e)).unwrap();
    let s = f.open();
    assert_eq!(validate(&s.get_meta(&e.meta.id).unwrap().unwrap(), Some(&w)), VALID);
    let full = s.get(std::slice::from_ref(&e.meta.id)).unwrap().remove(0);
    assert_eq!(full.meta.received_date_signature, e.meta.received_date_signature);
}
// ts: SqliteWitnessSignature › keeps a receipt verifiable after applyWitnessReceipts and reopen
#[test]
fn applied_receipt_stays_valid() {
    let (w, f) = (Witness::from_seed(&random()).unwrap(), File::new());
    let mut s = f.open();
    s.put(&[entry(json!({ "signature": "AQIDBA==" }))]).unwrap();
    s.apply_receipts(&[stamped(&w).meta]).unwrap();
    drop(s);
    let m = f.open().get_meta("docS_d_0_HASH").unwrap().unwrap();
    assert_eq!(validate(&m, Some(&w)), VALID);
    assert_eq!(m.receipt_scheme(), Some(SCHEME));
}
// ts: SqliteWitnessSignature › stores the receipt signature as base64, not as an index-keyed object
#[test]
fn receipt_is_stored_as_base64() {
    let f = File::new();
    f.open().put(&[stamped(&Witness::from_seed(&random()).unwrap())]).unwrap();
    let json: String = f.sql().query_row("SELECT metadata_json FROM entries", [], |r| r.get(0)).unwrap();
    assert!(serde_json::from_str::<Value>(&json).unwrap()["receivedDateSignature"].is_string());
}
// ts: SqliteWitnessSignature › reads receipts written in the old index-keyed object form
#[test]
fn old_receipt_form_is_read() {
    let (w, f) = (Witness::from_seed(&random()).unwrap(), File::new());
    let e = stamped(&w);
    f.open().put(std::slice::from_ref(&e)).unwrap();
    let mut old = serde_json::to_value(&e.meta).unwrap();
    let sig = unb64(e.meta.received_date_signature.as_ref().unwrap()).unwrap();
    old["receivedDateSignature"] = Value::Object(sig.iter().enumerate().map(|(i, b)| (i.to_string(), json!(b))).collect());
    old["receiptOrder"] = json!(1);
    f.sql().execute("UPDATE entries SET metadata_json=?", [old.to_string()]).unwrap();
    assert_eq!(validate(&f.open().get_meta(&e.meta.id).unwrap().unwrap(), Some(&w)), VALID);
}

fn with_receipt_fields() -> Entry {
    entry(
        json!({ "id": "docW_d_0_HASH", "receivedAt": AT, "receivedByPublicKey": "witness-key-pem", "receivedDateSignature": b64(&[200, 150, 100, 50, 25]) }),
    )
}
fn assert_receipt_fields(m: &EntryMeta) {
    assert_eq!((m.received_at, m.received_by_public_key.as_deref()), (Some(AT), Some("witness-key-pem")));
    assert_eq!(unb64(m.received_date_signature.as_ref().unwrap()).unwrap(), [200, 150, 100, 50, 25]);
}
// Rust has one store on disk, SQLite; it stands for the TypeScript file store here.
// ts: WitnessFieldPersistence › round-trips witness fields through the on-disk store across restart
#[test]
fn receipt_fields_survive_a_restart() {
    let f = File::new();
    f.open().put(&[with_receipt_fields()]).unwrap();
    let s = f.open();
    assert_receipt_fields(&s.get_meta("docW_d_0_HASH").unwrap().unwrap());
    assert_receipt_fields(&s.get(&["docW_d_0_HASH".into()]).unwrap()[0].meta);
}
// ts: WitnessFieldPersistence › preserves the absence of witness fields for local entries
#[test]
fn local_entries_have_no_receipt_fields() {
    let f = File::new();
    f.open().put(&[entry(json!({}))]).unwrap();
    let m = f.open().get_meta("docS_d_0_HASH").unwrap().unwrap();
    assert!(m.received_at.is_none() && m.received_by_public_key.is_none() && m.received_date_signature.is_none());
}
// ts: WitnessFieldPersistence › round-trips witness fields through the in-memory store
#[test]
fn receipt_fields_in_memory() {
    let mut s = Store::in_memory().unwrap();
    s.put(&[with_receipt_fields()]).unwrap();
    assert_receipt_fields(&s.get_meta("docW_d_0_HASH").unwrap().unwrap());
}
