//! Copying documents. Counterparts of the TypeScript suites CopyDocument,
//! CopyDocumentAttachments, CopyDocumentProvenance, ShardDatabase and
//! ShardAccessControl.
mod common;
use common::*;
use mindoodb_core::attribution::Attribution;
use mindoodb_core::clock;
use mindoodb_core::copy::*;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::{Document, Snapshots};
use mindoodb_core::files::{Extraction, ExtractionStatus};
use mindoodb_core::keys::{KeyBag, DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::rights::Rule;
use mindoodb_core::sealed::ReaderOptions;
use mindoodb_core::tenant::Kind;
use mindoodb_core::{Entry, EntryMeta, Tenant};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::atomic::AtomicBool;

const GRAFT: CopyOptions = CopyOptions { history: true, target: Target::Same, keep_authors: true, ..NONE };
const REPLAY: CopyOptions = CopyOptions { history: true, ..NONE };
const NONE: CopyOptions = CopyOptions {
    history: false,
    target: Target::New,
    id_prefix: None,
    assume_unique_id: false,
    keep_authors: false,
    key_id: None,
    readers: None,
    reader_options: ReaderOptions { without_me: false, strict: false, without_history: false, signer: None },
    without_provenance: false,
    without_attachments: false,
    at: None,
    basis: mindoodb_core::time::TimeBasis::Author,
    signer: None,
    progress: None,
    cancel: None,
    batch: 0,
    skip_rules: false,
};
const B: &str = "beta-tenant";

/// With a second key.
fn alpha() -> Tenant {
    let t = tenant();
    t.keys().set(T, "altkey", vec![3; 32], None).unwrap();
    t
}
/// Another tenant with other people and keys.
fn beta() -> Tenant {
    let mut keys = KeyBag::new(people().wrapping.clone());
    keys.set(B, DEFAULT_KEY, vec![4; 32], None).unwrap();
    keys.set(B, PUBLIC_INFOS_KEY, vec![5; 32], None).unwrap();
    let t = Tenant::open(B, &people().me.user_signing_key_pair.public_key, &people().other, PW, keys, None).unwrap();
    t.register_user(&people().me.unlock(PW).unwrap(), &people().other.to_public(), None).unwrap();
    t
}
fn dbs(t: &Tenant) -> (Db<'_>, Db<'_>) {
    let open = |id| t.open_db(id).unwrap().with_chunk_bytes(128);
    (open("source-db"), open("target-db"))
}
fn seed_with(db: &Db, new: NewDoc, fields: Value, revisions: usize) -> String {
    let mut doc = db.create_doc(new).unwrap();
    let fields: Vec<(&str, Value)> = fields.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    db.change(&mut doc, &fields).unwrap();
    for i in 1..=revisions {
        db.change(&mut doc, &[("revision", json!(i))]).unwrap();
    }
    doc.id
}
fn seed(db: &Db, revisions: usize) -> String {
    seed_with(db, NewDoc::default(), json!({ "title": "Report", "tag": "q3" }), revisions)
}
fn entries(db: &Db, id: &str) -> Vec<EntryMeta> {
    let mut m = db.store().doc_metas(id).unwrap();
    m.sort_by(|a, b| a.id.cmp(&b.id));
    m
}
fn chunks(db: &Db, id: &str) -> Vec<EntryMeta> {
    let mut m = db.tenant().store(db.id(), Kind::Attachments).unwrap().lock().unwrap().doc_metas(id).unwrap();
    m.sort_by(|a, b| a.id.cmp(&b.id));
    m
}
fn ids(m: &[EntryMeta]) -> Vec<&str> {
    m.iter().map(|m| m.id.as_str()).collect()
}
fn hashes(m: &[EntryMeta]) -> Vec<&str> {
    let mut h: Vec<&str> = m.iter().map(|m| m.content_hash.as_str()).collect();
    h.sort();
    h
}
fn field(db: &Db, id: &str, key: &str) -> Value {
    db.get(id).unwrap().get(key).unwrap().unwrap_or(Value::Null)
}
fn numbers(n: usize, seed: usize) -> Vec<u8> {
    (0..n).map(|i| ((i * seed + 13) % 256) as u8).collect()
}
fn with_file(db: &Db) -> (String, String, Vec<u8>) {
    let (mut doc, bytes, mut id) = (db.create(None, &[]).unwrap(), numbers(1000, 7), String::new());
    db.edit(&mut doc, |d| {
        d.set("title", "With attachment")?;
        id = d.add_attachment("payload.bin", "application/octet-stream", &bytes[..])?.attachment_id;
        Ok(())
    })
    .unwrap();
    (doc.id, id, bytes)
}
fn read(db: &Db, doc: &str, file: &str) -> Vec<u8> {
    db.read_attachment(&db.get(doc).unwrap(), file).unwrap()
}
fn same_entries(a: &[EntryMeta], b: &[EntryMeta]) {
    assert_eq!(ids(a), ids(b));
    for (a, b) in a.iter().zip(b) {
        assert_eq!((&a.content_hash, &a.created_by_public_key, a.created_at), (&b.content_hash, &b.created_by_public_key, b.created_at));
        assert_eq!((&a.metadata_signature, &a.signature, &a.entry_type), (&b.metadata_signature, &b.signature, &b.entry_type));
    }
}

// ---- what is possible

// ts: CopyDocument › reports flatten as the zero-config strategy
// ts: CopyDocument › allows graft for the one configuration that keeps signatures valid
// ts: CopyDocument › refuses preserve under a new document id and says why
// ts: CopyDocument › refuses preserve in flatten mode
// ts: CopyDocument › refuses preserve when the encryption key changes
// ts: CopyDocument › refuses a same-database copy onto the same document id
// ts: CopyDocument › refuses the tenant directory database as a target
// ts: CopyDocument › throws rather than silently downgrading when preserve is impossible
#[test]
fn what_can_be_copied() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let id = seed(&from, 0);
    let ask = |to: &Db, o: CopyOptions| from.can_copy_doc(&id, to, &o).unwrap();
    let f = ask(&to, NONE);
    assert_eq!((f.allowed, f.strategy, f.keeps_authors(), f.same_store, f.merges), (true, Strategy::Flatten, false, false, false));
    let f = ask(&to, GRAFT);
    assert_eq!((f.allowed, f.strategy, f.keeps_authors(), f.reencrypts, f.obstacles), (true, Strategy::Graft, true, false, vec![]));
    let refused = |to: &Db, o, why| {
        let f = ask(to, o);
        assert!(!f.allowed && f.obstacles == [why], "{f:?}");
        assert!(why_not(&from, &id, to, o).contains(&why.to_string()));
        f
    };
    refused(&to, CopyOptions { target: Target::New, ..GRAFT }, Obstacle::DifferentDocId);
    assert!(why_not(&from, &id, &to, CopyOptions { target: Target::New, ..GRAFT }).contains("preserve"));
    refused(&to, CopyOptions { history: false, ..GRAFT }, Obstacle::Flat);
    assert!(refused(&to, CopyOptions { key_id: Some("altkey"), ..GRAFT }, Obstacle::DifferentKey).reencrypts);
    refused(&from, CopyOptions { target: Target::Same, ..REPLAY }, Obstacle::SameDocument);
    refused(&from, CopyOptions { target: Target::Same, ..NONE }, Obstacle::SameDocument);
    refused(&t.open_db("directory").unwrap(), NONE, Obstacle::DirectoryDatabase);
    assert!(entries(&to, &id).is_empty());
    assert!(why(from.copy_doc("missing", &to, &NONE)).contains("was not found"));
}
fn why_not(from: &Db, id: &str, to: &Db, o: CopyOptions) -> String {
    why(from.copy_doc(id, to, &o))
}

