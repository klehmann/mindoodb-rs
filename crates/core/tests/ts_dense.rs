//! Only the present state: what is needed for it, how it travels, and that it can be
//! gone on with. Counterpart of the TypeScript suites Materialization and
//! LargeScaleQuickFixes.
mod common;
use anyhow::Result;
use common::*;
use mindoodb_core::bloom::{Bloom, BloomSummary};
use mindoodb_core::db::Db;
use mindoodb_core::doc::Snapshots;
use mindoodb_core::lock::Mutex;
use mindoodb_core::plan::plan;
use mindoodb_core::store::{Cursor, ScanFilter};
use mindoodb_core::tenant::Kind;
use mindoodb_core::transfer::*;
use mindoodb_core::{Entry, EntryMeta, Store, Tenant};
use serde_json::json;
use std::collections::{BTreeSet, HashSet};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;

fn entry(doc: &str, id: &str, deps: &[&str], kind: &str) -> Entry {
    let data = vec![10, 20, 30, id.len() as u8];
    let meta = json!({
        "entryType": kind, "id": id, "contentHash": format!("h-{id}"), "docId": doc, "dependencyIds": deps, "createdAt": 1,
        "createdByPublicKey": "k", "decryptionKeyId": "default", "signature": "AQID", "originalSize": 4, "encryptedSize": 4,
    });
    Entry { meta: serde_json::from_value(meta).unwrap(), data }
}
fn change(doc: &str, id: &str, deps: &[&str]) -> Entry {
    entry(doc, id, deps, if deps.is_empty() { "doc_create" } else { "doc_change" })
}
fn snapshot(doc: &str, id: &str, heads: &[&str]) -> Entry {
    let mut e = entry(doc, id, heads, "doc_snapshot");
    e.meta.extra.insert("snapshotHeadEntryIds".into(), json!(heads));
    e
}
fn store(entries: &[Entry]) -> Store {
    let mut s = Store::in_memory().unwrap();
    s.put(entries).unwrap();
    s
}
/// The snapshot and the entries on top of it.
fn planned(s: &Store, doc: &str) -> (Option<String>, Vec<String>) {
    let p = s.plan(doc).unwrap();
    (p.snapshot, p.apply)
}
fn expect(snapshot: Option<&str>, apply: &[&str]) -> (Option<String>, Vec<String>) {
    (snapshot.map(String::from), apply.iter().map(|a| a.to_string()).collect())
}

// ts: Materialization › concurrent offline branches with independent snapshots should replay correctly
#[test]
fn a_snapshot_of_each_branch() {
    let doc = "doc1";
    let all = [change(doc, "a", &[]), change(doc, "b", &["a"]), change(doc, "c", &["a"]), change(doc, "d", &["b", "c"])];
    let mut s = store(&all);
    s.put(&[snapshot(doc, "s1", &["b"]), snapshot(doc, "s2", &["c"])]).unwrap();
    let found = planned(&s, doc);
    assert!([expect(Some("s1"), &["c", "d"]), expect(Some("s2"), &["b", "d"])].contains(&found), "{found:?}");
}

// ts: Materialization › multiple competing snapshots — planner picks the one with more coverage
// ts: Materialization › snapshot that is a strict superset of another is preferred
// ts: Materialization › no snapshot available — pure replay from scratch
#[test]
fn the_snapshot_that_saves_most() {
    let doc = "doc1";
    let all = [change(doc, "a", &[]), change(doc, "b", &["a"]), change(doc, "c", &["b"]), change(doc, "d", &["c"])];
    let mut s = store(&all);
    assert_eq!(planned(&s, doc), expect(None, &["a", "b", "c", "d"]));
    s.put(&[snapshot(doc, "small", &["b"])]).unwrap();
    assert_eq!(planned(&s, doc), expect(Some("small"), &["c", "d"]));
    s.put(&[snapshot(doc, "large", &["c"])]).unwrap();
    assert_eq!(planned(&s, doc), expect(Some("large"), &["d"]));
    s.put(&[snapshot(doc, "all", &["d"])]).unwrap();
    assert_eq!(planned(&s, doc), expect(Some("all"), &[]));
}

