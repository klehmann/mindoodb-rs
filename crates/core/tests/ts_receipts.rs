//! Ported from ReceiptValidation, WitnessReceipt and StoreEntryTime. Each
//! `// ts:` line names the original; interop/parity.cjs counts them.
use mindoodb_core::crypto::{b64, unb64, Witness};
use mindoodb_core::receipt::*;
use mindoodb_core::EntryMeta;
use serde_json::{json, Value};

const DB: &str = "crm";
const NOW: i64 = 1_700_000_010_000;
const AT: i64 = 1_700_000_005_000;

fn entry(extra: Value) -> EntryMeta {
    let mut v = json!({
        "entryType": "doc_change", "id": "doc7_d_0_HASH", "contentHash": "abc123", "docId": "doc7", "dependencyIds": [],
        "createdAt": 1_700_000_000_000i64, "createdByPublicKey": "-----BEGIN PUBLIC KEY-----AUTHOR-----END PUBLIC KEY-----",
        "decryptionKeyId": "default", "originalSize": 10, "encryptedSize": 20, "signature": "AQID"
    });
    v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    serde_json::from_value(v).unwrap()
}
fn witness(seed: u8) -> Witness {
    Witness::from_seed(&[seed; 32]).unwrap()
}
fn stamped(db: &str, at: i64) -> EntryMeta {
    let mut m = entry(json!({}));
    witness(1).stamp(&mut m, db, at);
    m
}
fn validate(m: &EntryMeta, now: i64) -> Receipt {
    ReceiptValidator::default().validate(m, DB, |k| k == witness(1).public_pem, now)
}
fn reason(r: Receipt) -> String {
    match r {
        Receipt::Invalid(why) => why,
        other => panic!("{other:?}"),
    }
}
/// Every field the receipt binds, changed one at a time.
fn tampered(m: &EntryMeta) -> Vec<EntryMeta> {
    let edits: [fn(&mut EntryMeta); 9] = [
        |m| m.entry_type.push('x'),
        |m| m.content_hash.push('x'),
        |m| m.id.push('x'),
        |m| m.doc_id.push('x'),
        |m| m.decryption_key_id.push('x'),
        |m| m.created_at += 1,
        |m| m.created_by_public_key.push('x'),
        |m| m.received_at = m.received_at.map(|t| t + 1),
        |m| m.received_by_public_key.as_mut().unwrap().push('x'),
    ];
    edits
        .iter()
        .map(|f| {
            let mut c = m.clone();
            f(&mut c);
            c
        })
        .collect()
}
fn bytes(m: &EntryMeta, db: &str) -> Vec<u8> {
    m.witness_bytes(db, m.received_at.unwrap(), m.received_by_public_key.as_ref().unwrap())
}