// ---- the current state

// ts: CopyDocument › copies the current state as a single fresh change
// ts: CopyDocument › records document-level provenance in the payload by default
// ts: CopyDocument › omits provenance when disabled
// ts: CopyDocument › honors an explicit target document id
// ts: CopyDocument › costs a single store entry when nothing needs a follow-up change
// ts: CopyDocument › adds a second entry only for what the create cannot carry
// ts: CopyDocument › does not carry the source's internal underscore fields
#[test]
fn flat_copies() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let id = seed(&from, 3);
    let c = from.copy_doc(&id, &to, &NONE).unwrap();
    assert_eq!((c.strategy, &c.source_id, c.merged, c.cancelled), (Strategy::Flatten, &id, false, false));
    assert_ne!(c.doc_id, id);
    let copy = to.get(&c.doc_id).unwrap().to_json().unwrap();
    assert_eq!((&copy["title"], &copy["tag"], &copy["revision"]), (&json!("Report"), &json!("q3"), &json!(3)));
    assert_eq!(copy.get("_lastModified"), None);
    let p = &copy["_provenance"];
    assert_eq!((&p["sourceDocId"], &p["sourceDbId"], &p["sourceTenantId"]), (&json!(id), &json!("source-db"), &json!(T)));
    assert_eq!((&p["copiedByPublicKey"], p.get("sourceAtTimestamp")), (&json!(t.user().user_signing_public_key), None));
    // TypeScript needs a second entry for the provenance. Here the first one holds it.
    let made = entries(&to, &c.doc_id);
    assert_eq!((made.len(), made[0].entry_type.as_str(), c.entries, c.bytes as i64), (1, "doc_create", 1, made[0].encrypted_size));

    let plain = CopyOptions { without_provenance: true, ..NONE };
    let c = from.copy_doc(&id, &to, &plain).unwrap();
    assert_eq!(field(&to, &c.doc_id, "_provenance"), Value::Null);
    let c = from.copy_doc(&id, &to, &CopyOptions { target: Target::Named("explicit_copy_id"), ..plain }).unwrap();
    assert_eq!((c.doc_id.as_str(), c.entries, field(&to, "explicit_copy_id", "title")), ("explicit_copy_id", 2, json!("Report")));
    // Into a document that exists: its other fields stay.
    to.change(&mut to.get("explicit_copy_id").unwrap(), &[("mine", json!(1)), ("title", json!("x"))]).unwrap();
    let c = from.copy_doc(&id, &to, &CopyOptions { target: Target::Named("explicit_copy_id"), ..plain }).unwrap();
    assert_eq!((c.merged, c.entries), (true, 1));
    assert_eq!((field(&to, "explicit_copy_id", "mine"), field(&to, "explicit_copy_id", "title")), (json!(1), json!("Report")));
    // Generated ids may start with a digit, chosen ones may not.
    assert!(why_not(&from, &id, &to, CopyOptions { target: Target::Same, ..plain }).contains("copy with history"));
    from.delete(&id).unwrap();
    assert!(why_not(&from, &id, &to, NONE).contains("deleted"));
}

// ts: CopyDocument › folds a kept document id into one entry when the caller asserts uniqueness
// ts: CopyDocument › keeps the convergent seed change when uniqueness is not asserted
// ts: CopyDocument › ignores the uniqueness assertion in history mode, which synthesizes no create
#[test]
fn flat_copies_that_keep_their_id() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let one = |unique| {
        let id = seed_with(&from, NewDoc { id_prefix: Some("inv2025"), ..Default::default() }, json!({ "title": "Report" }), 2);
        let o = CopyOptions { target: Target::Same, without_provenance: true, assume_unique_id: unique, ..NONE };
        assert_eq!(from.copy_doc(&id, &to, &o).unwrap().doc_id, id);
        assert_eq!((field(&to, &id, "title"), field(&to, &id, "revision")), (json!("Report"), json!(2)));
        entries(&to, &id).len()
    };
    assert_eq!((one(true), one(false)), (1, 2));
    let id = seed(&from, 1);
    let c = from.copy_doc(&id, &to, &CopyOptions { assume_unique_id: true, ..GRAFT }).unwrap();
    assert_eq!(c.entries, entries(&from, &id).len());
    same_entries(&entries(&to, &id), &entries(&from, &id));
}

// ts: CopyDocument › copies the state as of a past timestamp when asked
// ts: CopyDocument › preserves the full revision history so time travel still works
#[test]
fn earlier_states() {
    let t = alpha();
    let (from, to) = dbs(&t);
    clock::fix(Some(1_800_000_000_000));
    let id = seed_with(&from, NewDoc::default(), json!({ "stage": "draft" }), 0);
    clock::fix(Some(1_800_000_001_000));
    from.change(&mut from.get(&id).unwrap(), &[("stage", json!("final"))]).unwrap();
    let at = 1_800_000_000_500;
    let c = from.copy_doc(&id, &to, &CopyOptions { at: Some(at), ..NONE }).unwrap();
    assert_eq!(field(&to, &c.doc_id, "stage"), "draft");
    assert_eq!(to.get(&c.doc_id).unwrap().get("_provenance").unwrap().unwrap()["sourceAtTimestamp"], json!(at));
    assert!(why_not(&from, &id, &to, CopyOptions { at: Some(1), ..NONE }).contains("did not exist at"));
    from.copy_doc(&id, &to, &GRAFT).unwrap();
    assert_eq!(field(&to, &id, "stage"), "final");
    assert_eq!(to.get_at(&id, at).unwrap().unwrap().get("stage").unwrap(), Some(json!("draft")));
    // A view of the past gives what it shows, or everything.
    let past = t.open_db_at("source-db", at).unwrap();
    let c = past.copy_doc(&id, &to, &NONE).unwrap();
    assert_eq!(field(&to, &c.doc_id, "stage"), "draft");
    let c = past.copy_doc(&id, &to, &REPLAY).unwrap();
    assert_eq!(field(&to, &c.doc_id, "stage"), "final");
    assert!(why(from.copy_doc(&id, &past, &NONE)).contains("read-only"));
    clock::fix(None);
}