// ts: Materialization › batch planning returns correct plans per document
// ts: Materialization › attachment entries are excluded from materialization planning
// ts: Materialization › planner handles snapshot-only case (no replay entries) after dense sync
#[test]
fn each_document_for_itself() {
    let s = store(&[
        change("doc1", "d1a", &[]),
        change("doc1", "d1b", &["d1a"]),
        snapshot("doc1", "snap1", &["d1b"]),
        change("doc2", "d2a", &[]),
        entry("doc2", "file1", &[], "attachment_chunk"),
        snapshot("doc3", "snap3", &["gone"]),
    ]);
    assert_eq!(planned(&s, "doc1"), expect(Some("snap1"), &[]));
    assert_eq!(planned(&s, "doc2"), expect(None, &["d2a"]));
    assert_eq!(planned(&s, "doc3"), expect(Some("snap3"), &[]));
    assert_eq!(planned(&s, "nothing"), expect(None, &[]));
}

// ---- without reading everything

fn corpus() -> Vec<Entry> {
    let mut out = vec![];
    for d in 0..300 {
        let doc = format!("doc-{d:06}");
        let mut before = format!("{doc}_d_0_create");
        out.push(change(&doc, &before, &[]));
        for c in 0..3 {
            let id = format!("{doc}_d_{c}_change");
            out.push(change(&doc, &id, &[&before]));
            before = id;
        }
    }
    out.iter_mut().zip(1_700_000_000_000..).for_each(|(e, at)| e.meta.created_at = at);
    out
}
fn stores() -> [(Store, Option<Dir>); 2] {
    let dir = Dir::new("corpus");
    std::fs::create_dir_all(&dir.0).unwrap();
    let mut all = [(Store::in_memory().unwrap(), None), (Store::open_dir(&dir.0).unwrap(), Some(dir))];
    all.iter_mut().for_each(|(s, _)| _ = s.put(&corpus()).unwrap());
    all
}

// ts: LargeScaleQuickFixes › paged bloom summary equals the one built from all ids
#[test]
fn a_bloom_filter_without_a_list_of_ids() {
    for (s, _dir) in &stores() {
        let ids = s.all_ids().unwrap();
        let mut all = Bloom::new(ids.len() as u64);
        ids.iter().for_each(|id| all.insert(id));
        let summary = s.bloom().unwrap();
        assert_eq!(summary, all.into_summary());
        let filter = Bloom::from_summary(summary).unwrap();
        assert!(ids.iter().all(|id| filter.might_contain(id)));
    }
}

// ts: LargeScaleQuickFixes › batch plan reads only the requested documents and matches the full-scan plan
#[test]
fn a_plan_from_one_document() {
    for (s, _dir) in &stores() {
        let all = s.scan(None, usize::MAX >> 1).unwrap().0;
        for doc in ["doc-000003", "doc-000150", "doc-000299", "missing-doc"] {
            let of_doc: Vec<EntryMeta> = all.iter().filter(|m| m.doc_id == doc).cloned().collect();
            assert_eq!(s.plan(doc).unwrap(), plan(doc, &of_doc));
        }
        assert_eq!(s.payloads_read(), 0);
    }
}

// ts: LargeScaleQuickFixes › findEntries by type and creation window matches a filtered full scan
#[test]
fn entries_of_a_kind_and_time() {
    let all = corpus();
    let (from, until) = (Some(all[100].meta.created_at), Some(all[900].meta.created_at));
    for (s, _dir) in &stores() {
        for (kind, created_from, created_until) in [("doc_create", None, None), ("doc_change", from, until), ("doc_delete", None, None)] {
            let is_in = |m: &EntryMeta| {
                m.entry_type == kind && created_from.is_none_or(|t| m.created_at >= t) && created_until.is_none_or(|t| m.created_at < t)
            };
            let expected: BTreeSet<&str> = all.iter().map(|e| &e.meta).filter(|m| is_in(m)).map(|m| m.id.as_str()).collect();
            let f = ScanFilter { entry_types: vec![kind.into()], created_from, created_until, ..Default::default() };
            let found = s.scan_filtered(None, usize::MAX >> 1, &f).unwrap().entries;
            assert_eq!(found.iter().map(|m| m.id.as_str()).collect::<BTreeSet<_>>(), expected);
        }
    }
}

// ---- from one device to another