// ts: ReceiptValidation › accepts clocks within tolerance
#[test]
fn clock_within_tolerance() {
    assert_eq!(check_clock_skew(1000, 61_000, CLOCK_SKEW_TOLERANCE_MS), ClockSkew { ok: true, skew_ms: 60_000 });
}
// ts: ReceiptValidation › rejects clocks beyond tolerance
#[test]
fn clock_beyond_tolerance() {
    assert!(!check_clock_skew(1000, 1001 + CLOCK_SKEW_TOLERANCE_MS, CLOCK_SKEW_TOLERANCE_MS).ok);
}
// ts: ReceiptValidation › is symmetric (local ahead or behind)
#[test]
fn clock_skew_is_symmetric() {
    assert_eq!(check_clock_skew(11_000, 1000, 1).skew_ms, check_clock_skew(1000, 11_000, 1).skew_ms);
}
// ts: ReceiptValidation › proceeds when clocks agree and no strict mode
#[test]
fn sync_with_agreeing_clocks() {
    let n = negotiate_sync(1000, Capabilities { server_time: Some(2000), access_control_v1: true }, false);
    assert!(n.refused.is_none() && n.access_control && n.clock_skew.unwrap().ok);
}
// ts: ReceiptValidation › refuses when clocks diverge beyond tolerance
#[test]
fn no_sync_with_diverging_clocks() {
    let server_time = Some(1001 + CLOCK_SKEW_TOLERANCE_MS);
    assert!(negotiate_sync(1000, Capabilities { server_time, ..Default::default() }, false).refused.unwrap().contains("clock skew"));
}
// ts: ReceiptValidation › refuses in strict mode against a server without access control v1
#[test]
fn strict_mode_needs_access_control() {
    let n = negotiate_sync(1000, Capabilities { server_time: Some(1000), access_control_v1: false }, true);
    assert!(n.refused.unwrap().contains("strict mode"));
}
// ts: ReceiptValidation › proceeds against a legacy server when not in strict mode
#[test]
fn legacy_server_without_strict_mode() {
    let n = negotiate_sync(1000, Capabilities { server_time: Some(1000), access_control_v1: false }, false);
    assert!(n.refused.is_none() && !n.access_control);
}
// ts: ReceiptValidation › proceeds when the server does not report its time (no skew gate)
#[test]
fn server_without_time() {
    let n = negotiate_sync(1000, Capabilities { server_time: None, access_control_v1: true }, false);
    assert!(n.refused.is_none() && n.clock_skew.is_none());
}
// ts: ReceiptValidation › prefers receivedAt over createdAt
// ts: ReceiptValidation › falls back to createdAt when no receipt
#[test]
fn trusted_time_prefers_the_receipt() {
    assert_eq!(entry(json!({ "createdAt": 100, "receivedAt": 200 })).trusted_time(0), 200);
    assert_eq!(entry(json!({ "createdAt": 100 })).trusted_time(0), 100);
}
// ts: ReceiptValidation › treats an entry with no receipt as a local entry
#[test]
fn entry_without_receipt() {
    assert_eq!(validate(&entry(json!({})), NOW), Receipt::Absent);
}
// ts: ReceiptValidation › rejects a receipt without %s
// ts: ReceiptValidation › rejects a bare receivedAt
#[test]
fn incomplete_receipts_are_invalid() {
    let m = stamped(DB, AT);
    let cut: [fn(&mut EntryMeta); 3] =
        [|m| m.received_at = None, |m| m.received_by_public_key = None, |m| m.received_date_signature = None];
    for f in cut {
        let mut c = m.clone();
        f(&mut c);
        assert_eq!(reason(validate(&c, NOW)), "incomplete witness receipt");
    }
}
// ts: ReceiptValidation › accepts a valid receipt from a trusted witness
#[test]
fn valid_receipt() {
    assert_eq!(validate(&stamped(DB, AT), NOW), Receipt::Valid { implausible_past: false });
}
// ts: ReceiptValidation › rejects a receipt from an untrusted witness
#[test]
fn untrusted_witness() {
    let r = ReceiptValidator::default().validate(&stamped(DB, AT), DB, |k| k == witness(2).public_pem, NOW);
    assert!(reason(r).contains("untrusted"));
}
// ts: ReceiptValidation › rejects a forged signature
#[test]
fn forged_receipt_signature() {
    let mut m = stamped(DB, AT);
    m.received_date_signature = Some(b64(&[0; 64]));
    assert!(reason(validate(&m, NOW)).contains("invalid witness signature"));
}
// ts: ReceiptValidation › rejects a receipt bound to a different db (replay across databases)
#[test]
fn receipt_for_another_database() {
    assert!(reason(validate(&stamped("other-db", AT), NOW)).contains("invalid witness signature"));
}
// ts: ReceiptValidation › enforces per-witness monotonic receivedAt
#[test]
fn witness_clock_must_not_go_back() {
    let mut v = ReceiptValidator::default();
    let trusted = |k: &str| k == witness(1).public_pem;
    assert!(matches!(v.validate(&stamped(DB, 2000), DB, trusted, NOW), Receipt::Valid { .. }));
    assert!(reason(v.validate(&stamped(DB, 1000), DB, trusted, NOW)).contains("non-monotonic"));
}
// ts: ReceiptValidation › rejects an implausibly far-future receivedAt
#[test]
fn receipt_from_the_future() {
    assert!(reason(validate(&stamped(DB, AT), AT - CLOCK_SKEW_TOLERANCE_MS - 10_000)).contains("future"));
}
// ts: ReceiptValidation › flags (but accepts) an implausibly old receivedAt
#[test]
fn very_old_receipt_is_flagged() {
    assert_eq!(validate(&stamped(DB, 1000), 1000 + 2 * IMPLAUSIBLE_PAST_MS), Receipt::Valid { implausible_past: true });
}