#[test]
fn flat_copies_keep_types_and_formatting() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let mut doc = from.create(None, &[("text", json!("hello world")), ("rows", json!([{ "t": "a" }, 1, null]))]).unwrap();
    from.edit(&mut doc, |d| {
        d.set("atomic", mindoodb_core::value::atomic("one piece"))?;
        d.set("when", mindoodb_core::value::timestamp(1_700_000_000_000))
    })
    .unwrap();
    let c = from.copy_doc(&doc.id, &to, &NONE).unwrap();
    let copy = to.get(&c.doc_id).unwrap();
    for key in ["text", "atomic", "when", "rows"] {
        assert_eq!(copy.get(key).unwrap(), doc.get(key).unwrap(), "{key}");
        assert_eq!(copy.field_type(key).unwrap(), doc.field_type(key).unwrap(), "{key}");
    }
}

// ---- entries as they are

// ts: CopyDocument › copies every entry byte-for-byte with the original signer intact
// ts: CopyDocument › strips the source database's witness receipt fields
// ts: CopyDocument › is idempotent: a second pass copies nothing
// ts: CopyDocument › carries only the delta when the source gains changes between passes
// ts: CopyDocument › inherits the source key when none is named
#[test]
fn grafts() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let id = seed_with(&from, NewDoc { key_id: Some("altkey"), ..Default::default() }, json!({ "title": "Report" }), 2);
    stamp(&t, "source-db", 5000);
    let c = from.copy_doc(&id, &to, &GRAFT).unwrap();
    assert_eq!((c.strategy, c.entries, &c.doc_id, c.merged), (Strategy::Graft, 4, &id, false));
    let there = entries(&to, &id);
    same_entries(&there, &entries(&from, &id));
    for m in &there {
        assert!(m.received_at.is_none() && m.received_by_public_key.is_none() && m.received_date_signature.is_none());
        assert!(m.is_provisional() && m.decryption_key_id == "altkey" && m.provenance.is_none());
    }
    let c = from.copy_doc(&id, &to, &GRAFT).unwrap();
    assert_eq!((c.entries, c.bytes, c.merged), (0, 0, true));
    from.change(&mut from.get(&id).unwrap(), &[("title", json!("Report v2"))]).unwrap();
    assert_eq!(from.copy_doc(&id, &to, &GRAFT).unwrap().entries, 1);
    assert_eq!(field(&to, &id, "title"), "Report v2");
}

// ---- every change again

// ts: CopyDocument › keeps the revision history but re-authors every entry
// ts: CopyDocument › rewrites entry ids under the target document id
// ts: CopyDocument › produces deterministic ids, so a re-run is a no-op
// ts: CopyDocument › re-encrypts under a different key id
// ts: CopyDocument › flattens under an explicitly named key
// ts: CopyDocument › re-keys a document that was written under a non-default key
#[test]
fn replays() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let id = seed(&from, 2);
    let c = from.copy_doc(&id, &to, &REPLAY).unwrap();
    assert_eq!((c.strategy, c.entries), (Strategy::Replay, 4));
    let there = entries(&to, &c.doc_id);
    assert!(there.len() == 4 && there.iter().all(|m| m.doc_id == c.doc_id && m.id.starts_with(&format!("{}_d_", c.doc_id))));
    assert_eq!((field(&to, &c.doc_id, "title"), field(&to, &c.doc_id, "revision")), (json!("Report"), json!(2)));
    assert_eq!(to.history(&c.doc_id).unwrap().count(), 4);
    // Every entry stands on its own signature.
    let all: Vec<Entry> = to.store().doc_entries(&c.doc_id).unwrap();
    all.iter().for_each(|e| e.verify().unwrap());

    let same = CopyOptions { target: Target::Same, ..REPLAY };
    assert_eq!((from.copy_doc(&id, &to, &same).unwrap().entries, from.copy_doc(&id, &to, &same).unwrap().entries), (4, 0));

    let keyed = |db: &Db, id: &str, key: &str| {
        let m = entries(db, id);
        assert!(!m.is_empty() && m.iter().all(|m| m.decryption_key_id == key));
        assert_eq!(field(db, id, "title"), "Report");
    };
    let alt = CopyOptions { key_id: Some("altkey"), ..REPLAY };
    let c = from.copy_doc(&id, &to, &alt).unwrap();
    keyed(&to, &c.doc_id, "altkey");
    keyed(&to, &from.copy_doc(&id, &to, &CopyOptions { history: false, ..alt }).unwrap().doc_id, "altkey");
    keyed(&from, &to.copy_doc(&c.doc_id, &from, &CopyOptions { key_id: Some("default"), ..REPLAY }).unwrap().doc_id, "default");
}

// ts: CopyDocument › reports progress and stops on abort
// ts: CopyDocument › returns cancelled with a resumable target id when aborted up front
#[test]
fn progress_and_cancelling() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let id = seed(&from, 4);
    let seen = RefCell::new(vec![]);
    let tell = |p: &Progress| seen.borrow_mut().push(p.clone());
    let o = CopyOptions { progress: Some(&tell), batch: 2, ..REPLAY };
    assert!(!from.copy_doc(&id, &to, &o).unwrap().cancelled);
    let seen = seen.take();
    assert_eq!((seen[0].phase, seen.last().unwrap().phase), (Phase::Preparing, Phase::Complete));
    let moving: Vec<(usize, usize, usize)> =
        seen.iter().filter(|p| p.phase == Phase::Transferring).map(|p| (p.entries, p.scanned, p.total)).collect();
    assert_eq!(moving, [(2, 2, 6), (4, 4, 6), (6, 6, 6)]);

    let stop = AtomicBool::new(true);
    for o in [CopyOptions { target: Target::Same, ..REPLAY }, NONE] {
        let c = from.copy_doc(&id, &to, &CopyOptions { cancel: Some(&stop), ..o }).unwrap();
        assert_eq!((c.cancelled, c.entries, c.doc_id == id), (true, 0, o.history));
    }
    // In the middle, and on from there.
    let stop = AtomicBool::new(false);
    let halt = |p: &Progress| stop.store(p.entries >= 2, std::sync::atomic::Ordering::Relaxed);
    let same = CopyOptions { target: Target::Same, batch: 2, ..REPLAY };
    let c = from.copy_doc(&id, &to, &CopyOptions { cancel: Some(&stop), progress: Some(&halt), ..same }).unwrap();
    assert_eq!((c.cancelled, c.entries, field(&to, &id, "title")), (true, 2, json!("Report")));
    assert_eq!(from.copy_doc(&id, &to, &same).unwrap().entries, 4);
    assert_eq!(field(&to, &id, "revision"), 4);
}