/// A database of the same name on two devices.
fn two() -> (Tenant, Tenant) {
    let a = tenant();
    let b = second_device(&a);
    (a, b)
}
fn dense<'a>() -> Options<'a> {
    Options { latest_only: true, ..Default::default() }
}
fn often() -> Snapshots {
    Snapshots { min_changes: 5, cooldown_ms: 0 }
}
/// One document with so many fields, each a change of its own.
fn written(db: &Db, n: usize) -> String {
    let mut d = db.create(None, &[]).unwrap();
    (0..n).for_each(|i| db.change(&mut d, &[(&format!("field{i}"), json!(format!("value{i}")))]).unwrap());
    d.id
}
fn field(db: &Db, id: &str, name: &str) -> serde_json::Value {
    db.get(id).unwrap().get(name).unwrap().unwrap_or_default()
}

// ts: Materialization › dense pull transfers only entries required for latest state
// ts: Materialization › dense-synced snapshot heads remain writable without losing the next change
// ts: Materialization › dense-synced documents appear in getAllDocumentIds
#[test]
fn only_what_is_needed_now() {
    let (a, b) = two();
    let (db, other) = (a.open_db("dense").unwrap().with_snapshots(often()), b.open_db("dense").unwrap());
    let (id, second) = (written(&db, 22), written(&db, 1));
    let source = db.peer(Kind::Docs).unwrap();
    let out = other.pull_from(&*source, &dense()).unwrap();
    assert!(out.transferred > 3 && out.transferred < 12, "{out:?}");
    assert_eq!(field(&other, &id, "field21"), json!("value21"));
    assert_eq!(field(&other, &id, "field0"), json!("value0"));
    assert_eq!(other.doc_ids(&[]).unwrap().into_iter().collect::<HashSet<_>>(), HashSet::from([id.clone(), second]));
    // Nothing twice.
    assert_eq!(other.pull_from(&*source, &dense()).unwrap().transferred, 0);
    // It can be changed, and the change goes back.
    other.change(&mut other.get(&id).unwrap(), &[("theirs", json!("survives"))]).unwrap();
    assert_eq!((field(&other, &id, "theirs"), field(&other, &id, "field7")), (json!("survives"), json!("value7")));
    other.push_to(&*source, &Options::default()).unwrap();
    assert_eq!((field(&db, &id, "theirs"), field(&db, &id, "field7")), (json!("survives"), json!("value7")));
    // A sync without this brings the rest.
    let all = db.store().count().unwrap();
    assert!(other.store().count().unwrap() < all);
    other.pull_from(&*source, &Options::default()).unwrap();
    assert_eq!(other.store().count().unwrap(), all);
    assert_eq!(other.history(&id).unwrap().count(), db.history(&id).unwrap().count());
}

// ts: Materialization › dense sync skips attachment_chunk entries
// ts: Materialization › dense sync handles deleted documents correctly
#[test]
fn deleted_ones_and_files() {
    let (a, b) = two();
    let (db, other) = (a.open_db("dense").unwrap().with_snapshots(often()), b.open_db("dense").unwrap());
    let (kept, gone, back) = (written(&db, 1), written(&db, 6), written(&db, 6));
    db.delete(&gone).unwrap();
    db.delete(&back).unwrap();
    db.undelete(&back).unwrap();
    // As older versions stored them, among the documents.
    let mut chunk = entry(&kept, &format!("{kept}_a_file1_chunk1"), &[], "attachment_chunk");
    chunk.meta.content_hash = "attach".into();
    db.store().put(&[chunk]).unwrap();
    other.pull_from(&*db.peer(Kind::Docs).unwrap(), &dense()).unwrap();
    assert_eq!(other.doc_ids(&[]).unwrap().into_iter().collect::<HashSet<_>>(), HashSet::from([kept.clone(), back]));
    assert_eq!(other.deleted_doc_ids(&[]).unwrap(), [gone]);
    assert!(other.store().doc_metas(&kept).unwrap().iter().all(|m| m.entry_type != "attachment_chunk"));
    assert_eq!(field(&other, &kept, "field0"), json!("value0"));
}