// ts: WitnessReceipt › produces a deterministic, version-prefixed byte layout
#[test]
fn receipt_layout_binds_every_field() {
    let m = stamped(DB, AT);
    let original = bytes(&m, DB);
    assert_eq!((original[0], &original), (1, &bytes(&m, DB)));
    assert_ne!(bytes(&m, "crm_x"), original);
    for t in tampered(&m) {
        assert_ne!(bytes(&t, DB), original);
    }
}
// ts: WitnessReceipt › signs and verifies a receipt round-trip
#[test]
fn receipt_round_trip() {
    assert!(stamped(DB, AT).verify_witness(DB));
}
// ts: WitnessReceipt › rejects a receipt when any bound field is tampered
#[test]
fn tampered_receipts() {
    let m = stamped(DB, AT);
    assert!(!m.verify_witness("crm_tampered"));
    for t in tampered(&m) {
        assert!(!t.verify_witness(DB));
    }
}
// ts: WitnessReceipt › rejects a relabeled entryType (the §5.2 motivating attack)
#[test]
fn relabeled_entry_type() {
    let mut m = stamped(DB, AT);
    m.entry_type = "doc_delete".into();
    assert!(!m.verify_witness(DB));
}
// ts: WitnessReceipt › rejects an unknown layout version
#[test]
fn unknown_layout_version() {
    use ed25519_dalek::Signer;
    let mut m = stamped(DB, AT);
    let mut signed = bytes(&m, DB);
    signed[0] = 2;
    m.received_date_signature = Some(b64(&ed25519_dalek::SigningKey::from_bytes(&[1; 32]).sign(&signed).to_bytes()));
    assert!(!m.verify_witness(DB));
}
// ts: WitnessReceipt › witnessFieldsFromEntry binds entry metadata with witness context
#[test]
fn receipt_field_order() {
    let m = entry(
        json!({ "entryType": "doc_create", "contentHash": "ch", "id": "d_d_0_h", "docId": "d", "createdAt": 123, "createdByPublicKey": "author" }),
    );
    let mut want = vec![1];
    let mut put = |b: &[u8], sized: bool| {
        if sized {
            want.extend((b.len() as u32).to_be_bytes());
        }
        want.extend(b);
    };
    for s in ["doc_create", "main", "ch", "d_d_0_h", "d", "default"] {
        put(s.as_bytes(), true);
    }
    put(&123i64.to_be_bytes(), false);
    put(b"author", true);
    put(&456i64.to_be_bytes(), false);
    put(b"witness", true);
    assert_eq!(m.witness_bytes("main", 456, "witness"), want);
}
// ts: WitnessReceipt › does not verify against a different witness key
#[test]
fn other_witness_key() {
    let mut m = stamped(DB, AT);
    m.received_by_public_key = Some(witness(2).public_pem);
    assert!(!m.verify_witness(DB));
}
// ts: WitnessReceipt › verifies the index-keyed object older SQLite stores returned
// ts: WitnessReceipt › verifies base64 and a view into a larger buffer
#[test]
fn stored_signature_forms() {
    let m = stamped(DB, AT);
    let mut json = serde_json::to_value(&m).unwrap();
    let sig = unb64(json["receivedDateSignature"].as_str().unwrap()).unwrap();
    assert!(serde_json::from_value::<EntryMeta>(json.clone()).unwrap().verify_witness(DB));
    json["receivedDateSignature"] =
        sig.iter().enumerate().map(|(i, b)| (i.to_string(), json!(b))).collect::<serde_json::Map<_, _>>().into();
    let old: EntryMeta = serde_json::from_value(json).unwrap();
    assert!(old.verify_witness(DB));
    assert_eq!(old.received_date_signature, m.received_date_signature);
}
// ts: WitnessReceipt › returns false instead of throwing for a signature or key that is no Ed25519 input
#[test]
fn unusable_signature_or_key() {
    let m = stamped(DB, AT);
    let mut json = serde_json::to_value(&m).unwrap();
    json["receivedDateSignature"] = json!({ "a": 1 });
    assert!(!serde_json::from_value::<EntryMeta>(json).unwrap().verify_witness(DB));
    let mut bad_key = m.clone();
    bad_key.received_by_public_key = Some("-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----".into());
    assert!(!bad_key.verify_witness(DB));
}

// ts: StoreEntryTime › is false for a witnessed entry (receivedAt present), versioned or not
// ts: StoreEntryTime › is false for a legacy un-witnessed entry (no entryVersion)
// ts: StoreEntryTime › is true for a versioned un-witnessed entry (waiting to be pushed)
#[test]
fn provisional_entries() {
    assert!(!entry(json!({ "receivedAt": 500, "entryVersion": 2 })).is_provisional());
    assert!(!entry(json!({ "receivedAt": 500 })).is_provisional());
    assert!(!entry(json!({})).is_provisional());
    assert!(entry(json!({ "entryVersion": 2 })).is_provisional());
}
// ts: StoreEntryTime › still counts as written in the witness era if its metadata is signed
#[test]
fn whose_version_was_taken_off() {
    let stripped = entry(json!({ "createdAt": 1000, "metadataSignature": "AQ==" }));
    assert!(stripped.is_versioned() && stripped.is_provisional());
    assert_eq!(stripped.trusted_time(9000), 9000);
    assert_eq!(EntryMeta { received_at: Some(500), ..stripped }.trusted_time(9000), 500);
}
// ts: StoreEntryTime › uses receivedAt for a witnessed entry, ignoring now and createdAt
// ts: StoreEntryTime › uses createdAt for a legacy un-witnessed entry (stable historical slot)
// ts: StoreEntryTime › uses now for a versioned un-witnessed entry (provisional head)
#[test]
fn trusted_time_by_kind() {
    let time = |v: Value| entry(v).trusted_time(9000);
    assert_eq!(time(json!({ "receivedAt": 500, "createdAt": 1000 })), 500);
    assert_eq!(time(json!({ "receivedAt": 500, "createdAt": 1000, "entryVersion": 2 })), 500);
    assert_eq!(time(json!({ "createdAt": 1000 })), 1000);
    assert_eq!(time(json!({ "createdAt": 1000, "entryVersion": 2 })), 9000);
}