// ts: CopyDocument › flattens into a fresh document and leaves the original alone
// ts: CopyDocument › replays the history under a new document id, keeping both copies readable
// ts: CopyDocument › re-encrypts an in-place copy under a different key
#[test]
fn duplicates_in_place() {
    let t = alpha();
    let (db, _) = dbs(&t);
    let id = seed(&db, 2);
    let before = entries(&db, &id);
    for o in [CopyOptions { without_provenance: true, ..NONE }, REPLAY, CopyOptions { key_id: Some("altkey"), ..REPLAY }] {
        let c = db.copy_doc(&id, &db, &o).unwrap();
        assert_ne!(c.doc_id, id);
        let copies = entries(&db, &c.doc_id);
        assert_eq!(copies.len(), if o.history { before.len() } else { 1 });
        assert!(copies.iter().all(|m| m.id.starts_with(&format!("{}_", c.doc_id)) && m.decryption_key_id == o.key_id.unwrap_or("default")));
        assert_eq!((field(&db, &c.doc_id, "revision"), field(&db, &id, "revision")), (json!(2), json!(2)));
        same_entries(&entries(&db, &id), &before);
    }
}

// ts: CopyDocument › copies nested values under %s
#[test]
fn copies_nested_values() {
    use mindoodb_core::value;
    let t = alpha();
    let from = t.open_db("source-db").unwrap();
    let day = value::timestamp(1_700_000_000_000);
    let address = json!({ "city": "Rome", "geo": { "lat": 41.9, "tags": ["old", { "note": null }] }, "since": day });
    let fields = json!({ "address": address, "lines": [{ "product": { "name": "Milk" }, "count": 2 }, ["a", ["b"]]],
        "due": day, "raw": value::bytes(&[1, 2, 3]), "empty": {}, "none": [] });
    let id = seed_with(&from, NewDoc::default(), fields.clone(), 0);
    let named = CopyOptions { target: Target::Named("nested_copy_id"), ..NONE };
    for (n, o) in
        [NONE, CopyOptions { at: Some(i64::MAX), ..NONE }, named, CopyOptions { assume_unique_id: true, ..named }].iter().enumerate()
    {
        let to = t.open_db(&format!("target-{n}")).unwrap();
        let c = from.copy_doc(&id, &to, o).unwrap();
        let mut copy = to.get(&c.doc_id).unwrap();
        for k in fields.as_object().unwrap().keys() {
            assert_eq!(copy.get(k.as_str()).unwrap(), from.get(&id).unwrap().get(k.as_str()).unwrap(), "{k}");
        }
        to.edit(&mut copy, |d| {
            assert_eq!((d.typed("due")?, d.typed("raw")?), (Some(day.clone()), Some(value::bytes(&[1, 2, 3]))));
            Ok(())
        })
        .unwrap();
        // The copy is a document of its own.
        to.edit(&mut copy, |d| d.set(mindoodb_core::path!["address", "city"], "Oslo")).unwrap();
        assert_eq!(field(&from, &id, "address")["city"], "Rome");
    }
}

// ts: CopyDocument › forces replay and re-encryption, and reports the reason
// ts: CopyDocument › copies history into the other tenant when re-authoring
// ts: CopyDocument › flattens into the other tenant
#[test]
fn into_another_tenant() {
    let (t, b) = (alpha(), beta());
    let (from, to) = (t.open_db("same-name").unwrap(), b.open_db("same-name").unwrap());
    let id = seed(&from, 2);
    let f = from.can_copy_doc(&id, &to, &GRAFT).unwrap();
    assert!(!f.allowed && f.reencrypts && !f.same_store && f.obstacles == [Obstacle::DifferentTenant]);
    let c = from.copy_doc(&id, &to, &CopyOptions { target: Target::Same, ..REPLAY }).unwrap();
    assert_eq!((c.strategy, field(&to, &id, "revision")), (Strategy::Replay, json!(2)));
    assert!(entries(&to, &id).iter().all(|m| m.created_by_public_key == b.user().user_signing_public_key));
    let c = from.copy_doc(&id, &to, &NONE).unwrap();
    assert_eq!(field(&to, &c.doc_id, "title"), "Report");
}

#[test]
fn a_copy_says_who_wrote_it() {
    let t = alpha();
    let (from, to) = dbs(&t);
    t.register_user(&people().admin_key, &people().other.to_public(), None).unwrap();
    let other = people().other.unlock(PW).unwrap();
    let id = seed(&from, 1);
    for o in [NONE, REPLAY, CopyOptions { target: Target::Named("named"), ..NONE }] {
        let c = from.copy_doc(&id, &to, &CopyOptions { signer: Some(&other), ..o }).unwrap();
        assert!(entries(&to, &c.doc_id).iter().all(|m| m.created_by_public_key == other.signing_public_pem));
    }
}

// Whoever replays a change signs it. That must not make changes count that did not.
#[test]
fn replays_leave_out_what_does_not_count() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let id = seed(&from, 0);
    let stranger = people().other.unlock(PW).unwrap();
    let mut doc: Document = from.get(&id).unwrap();
    let bad = doc.change(&t.keys().ring(T), &stranger, &[("title", json!("forged"))]).unwrap();
    from.store().put(&[bad]).unwrap();
    assert_eq!(field(&from, &id, "title"), "Report");
    let c = from.copy_doc(&id, &to, &REPLAY).unwrap();
    assert_eq!((c.entries, field(&to, &c.doc_id, "title")), (2, json!("Report")));
    from.copy_doc(&id, &to, &GRAFT).unwrap();
    assert_eq!(field(&to, &id, "title"), "Report");
}