// ts: Materialization › dense sync progress reports planning phase
#[test]
fn how_far_it_is() {
    let (a, b) = two();
    let (db, other) = (a.open_db("dense").unwrap(), b.open_db("dense").unwrap());
    (0..5).for_each(|_| _ = written(&db, 1));
    let (seen, cancel) = (Mutex::new(vec![]), AtomicBool::new(false));
    let progress = |p: &Progress| {
        seen.lock().unwrap().push((p.phase, p.transferred));
        cancel.store(p.transferred >= 4, SeqCst);
    };
    let o = Options { batch: 4, progress: Some(&progress), cancel: Some(&cancel), ..dense() };
    let source = db.peer(Kind::Docs).unwrap();
    let out = other.pull_from(&*source, &o).unwrap();
    assert!(out.cancelled);
    assert_eq!(*seen.lock().unwrap(), [(Phase::Planning, 0), (Phase::Transferring, 4)]);
    seen.lock().unwrap().clear();
    let out = other.pull_from(&*source, &Options { cancel: None, ..o }).unwrap();
    assert_eq!((out.transferred, out.cancelled), (6, false));
    assert_eq!(seen.lock().unwrap().last().unwrap().0, Phase::Complete);
    assert_eq!(other.doc_ids(&[]).unwrap().len(), 5);
}

/// Hands over everything it is asked for, with one entry changed.
struct Forger(Arc<Mutex<Store>>, String);
impl Peer for Forger {
    fn identity(&self) -> Result<String> {
        self.0.identity()
    }
    fn head(&self) -> Result<Head> {
        self.0.head()
    }
    fn scan(&self, c: Option<&Cursor>, limit: usize) -> Result<Scan> {
        self.0.scan(c, limit)
    }
    fn bloom(&self) -> Result<BloomSummary> {
        self.0.bloom()
    }
    fn has(&self, ids: &[String]) -> Result<HashSet<String>> {
        self.0.has(ids)
    }
    fn get(&self, metas: &[EntryMeta]) -> Result<Vec<Entry>> {
        self.0.get(metas)
    }
    fn put(&self, entries: Vec<Entry>) -> Result<Ack> {
        self.0.put(entries)
    }
    fn needed(&self) -> Result<Vec<String>> {
        self.0.needed()
    }
    fn by_id(&self, ids: &[String]) -> Result<Vec<Entry>> {
        let mut all = self.0.by_id(ids)?;
        all.iter_mut().filter(|e| e.meta.id == self.1).for_each(|e| e.data[20] ^= 1);
        Ok(all)
    }
}

#[test]
fn what_is_not_genuine_stays_out() {
    let (a, b) = two();
    let (db, other) = (a.open_db("dense").unwrap(), b.open_db("dense").unwrap());
    let id = written(&db, 2);
    let last = db.store().doc_metas(&id).unwrap().pop().unwrap().id;
    let out = other.pull_from(&Forger(db.peer(Kind::Docs).unwrap(), last.clone()), &dense()).unwrap();
    assert_eq!((out.rejected.len(), &out.rejected[0].id, out.transferred), (1, &last, 2));
    assert_eq!((field(&other, &id, "field0"), field(&other, &id, "field1")), (json!("value0"), json!(null)));
    // Erased documents do not come back this way either.
    let source = db.peer(Kind::Docs).unwrap();
    other.pull_from(&*source, &dense()).unwrap();
    assert_eq!(field(&other, &id, "field1"), json!("value1"));
}

// ---- the present state of a store that others write to

// ts: Materialization › document created and synced through two users with competing changes merges correctly
// ts: Materialization › a document changed after the sync walk is re-scanned, not reused
// ts: Materialization › overlapping calls after new entries scan once and still see them
#[test]
fn two_on_one_store() {
    let dir = Dir::new("shared");
    let open = || open_in(Some(dir.0.clone()));
    let a = open();
    a.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
    let b = open();
    let (one, two) = (a.open_db("shared").unwrap(), b.open_db("shared").unwrap());
    let id = one.create(None, &[("title", json!("original"))]).unwrap().id;
    assert_eq!(field(&two, &id, "title"), json!("original"));
    two.change(&mut two.get(&id).unwrap(), &[("subtitle", json!("theirs"))]).unwrap();
    assert_eq!((field(&one, &id, "title"), field(&one, &id, "subtitle")), (json!("original"), json!("theirs")));
    let more: Vec<String> = (0..5).map(|_| written(&one, 1)).collect();
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| {
                let all = two.doc_ids(&[]).unwrap();
                assert!(more.iter().all(|id| all.contains(id)));
            });
        }
    });
}