#[test]
fn snapshots_and_deletions_come_along() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let from = from.with_snapshots(Snapshots { min_changes: 2, cooldown_ms: 0 });
    let id = seed(&from, 4);
    let c = from.copy_doc(&id, &to, &REPLAY).unwrap();
    let copies = entries(&to, &c.doc_id);
    let snapshots: Vec<_> = copies.iter().filter(|m| m.entry_type == "doc_snapshot").collect();
    assert!(!snapshots.is_empty());
    for s in &snapshots {
        let heads = s.extra["snapshotHeadEntryIds"].as_array().unwrap();
        assert!(!heads.is_empty() && heads.iter().all(|h| copies.iter().any(|m| m.id == h.as_str().unwrap())));
    }
    let copy = to.get(&c.doc_id).unwrap();
    assert!(copy.snapshot.is_some());
    assert_eq!(copy.get("revision").unwrap(), Some(json!(4)));
    from.delete(&id).unwrap();
    let c = from.copy_doc(&id, &to, &REPLAY).unwrap();
    assert!(to.deleted_doc_ids(&[]).unwrap().contains(&c.doc_id));
    // It can be brought back there.
    to.undelete(&c.doc_id).unwrap();
    assert_eq!(field(&to, &c.doc_id, "revision"), 4);
}

// ---- where it came from

// ts: CopyDocumentProvenance › records a cryptographically verifiable origin on every replayed entry
// ts: CopyDocumentProvenance › reports payloadUnchanged when the copy reuses the original ciphertext
// ts: CopyDocumentProvenance › reports payloadUnchanged false once the copy is re-encrypted
// ts: CopyDocumentProvenance › binds provenance into the copy's own metadata signature
// ts: CopyDocumentProvenance › rejects a tampered provenance record
// ts: CopyDocumentProvenance › reports absent for entries that were never copied
// ts: CopyDocumentProvenance › reports unverifiable when the source entry predates metadataSignature
// ts: CopyDocumentProvenance › omits provenance when the caller opts out
// ts: CopyDocumentProvenance › does not add provenance to grafted entries, whose originals are intact
#[test]
fn origins() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let id = seed(&from, 1);
    assert!(entries(&from, &id).iter().all(|m| m.origin().is_none()));
    let copy = |o: CopyOptions| entries(&to, &from.copy_doc(&id, &to, &o).unwrap().doc_id);
    for (key_id, same) in [(None, true), (Some("altkey"), false)] {
        let made = copy(CopyOptions { key_id, ..REPLAY });
        assert_eq!(made.len(), 3);
        for m in made {
            let o = m.origin().unwrap();
            assert_eq!((o.status, o.same_content), (OriginStatus::Verified, same));
            assert_eq!((&o.record["sourceTenantId"], &o.record["sourceDbId"]), (&json!(T), &json!("source-db")));
            let source = &o.record["source"];
            assert_eq!((&source["docId"], &source["createdByPublicKey"]), (&json!(id), &json!(t.user().user_signing_public_key)));
        }
    }
    let mut m = copy(REPLAY).remove(0);
    let with = m.signing_bytes().unwrap();
    m.provenance.as_mut().unwrap()["source"]["docId"] = json!("someOtherDoc");
    assert_eq!(m.origin().unwrap().status, OriginStatus::Invalid);
    m.provenance.as_mut().unwrap().as_object_mut().unwrap().remove("sourceMetadataSignature");
    assert_eq!(m.origin().unwrap().status, OriginStatus::Unverifiable);
    m.provenance = None;
    assert!(m.signing_bytes().unwrap().len() < with.len());
    assert!(copy(CopyOptions { without_provenance: true, ..REPLAY }).iter().chain(&copy(GRAFT)).all(|m| m.provenance.is_none()));
}

// ts: CopyDocumentProvenance › stays verifiable even though the source author is unknown to the target tenant
// ts: CopyDocumentProvenance › chains provenance through a copy of a copy
#[test]
fn origins_across_tenants() {
    let (t, b) = (alpha(), beta());
    let ((from, middle), to) = (dbs(&t), b.open_db("beta-db").unwrap());
    let id = seed(&from, 0);
    let first = from.copy_doc(&id, &middle, &REPLAY).unwrap();
    let second = middle.copy_doc(&first.doc_id, &to, &REPLAY).unwrap();
    for m in entries(&to, &second.doc_id) {
        let o = m.origin().unwrap();
        assert_eq!((o.status, o.same_content), (OriginStatus::Verified, false));
        assert_eq!(m.created_by_public_key, b.user().user_signing_public_key);
        let inner = &o.record["source"]["provenance"];
        assert_eq!((&o.record["sourceTenantId"], &o.record["sourceDbId"]), (&json!(T), &json!("target-db")));
        assert_eq!((&inner["sourceDbId"], &inner["source"]["docId"]), (&json!("source-db"), &json!(id)));
    }
}

// ts: ChangeAttribution › is carried along by history copies, not by flatten copies
#[test]
fn who_acted_for_the_user() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let agent = Attribution::agent("webmcp");
    let mut doc = from.attributed(&agent).unwrap().create(None, &[("a", json!(1))]).unwrap();
    from.change(&mut doc, &[("a", json!(2))]).unwrap();
    let seen = |o: CopyOptions| {
        let id = from.copy_doc(&doc.id, &to, &o).unwrap().doc_id;
        to.history_page(&id, 0, 10, true).unwrap().events.into_iter().map(|e| e.attribution).collect::<Vec<_>>()
    };
    assert_eq!(seen(GRAFT), [Some(agent.clone()), None]);
    assert_eq!(seen(REPLAY), [Some(agent), None]);
    assert_eq!(seen(NONE), [None]);
}

// ---- files

// ts: CopyDocumentAttachments › carries chunks verbatim under a graft, so the ids stay stable
// ts: CopyDocumentAttachments › keeps chunk ids on a replay too, so the replayed payloads still resolve
// ts: CopyDocumentAttachments › re-uploads attachments under fresh ids when flattening
// ts: CopyDocumentAttachments › skips attachments when the caller opts out
// ts: CopyDocumentAttachments › duplicates the bytes: content dedup does not cross a store boundary
// ts: CopyDocumentAttachments › re-encrypts the chunks and still streams the original bytes back
// ts: CopyDocumentAttachments › re-encrypts every chunk under the target tenant key
#[test]
fn files() {
    let (t, b) = (alpha(), beta());
    let ((from, to), far) = (dbs(&t), b.open_db("beta-db").unwrap());
    let (id, file, bytes) = with_file(&from);
    let there = chunks(&from, &id);
    assert_eq!(there.len(), 8);
    let size: i64 = there.iter().map(|m| m.encrypted_size).sum();

    let c = from.copy_doc(&id, &to, &GRAFT).unwrap();
    same_entries(&chunks(&to, &id), &there);
    assert_eq!((c.attachments, c.bytes as i64 > size, c.entries, c.missing_files.len()), (1, true, 10, 0));
    assert_eq!(read(&to, &id, &file), bytes);

    let c = from.copy_doc(&id, &t.open_db("second").unwrap(), &CopyOptions { target: Target::Same, ..REPLAY }).unwrap();
    assert_eq!(c.attachments, 1);
    let second = t.open_db("second").unwrap();
    assert_eq!((ids(&chunks(&second, &id)), read(&second, &id, &file)), (ids(&there), bytes.clone()));

    let c = from.copy_doc(&id, &to, &NONE).unwrap();
    let copy = to.get(&c.doc_id).unwrap().attachments().unwrap();
    assert_eq!((copy.len(), copy[0].file_name.as_str(), c.attachments, c.entries), (1, "payload.bin", 1, 9));
    assert!(copy[0].attachment_id != file && read(&to, &c.doc_id, &copy[0].attachment_id) == bytes);

    for o in [GRAFT, NONE] {
        let without = t.open_db("without").unwrap();
        let c = from.copy_doc(&id, &without, &CopyOptions { without_attachments: true, ..o }).unwrap();
        assert_eq!((c.attachments, chunks(&without, &c.doc_id).len(), c.missing_files), (0, 0, vec![file.clone()]));
    }

    let third = t.open_db("third").unwrap();
    for (db, o, key, by) in [
        (&third, CopyOptions { key_id: Some("altkey"), ..REPLAY }, "altkey", &t),
        (&far, CopyOptions { target: Target::Same, ..REPLAY }, "default", &b),
    ] {
        let c = from.copy_doc(&id, db, &o).unwrap();
        let new = chunks(db, &c.doc_id);
        assert_eq!(new.len(), there.len());
        for m in &new {
            assert_eq!((m.decryption_key_id.as_str(), &m.created_by_public_key), (key, &by.user().user_signing_public_key));
            assert!(!hashes(&there).contains(&m.content_hash.as_str()));
        }
        assert_eq!(read(db, &c.doc_id, &file), bytes);
        // More can be added to it there.
        let mut doc = db.get(&c.doc_id).unwrap();
        db.edit(&mut doc, |d| d.append_to_attachment(&file, &[1, 2][..])).unwrap();
        assert_eq!(read(db, &c.doc_id, &file), [&bytes[..], &[1, 2]].concat());
    }
}

// ts: CopyDocumentAttachments › copies several attachments on one document
// ts: CopyDocumentAttachments › resumes after cancellation without duplicating chunks
#[test]
fn several_files_and_resuming() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let (mut doc, data) = (from.create(None, &[]).unwrap(), [numbers(400, 3), numbers(700, 11)]);
    from.edit(&mut doc, |d| data.iter().try_for_each(|b| d.add_attachment("x", "y", &b[..]).map(|_| ()))).unwrap();
    let stop = AtomicBool::new(true);
    assert!(from.copy_doc(&doc.id, &to, &CopyOptions { cancel: Some(&stop), ..GRAFT }).unwrap().cancelled);
    // Files come first, so no document names what is not there yet.
    let stop = AtomicBool::new(false);
    let halt = |p: &Progress| stop.store(p.entries >= 3, std::sync::atomic::Ordering::Relaxed);
    let c = from.copy_doc(&doc.id, &to, &CopyOptions { cancel: Some(&stop), progress: Some(&halt), batch: 3, ..GRAFT }).unwrap();
    assert_eq!((c.cancelled, chunks(&to, &doc.id).len(), entries(&to, &doc.id).len()), (true, 3, 0));
    let c = from.copy_doc(&doc.id, &to, &GRAFT).unwrap();
    assert_eq!((c.cancelled, c.attachments), (false, 2));
    same_entries(&chunks(&to, &doc.id), &chunks(&from, &doc.id));
    for (a, b) in to.get(&doc.id).unwrap().attachments().unwrap().iter().zip(&data) {
        assert_eq!(&read(&to, &doc.id, &a.attachment_id), b);
    }
    assert_eq!(from.copy_doc(&doc.id, &to, &GRAFT).unwrap().attachments, 0);
}

// ts: CopyDocumentAttachments › re-prefixes chunk ids and re-points the copy at the chunks it owns
// ts: CopyDocumentAttachments › deduplicates the ciphertext, because the chunk IV is deterministic
#[test]
fn files_within_one_database() {
    let t = alpha();
    let (db, _) = dbs(&t);
    let (id, file, bytes) = with_file(&db);
    let there = chunks(&db, &id);
    let c = db.copy_doc(&id, &db, &REPLAY).unwrap();
    // A copy of the copy, whose first states name chunks of the original.
    let c2 = db.copy_doc(&c.doc_id, &db, &REPLAY).unwrap();
    for c in [&c, &c2] {
        let new = chunks(&db, &c.doc_id);
        assert!(new.iter().all(|m| m.id.starts_with(&format!("{}_a_", c.doc_id))));
        assert_eq!((hashes(&new), c.missing_files.len()), (hashes(&there), 0));
        assert_eq!(read(&db, &c.doc_id, &file), bytes);
        let last = db.get(&c.doc_id).unwrap().attachments().unwrap().remove(0).last_chunk_id;
        assert!(last.starts_with(&c.doc_id));
    }
    same_entries(&chunks(&db, &id), &there);
    // The copies do not need the original.
    let store = t.store(db.id(), Kind::Attachments).unwrap();
    store.lock().unwrap().purge_doc(&id).unwrap();
    assert_eq!((read(&db, &c.doc_id, &file), read(&db, &c2.doc_id, &file)), (bytes.clone(), bytes));
}

#[test]
fn files_of_earlier_states_in_a_copy_of_a_copy() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let (id, file, bytes) = with_file(&from);
    let middle = from.copy_doc(&id, &from, &REPLAY).unwrap().doc_id;
    let c = from.copy_doc(&middle, &to, &REPLAY).unwrap();
    assert!(c.missing_files.is_empty());
    let mut states = to.history(&c.doc_id).unwrap().map(|r| r.unwrap().doc).filter(|d| !d.attachments().unwrap().is_empty());
    let (first, last) = (states.next().unwrap(), states.last().unwrap());
    assert_ne!(first.attachments().unwrap()[0].last_chunk_id, last.attachments().unwrap()[0].last_chunk_id);
    for d in [first, last] {
        assert_eq!(to.read_attachment(&d, &file).unwrap(), bytes);
    }
}

#[test]
fn files_with_a_key_or_text_of_their_own() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let mut doc = from.create(None, &[]).unwrap();
    let mut file = String::new();
    from.edit(&mut doc, |d| {
        file = d.add_attachment_with_key("secret", "x", &[1, 2, 3][..], Some("altkey"))?.attachment_id;
        let done = Extraction { text: Some("one two".into()), status: Some(ExtractionStatus::Done), engine: Some("e".into()), at: Some(7) };
        d.set_extracted_text(&file, done)
    })
    .unwrap();
    // The document stays under its key, and the file under the one for fewer people.
    for o in [REPLAY, GRAFT, NONE] {
        let c = from.copy_doc(&doc.id, &to, &o).unwrap();
        assert!(chunks(&to, &c.doc_id).iter().all(|m| m.decryption_key_id == "altkey"));
        let f = to.get(&c.doc_id).unwrap().attachments().unwrap().remove(0);
        assert_eq!((f.extracted_text.as_deref(), f.extracted_at), (Some("one two"), Some(7)));
        assert_eq!(read(&to, &c.doc_id, &f.attachment_id), [1, 2, 3]);
    }
}

#[test]
fn files_that_are_not_here() {
    let t = alpha();
    let (from, to) = dbs(&t);
    let (id, file, bytes) = with_file(&from);
    let store = t.store(from.id(), Kind::Attachments).unwrap();
    let lost = chunks(&from, &id)[3].id.clone();
    let kept = store.lock().unwrap().get(std::slice::from_ref(&lost)).unwrap();
    store.lock().unwrap().delete(&[lost]).unwrap();
    assert!(from.copy_doc(&id, &to, &NONE).is_err());
    let all = from.copy_docs(&Selector { ids: &[&id], ..Default::default() }, &to, &GRAFT).unwrap();
    assert_eq!(all.documents[0].missing_files, vec![file.clone()]);
    assert!(why(all.moved()).contains("files of 1 document"));
    store.lock().unwrap().put(&kept).unwrap();
    let all = from.copy_docs(&Selector { ids: &[&id], ..Default::default() }, &to, &GRAFT).unwrap();
    assert_eq!((all.entries(), all.moved().unwrap(), read(&to, &id, &file)), (1, vec![id.as_str()], bytes));
}

// ---- many documents

struct Shards {
    old: Vec<String>,
    new: Vec<String>,
}
fn invoice(db: &Db, prefix: &str, fields: Value, revisions: usize) -> String {
    seed_with(db, NewDoc { id_prefix: Some(prefix), ..Default::default() }, fields, revisions)
}
fn shards(db: &Db) -> Shards {
    let mut old =
        vec![invoice(db, "inv2025", json!({ "year": 2025, "n": 1 }), 2), invoice(db, "inv2025", json!({ "year": 2025, "n": 2 }), 1)];
    old.sort();
    Shards { old, new: vec![invoice(db, "inv2026", json!({ "year": 2026 }), 1)] }
}
const OLD: Selector = Selector { ids: &[], prefixes: &["inv2025"] };
const NEW: Selector = Selector { ids: &[], prefixes: &["inv2026_"] };
fn sources(c: &CopiedDocs) -> Vec<String> {
    c.documents.iter().map(|d| d.source_id.clone()).collect()
}

// ts: ShardDatabase › splits one database into two by id prefix, losslessly
// ts: ShardDatabase › keeps the original signers and the full entry set on both shards
// ts: ShardDatabase › selects by explicit ids as well as by prefix
// ts: ShardDatabase › rejects a selector that matches nothing to select on
// ts: ShardDatabase › refuses the directory database as a shard target
// ts: ShardDatabase › reports per-document failures instead of aborting the run
#[test]
fn splitting_a_database() {
    let t = alpha();
    let (db, a) = dbs(&t);
    let b = t.open_db("shard-2026").unwrap();
    let s = shards(&db);
    let (first, second) = (db.copy_docs(&OLD, &a, &GRAFT).unwrap(), db.copy_docs(&NEW, &b, &GRAFT).unwrap());
    assert_eq!((sources(&first), sources(&second)), (s.old.clone(), s.new.clone()));
    assert!(first.failed.is_empty() && first.documents.iter().all(|d| d.strategy == Strategy::Graft));
    for (shard, ids, year) in [(&a, &s.old, 2025), (&b, &s.new, 2026)] {
        let mut there = shard.doc_ids(&[]).unwrap();
        there.sort();
        assert_eq!(&there, ids);
        for id in ids {
            same_entries(&entries(shard, id), &entries(&db, id));
            assert_eq!(field(shard, id, "year"), year);
        }
    }
    let c = t.open_db("third").unwrap();
    let r = db.copy_docs(&Selector { ids: &[&s.old[0], "doesNotExist"], ..Default::default() }, &c, &GRAFT).unwrap();
    assert_eq!((sources(&r), r.failed.len(), r.failed[0].0.as_str()), (vec![s.old[0].clone()], 1, "doesNotExist"));
    assert!(c.get(&s.old[1]).is_err());
    assert!(why(r.moved()).contains("failed to copy"));
    assert!(why(db.copy_docs(&Selector::default(), &c, &GRAFT)).contains("docIds or idPrefix"));
    assert!(why(db.copy_docs(&OLD, &t.open_db("directory").unwrap(), &NONE)).contains("directory"));
    assert!(db.copy_docs(&OLD, &c, &CopyOptions { target: Target::Named("x"), ..NONE }).is_err());
}

// ts: ShardDatabase › never touches an encryption key on the shard fast path
// ts: ShardAccessControl › lets an operator who cannot read the documents shard them anyway
#[test]
fn splitting_needs_no_key() {
    let t = alpha();
    let (db, _) = dbs(&t);
    let (id, file, bytes) = with_file(&db);
    t.register_user(&people().admin_key, &people().other.to_public(), Some("server")).unwrap();
    let blind = server_of(&t);
    let (from, to) = (blind.open_db("source-db").unwrap(), blind.open_db("target-db").unwrap());
    pull(&from, &db);
    pull_files(&blind, &t, "source-db");
    assert!(from.get(&id).is_err());
    let r = from.copy_docs(&Selector { prefixes: &[""], ..Default::default() }, &to, &GRAFT).unwrap();
    assert_eq!((sources(&r), r.attachments(), r.entries()), (vec![id.clone()], 1, 10));
    let back = t.open_db("target-db").unwrap();
    pull(&back, &to);
    pull_files(&t, &blind, "target-db");
    assert_eq!(read(&back, &id, &file), bytes);
    assert!(entries(&back, &id).iter().all(|m| m.created_by_public_key == t.user().user_signing_public_key));
}

// ts: ShardDatabase › carries only the delta on a second pass and converges
// ts: ShardDatabase › resumes cleanly after a cancelled pass
// ts: ShardDatabase › converges after repeated passes over a live workload, and the shard reads back whole
// ts: ShardDatabase › picks up a document created between passes even though the first pass never saw it
// ts: ShardDatabase › replays a delete that happened after the document was already copied
#[test]
fn splitting_while_people_work() {
    let t = alpha();
    let (db, shard) = dbs(&t);
    let s = shards(&db);
    let stop = AtomicBool::new(true);
    let r = db.copy_docs(&OLD, &shard, &CopyOptions { cancel: Some(&stop), ..GRAFT }).unwrap();
    assert!(r.cancelled && r.documents.is_empty() && r.moved().is_err());
    let pass = || db.copy_docs(&OLD, &shard, &GRAFT).unwrap();
    assert_eq!(sources(&pass()), s.old);

    db.change(&mut db.get(&s.old[0]).unwrap(), &[("note", json!("later"))]).unwrap();
    let r = pass();
    assert_eq!((r.entries(), pass().entries(), field(&shard, &s.old[0], "note")), (1, 0, json!("later")));

    db.change(&mut db.get(&s.old[0]).unwrap(), &[("note", json!("again"))]).unwrap();
    let late = invoice(&db, "inv2025", json!({ "year": 2025, "late": true }), 1);
    let mut doc = db.create_doc(NewDoc { id_prefix: Some("inv2025"), ..Default::default() }).unwrap();
    db.edit(&mut doc, |d| d.add_attachment("mid.bin", "x", &[9, 8, 7][..]).map(|_| ())).unwrap();
    let doomed = invoice(&db, "inv2025", json!({ "n": 4 }), 0);
    db.delete(&doomed).unwrap();
    db.delete(&s.old[1]).unwrap();
    invoice(&db, "inv2026", json!({ "n": 2 }), 0);
    let r = pass();
    let written: BTreeMap<String, usize> = r.documents.iter().map(|d| (d.source_id.clone(), d.entries)).collect();
    let expected = [(&s.old[0], 1), (&s.old[1], 1), (&late, 3), (&doc.id, 3), (&doomed, 3)];
    assert_eq!(written, expected.into_iter().map(|(id, n)| (id.clone(), n)).collect());
    let r = pass();
    assert_eq!((r.entries(), r.attachments(), r.documents.len()), (0, 0, 5));

    for id in written.keys() {
        same_entries(&entries(&shard, id), &entries(&db, id));
        same_entries(&chunks(&shard, id), &chunks(&db, id));
        assert_eq!(db.find(id).unwrap().map(|d| d.to_json().unwrap()), shard.find(id).unwrap().map(|d| d.to_json().unwrap()));
    }
    let gone = |db: &Db| db.deleted_doc_ids(&["inv2025"]).unwrap().len();
    assert_eq!((gone(&db), gone(&shard)), (2, 2));
    let file = shard.get(&doc.id).unwrap().attachments().unwrap().remove(0).attachment_id;
    assert_eq!(read(&shard, &doc.id, &file), [9, 8, 7]);
    assert!(shard.list(&["inv2026"]).unwrap().is_empty());
}

// ts: ShardDatabase › builds a purge request the existing pipeline accepts
// ts: ShardDatabase › refuses to build a request when some document failed to copy
// ts: ShardDatabase › purging the source leaves the shard intact, because the denylist is per database
#[test]
fn erasing_the_source_afterwards() {
    let t = alpha();
    let (db, shard) = dbs(&t);
    let s = shards(&db);
    let r = db.copy_docs(&OLD, &shard, &GRAFT).unwrap();
    let ask = mindoodb_core::purge::PurgeRequest::new("shard-2025", db.id(), &r.moved().unwrap());
    t.request_purge(&people().admin_key, &ask).unwrap();
    let asked = t.purge_requests().unwrap().remove(0).request;
    assert_eq!((asked.db_id.as_str(), &asked.doc_ids), ("source-db", &s.old));
    for id in &asked.doc_ids {
        db.store().purge_doc(id).unwrap();
    }
    for id in &s.old {
        assert!(entries(&db, id).is_empty());
        assert_eq!(field(&shard, id, "year"), 2025);
    }
    assert!(!entries(&db, &s.new[0]).is_empty());
}

// ts: ShardAccessControl › admits a shard into a database with no rules of its own
// ts: ShardAccessControl › refuses the graft when the target denies the original authors
// ts: ShardAccessControl › admits the graft once the target grants the original authors
// ts: ShardAccessControl › writes anyway when the caller bypasses the precheck
// ts: ShardAccessControl › checks the copying user, not the original authors, on a replay
#[test]
fn rules_of_the_target() {
    let t = alpha();
    let admin = &people().admin_key;
    t.register_user(admin, &people().other.to_public(), None).unwrap();
    let operator = people().other.unlock(PW).unwrap();
    t.set_policy(admin, None, &[]).unwrap();
    let (db, open) = dbs(&t);
    let id = invoice(&db, "inv2025", json!({ "year": 2025 }), 0);
    let r = db.copy_docs(&OLD, &open, &GRAFT).unwrap();
    assert_eq!((r.failed.len(), r.entries()), (0, 2));

    let closed = |name: &'static str| {
        t.set_policy(admin, Some(name), &[("denyDocCreate", json!(true)), ("denyDocChange", json!(true))]).unwrap();
        t.open_db(name).unwrap()
    };
    let allow = |db: &str, users: &[&str], pseudo: &[&str]| {
        for op in ["doc_create", "doc_change"] {
            t.set_rule(admin, &Rule { id: &format!("{db}_{op}"), op, db, users, pseudo, ..Default::default() }).unwrap();
        }
    };
    let locked = closed("locked");
    for o in [GRAFT, REPLAY, NONE] {
        let r = db.copy_docs(&OLD, &locked, &o).unwrap();
        assert_eq!((r.documents.len(), r.failed.len()), (0, 1));
        assert!(r.failed[0].1.contains("does not admit") && r.failed[0].1.contains("in your own name"), "{}", r.failed[0].1);
        assert!(locked.store().all_ids().unwrap().is_empty());
    }
    assert_eq!(db.copy_docs(&OLD, &locked, &CopyOptions { skip_rules: true, ..GRAFT }).unwrap().entries(), 2);

    let granted = closed("granted");
    allow("granted", &[], &["$everyone"]);
    assert_eq!(sources(&db.copy_docs(&OLD, &granted, &GRAFT).unwrap()), [id]);

    let only = closed("only-operator");
    allow("only-operator", &["CN=otheruser/O=testtenant"], &[]);
    let o = CopyOptions { signer: Some(&operator), ..GRAFT };
    assert_eq!(db.copy_docs(&OLD, &only, &o).unwrap().failed.len(), 1);
    assert_eq!(db.copy_docs(&OLD, &only, &CopyOptions { keep_authors: false, ..o }).unwrap().failed, []);
}
