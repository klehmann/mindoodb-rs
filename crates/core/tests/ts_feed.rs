//! Following the changes of a database. Counterparts of the TypeScript suites
//! IterateChangesSince and CreateArrivesLate.
mod common;
use common::*;
use mindoodb_core::clock;
use mindoodb_core::crypto::{b64, unb64};
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::{Document, Snapshots};
use mindoodb_core::feed::Change;
use mindoodb_core::history::Revision;
use mindoodb_core::tenant::Kind;
use mindoodb_core::Tenant;
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn changes(db: &Db, after: i64) -> Vec<Change> {
    db.changes_since(after).unwrap().map(Result::unwrap).collect()
}
fn ids(changes: &[Change]) -> Vec<String> {
    changes.iter().map(|c| c.doc_id.clone()).collect()
}
/// `n` documents, each created and changed once.
fn fill(db: &Db, n: usize) -> Vec<String> {
    (0..n)
        .map(|i| {
            let mut doc = db.create(None, &[]).unwrap();
            db.change(&mut doc, &[("index", json!(i))]).unwrap();
            doc.id
        })
        .collect()
}
fn field(doc: &Document, key: &str) -> Value {
    doc.get(key).unwrap().unwrap_or(Value::Null)
}
fn revisions(r: mindoodb_core::feed::Revisions) -> Vec<Revision> {
    r.map(Result::unwrap).collect()
}
/// The content of an entry gets lost.
fn spoil(t: &Tenant, db: &str, entry_id: &str) {
    let store = t.store(db, Kind::Docs).unwrap();
    let mut store = store.lock().unwrap();
    let mut e = store.get(&[entry_id.to_string()]).unwrap().pop().unwrap();
    e.data = vec![7; 64];
    e.meta.content_hash = mindoodb_core::crypto::sha256_hex(&e.data);
    e.sign(&people().me.unlock(PW).unwrap()).unwrap();
    store.delete(&[e.meta.id.clone()]).unwrap();
    store.put(&[e]).unwrap();
}

// ts: IterateChangesSince › should process 1000+ documents in correct order
// ts: IterateChangesSince › should support breaking early after processing some documents
// ts: IterateChangesSince › should correctly resume from a cursor position
// ts: IterateChangesSince › resumes metadata iteration from the last yielded cursor
#[test]
fn many_documents_in_order() {
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    let expected = fill(&db, 1100);
    let all = changes(&db, 0);
    assert_eq!(ids(&all), expected);
    assert!(all.windows(2).all(|w| w[0].cursor < w[1].cursor));
    assert!(all.iter().take(20).all(|c| db.get(&c.doc_id).unwrap().last_modified == c.last_modified));
    let first: Vec<Change> = db.changes_since(0).unwrap().take(100).map(Result::unwrap).collect();
    let rest = changes(&db, first.last().unwrap().cursor);
    assert_eq!([ids(&first), ids(&rest)].concat(), expected);
}

// ts: IterateChangesSince › does not materialize the entire tail when iteration stops early
// ts: IterateChangesSince › yields latest-state metadata without materializing documents
// ts: IterateChangesSince › should yield documents immediately, not in batches
#[test]
fn reading_is_up_to_the_caller() {
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    let docs = fill(&db, 6);
    db.delete(&docs[2]).unwrap();
    // The last document cannot be read.
    let entry = db.store().doc_metas(&docs[5]).unwrap()[1].id.clone();
    spoil(&t, "test-db", &entry);
    let mut seen = vec![];
    for c in db.changes_since(0).unwrap().take(4) {
        seen.push(field(&db.get(&c.unwrap().doc_id).unwrap(), "index"));
    }
    assert_eq!(seen, [json!(0), json!(1), json!(3), json!(4)]);
    let all = changes(&db, 0);
    assert_eq!((all.len(), all.iter().filter(|c| c.deleted).count()), (6, 1));
    assert!(all.iter().find(|c| c.doc_id == docs[2]).unwrap().deleted);
    assert!(db.get(&docs[5]).is_err());
}

// ts: IterateChangesSince › reports undeletes as live metadata and materialized changes
// ts: IterateChangesSince › should include deleted documents during iteration for external index updates
// ts: IterateChangesSince › yields deleted documents as lightweight tombstones without materialized data
// ts: IterateChangesSince › should allow external indexes to handle deletions incrementally
// ts: IterateChangesSince › should handle all documents deleted
#[test]
fn deleted_documents() {
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    let docs = fill(&db, 3);
    let mut index: BTreeMap<String, Value> = BTreeMap::new();
    let mut place = 0;
    let mut update = || {
        let mut n = 0;
        for c in db.changes_since(place).unwrap().map(Result::unwrap) {
            match c.deleted {
                true => index.remove(&c.doc_id),
                false => index.insert(c.doc_id.clone(), field(&db.get(&c.doc_id).unwrap(), "index")),
            };
            place = c.cursor;
            n += 1;
        }
        (n, index.keys().cloned().collect::<Vec<_>>())
    };
    assert_eq!(update(), (3, docs.clone()));
    db.delete(&docs[0]).unwrap();
    assert_eq!(update(), (1, docs[1..].to_vec()));
    assert!(why(db.get(&docs[0])).contains("deleted"));
    db.undelete(&docs[0]).unwrap();
    assert_eq!(update(), (1, docs.clone()));
    docs.iter().for_each(|d| db.delete(d).unwrap());
    assert_eq!(update(), (3, vec![]));
    assert_eq!(update().0, 0);
}

// ts: IterateChangesSince › returns the latest change cursor without iterating metadata
// ts: IterateChangesSince › should handle empty database
// ts: IterateChangesSince › should handle single document
#[test]
fn the_latest_change() {
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    assert!(changes(&db, 0).is_empty() && changes(&db, db.latest_change()).is_empty());
    let docs = fill(&db, 1);
    let all = changes(&db, 0);
    assert_eq!((ids(&all), all[0].cursor), (docs, db.latest_change()));
    assert!(all[0].last_modified > 0 && all[0].readable);
    assert!(changes(&db, db.latest_change()).is_empty());
}

// ts: IterateChangesSince › re-emits a document changed twice within the same millisecond
// ts: IterateChangesSince › should handle documents with same lastModified timestamp (verify docId ordering)
#[test]
fn a_clock_that_stands_still() {
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    clock::fix(Some(1_800_000_000_000));
    let docs = fill(&db, 20);
    assert_eq!(ids(&changes(&db, 0)), docs);
    db.change(&mut db.get(&docs[3]).unwrap(), &[("v", json!(2))]).unwrap();
    let place = changes(&db, 0).last().unwrap().cursor;
    db.change(&mut db.get(&docs[3]).unwrap(), &[("v", json!(3))]).unwrap();
    clock::fix(None);
    assert_eq!(ids(&changes(&db, place)), [docs[3].clone()]);
    assert_eq!(field(&db.get(&docs[3]).unwrap(), "v"), 3);
}

#[test]
fn what_counts_as_a_change() {
    let t = tenant();
    let db = t.open_db("test-db").unwrap().with_snapshots(Snapshots { min_changes: 1, cooldown_ms: 0 });
    let id = fill(&db, 1).remove(0);
    let place = changes(&db, 0)[0].cursor;
    // The snapshot came after it and says nothing new.
    assert!(place < db.latest_change() && changes(&db, place).is_empty());
    // It does where it is the only entry.
    let copy = t.open_db("copy").unwrap();
    let snapshot = db.store().doc_metas(&id).unwrap().pop().unwrap();
    assert_eq!(snapshot.entry_type, "doc_snapshot");
    let entry = db.store().get(&[snapshot.id]).unwrap();
    copy.store().put(&entry).unwrap();
    assert_eq!(ids(&changes(&copy, 0)), [id]);
    // A document with a key that is not here is named, not hidden.
    t.keys().set(T, "secret", vec![3; 32], None).unwrap();
    db.create_doc(NewDoc { key_id: Some("secret"), ..Default::default() }).unwrap();
    let blind = second_device(&t);
    let theirs = blind.open_db("test-db").unwrap();
    pull(&theirs, &db);
    assert_eq!(changes(&theirs, 0).iter().map(|c| c.readable).collect::<Vec<_>>(), [true, false]);
    assert_eq!(revisions(theirs.revisions_since(0).unwrap()).len(), 2);
}

// ts: IterateChangesSince › yields one result per change for an in-place-edited document
#[test]
fn every_change_of_a_document() {
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    for v in 1..=3 {
        db.change(&mut doc, &[("v", json!(v))]).unwrap();
    }
    fill(&db, 1);
    let r = revisions(db.doc_revisions_since(&doc.id, 0).unwrap());
    assert_eq!(r.iter().map(|r| field(&r.doc, "v")).collect::<Vec<_>>(), [json!(null), json!(1), json!(2), json!(3)]);
    assert!(r.iter().all(|r| r.entry.doc_id == doc.id));
    assert_eq!(changes(&db, 0).iter().filter(|c| c.doc_id == doc.id).count(), 1);
    assert_eq!(revisions(db.revisions_since(0).unwrap()).len(), 6);
}

// ts: IterateChangesSince › folds witnessed revisions per doc in trusted-time order and resumes from a cursor
#[test]
fn changes_in_the_order_of_trusted_time() {
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    stamp(&t, "test-db", 1000);
    db.change(&mut doc, &[("k", json!("a"))]).unwrap();
    stamp(&t, "test-db", 2000);
    let mut feed = db.revisions_since(0).unwrap();
    let cursor = feed.cursor;
    let all: Vec<Revision> = feed.by_ref().map(Result::unwrap).collect();
    assert_eq!(all.iter().map(|r| r.trusted_time).collect::<Vec<_>>(), [1000, 2000]);
    assert!(all.iter().all(|r| r.entry.received_at.is_some()));
    assert!(revisions(db.revisions_since(cursor).unwrap()).is_empty());

    // Not confirmed yet: it comes again until it is.
    db.change(&mut doc, &[("k", json!("b"))]).unwrap();
    let look = |after| {
        let feed = db.revisions_since(after).unwrap();
        (feed.cursor, revisions(feed).iter().map(|r| field(&r.doc, "k")).collect::<Vec<_>>())
    };
    assert_eq!(look(cursor), (cursor, vec![json!("b")]));
    assert_eq!(look(cursor), (cursor, vec![json!("b")]));
    stamp(&t, "test-db", 3000);
    let (next, seen) = look(cursor);
    assert_eq!(seen, [json!("b")]);
    assert!(next > cursor && look(next).1.is_empty());
}

// ts: RegisterUserScaling › re-emits, re-folds on a new change and on a witness receipt
// Nothing depends on this feed being cheap here: the directory is not read through it.
#[test]
fn changes_without_a_receipt_come_again() {
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    db.create(None, &[("v", json!("witnessed"))]).unwrap();
    stamp(&t, "test-db", 1000);
    let mut doc = db.create(None, &[]).unwrap();
    (0..3).for_each(|i| db.change(&mut doc, &[("counter", json!(i))]).unwrap());
    let content = |r: &[Revision]| r.iter().map(|r| (r.entry.id.clone(), r.doc.to_json().unwrap().to_string())).collect::<Vec<_>>();
    let look = |after| {
        let feed = db.revisions_since(after).unwrap();
        (feed.cursor, revisions(feed))
    };
    let (cursor, first) = look(0);
    let mine: Vec<Revision> = first.into_iter().filter(|r| r.doc.id == doc.id).collect();
    assert!(mine.len() == 4 && mine.iter().all(|r| r.entry.received_at.is_none()));
    std::thread::sleep(std::time::Duration::from_millis(2));
    let second = look(cursor).1;
    assert_eq!(content(&second), content(&mine));
    assert!(second.iter().zip(&mine).all(|(b, a)| b.trusted_time > a.trusted_time));

    db.change(&mut doc, &[("counter", json!(99))]).unwrap();
    let more = look(cursor).1;
    assert_eq!((more.len(), field(&more[4].doc, "counter")), (5, json!(99)));
    // One of them gets its receipt. TypeScript reports its time as it is; here nothing counts
    // from before the change it builds on, which still waits for a receipt.
    let ids: Vec<String> = more.iter().map(|r| r.entry.id.clone()).collect();
    let confirmed = || -> Vec<(String, i64)> {
        let all = look(cursor).1.into_iter().filter(|r| r.entry.received_at.is_some());
        all.map(|r| (r.entry.id, r.trusted_time)).collect()
    };
    stamp_some(&t, "test-db", |m| (m.id == ids[1]).then_some(2000));
    let seen = confirmed();
    assert!(seen.len() == 1 && seen[0].0 == ids[1] && seen[0].1 > 2000);
    // With the receipt of that one it has its own time.
    stamp_some(&t, "test-db", |m| (m.id == ids[0]).then_some(1500));
    assert_eq!(confirmed(), [(ids[0].clone(), 1500), (ids[1].clone(), 2000)]);
    assert_eq!(field(&look(cursor).1.pop().unwrap().doc, "counter"), json!(99));
}

// Somebody else's change that a server confirmed earlier belongs before one of ours.
#[test]
fn a_change_from_the_past_repeats_what_follows() {
    let t = tenant();
    let (db, theirs) = (t.open_db("test-db").unwrap(), t.open_db("theirs").unwrap());
    let doc = db.create(None, &[]).unwrap();
    stamp(&t, "test-db", 1000);
    pull(&theirs, &db);
    theirs.change(&mut theirs.get(&doc.id).unwrap(), &[("theirs", json!(1))]).unwrap();
    // A receipt names its database.
    let last = theirs.store().doc_metas(&doc.id).unwrap().pop().unwrap().id;
    let mut entry = theirs.store().get(&[last]).unwrap().pop().unwrap();
    let witness = mindoodb_core::crypto::Witness::from_seed(&[7; 32]).unwrap();
    witness.stamp(&mut entry.meta, "test-db", 2000);
    db.change(&mut db.get(&doc.id).unwrap(), &[("mine", json!(1))]).unwrap();
    stamp(&t, "test-db", 3000);
    let place = db.latest_change();
    db.store().put(&[entry]).unwrap();
    let r = revisions(db.revisions_since(place).unwrap());
    let states: Vec<_> = r.iter().map(|r| (r.trusted_time, field(&r.doc, "theirs"), field(&r.doc, "mine"))).collect();
    assert_eq!(states, [(2000, json!(1), json!(null)), (3000, json!(1), json!(1))]);
}

// ts: CreateArrivesLate › stays invisible without its create, then appears in the document list and both feeds
#[test]
fn a_change_before_its_document() {
    let t = tenant();
    let (from, to) = (t.open_db("main").unwrap(), t.open_db("copy").unwrap());
    let id = fill(&from, 1).remove(0);
    let entries = from.store().doc_entries(&id).unwrap();
    to.store().put(&entries[1..]).unwrap();
    assert!(to.doc_ids(&[]).unwrap().is_empty() && to.find(&id).unwrap().is_none());
    assert!(changes(&to, 0).is_empty() && revisions(to.revisions_since(0).unwrap()).is_empty());
    let place = to.latest_change();
    to.store().put(&entries[..1]).unwrap();
    let only = vec![id.clone()];
    assert_eq!(to.doc_ids(&[]).unwrap(), only);
    assert_eq!(ids(&changes(&to, place)), only);
    assert_eq!(field(&to.get(&id).unwrap(), "index"), 0);
    assert_eq!(revisions(to.revisions_since(place).unwrap()).len(), 2);
}

// ---- VersionAwareTrustedTime, AwaitingWitnessFlag and DirectoryTimeTravelScenarios

const DB: &str = "main";
/// Entries of the document as they were written before servers gave receipts.
fn make_legacy(t: &Tenant, id: &str, which: &str) {
    let store = t.store(DB, Kind::Docs).unwrap();
    let mut store = store.lock().unwrap();
    let mut old = store.doc_entries(id).unwrap();
    old.retain(|e| e.meta.entry_type == which);
    store.delete(&old.iter().map(|e| e.meta.id.clone()).collect::<Vec<_>>()).unwrap();
    for e in &mut old {
        e.meta.extra.remove("entryVersion");
        e.meta.metadata_signature = None;
    }
    store.put(&old).unwrap();
}
fn all(db: &Db, after: i64) -> (i64, Vec<Revision>) {
    let feed = db.revisions_since(after).unwrap();
    (feed.cursor, revisions(feed))
}
fn is_witnessed(r: &Revision) -> bool {
    r.entry.received_at.is_some()
}

// ts: VersionAwareTrustedTime › a legacy (no entryVersion) un-witnessed entry takes its stable createdAt
// ts: VersionAwareTrustedTime › a versioned un-witnessed entry floats to the provisional head (now)
// ts: VersionAwareTrustedTime › lets the resume cursor advance past legacy un-witnessed entries but parks before versioned ones
#[test]
fn entries_without_a_receipt() {
    let t = tenant();
    let db = t.open_db(DB).unwrap();
    let old = db.create(None, &[]).unwrap();
    make_legacy(&t, &old.id, "doc_create");
    let (cursor, r) = all(&db, 0);
    assert_eq!((r.len(), is_witnessed(&r[0]), r[0].trusted_time), (1, false, r[0].entry.created_at));
    assert!(all(&db, cursor).1.is_empty(), "it will never get one");

    let new = db.create(None, &[]).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(3));
    for _ in 0..2 {
        let before = mindoodb_core::now_ms();
        let (next, r) = all(&db, cursor);
        assert_eq!((r.len(), &r[0].doc.id, is_witnessed(&r[0]), next), (1, &new.id, false, cursor));
        assert!(r[0].trusted_time >= before && r[0].trusted_time <= mindoodb_core::now_ms() && r[0].trusted_time > r[0].entry.created_at);
    }
}

// ts: VersionAwareTrustedTime › orders a legacy un-witnessed create before a later witnessed edit
#[test]
fn an_old_document_with_a_new_change() {
    let t = tenant();
    let db = t.open_db(DB).unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    db.change(&mut doc, &[("edited", json!(true))]).unwrap();
    make_legacy(&t, &doc.id, "doc_create");
    let later = doc.created_at + 60_000;
    let store = t.store(DB, Kind::Docs).unwrap();
    let mut change = store.lock().unwrap().doc_metas(&doc.id).unwrap();
    change.retain(|m| m.entry_type == "doc_change");
    mindoodb_core::crypto::Witness::from_seed(&[7; 32]).unwrap().stamp(&mut change[0], DB, later);
    store.lock().unwrap().apply_receipts(&change).unwrap();
    let r = all(&db, 0).1;
    let seen: Vec<_> = r.iter().map(|r| (r.entry.entry_type.as_str(), r.trusted_time)).collect();
    assert_eq!(seen, [("doc_create", doc.created_at), ("doc_change", later)]);
}

// ts: AwaitingWitnessFlag › is true for a versioned, un-witnessed local document
// ts: AwaitingWitnessFlag › is false for a legacy (no entryVersion) un-witnessed document
// ts: AwaitingWitnessFlag › is false for a witnessed document
// ts: AwaitingWitnessFlag › clears once a witness receipt arrives and re-delivers the doc on the metadata feed
#[test]
fn documents_that_wait_for_a_receipt() {
    let t = tenant();
    let db = t.open_db(DB).unwrap();
    let flags = |d: &Document| (d.is_awaiting_witness(), d.is_witnessed());
    let mut doc = db.create(None, &[]).unwrap();
    assert_eq!(flags(&doc), (true, false));
    assert_eq!(flags(&db.get(&doc.id).unwrap()), (true, false));
    let place = db.latest_change();
    stamp(&t, DB, 1000);
    assert_eq!(flags(&db.get(&doc.id).unwrap()), (false, true));
    assert_eq!(ids(&changes(&db, place)), [doc.id.clone()]);
    db.refresh(&mut doc).unwrap();
    assert_eq!(flags(&doc), (false, true));
    // One open change is enough.
    db.change(&mut doc, &[("a", json!(1))]).unwrap();
    assert_eq!([flags(&doc), flags(&db.get(&doc.id).unwrap())], [(true, false); 2]);

    let old = db.create(None, &[]).unwrap();
    make_legacy(&t, &old.id, "doc_create");
    assert_eq!(flags(&db.get(&old.id).unwrap()), (false, false));
}

fn print(r: &[Revision]) -> Vec<String> {
    r.iter().map(|r| format!("{} {} {} {}", r.entry.id, r.trusted_time, is_witnessed(r), r.doc.to_json().unwrap())).collect()
}

// ts: DirectoryTimeTravelScenarios › folds a document in trusted-time order even when receipts arrive out of order
#[test]
fn a_receipt_from_before_the_others() {
    let t = tenant();
    let db = t.open_db(DB).unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    db.change(&mut doc, &[("step", json!("first"))]).unwrap();
    db.change(&mut doc, &[("second", json!(true))]).unwrap();
    let mut n = 10;
    let order: BTreeMap<String, i64> = all(&db, 0).1.iter().map(|r| (n += 1, (r.entry.id.clone(), n)).1).collect();
    let last = order.iter().max_by_key(|(_, n)| **n).unwrap().0;
    stamp_by(&t, DB, |m| if m.id == *last { -1 } else { order[&m.id] });
    let r = all(&db, 0).1;
    assert!(r.windows(2).all(|w| w[0].trusted_time <= w[1].trusted_time));
    assert_eq!(r.last().unwrap().doc.to_json().unwrap(), db.get(&doc.id).unwrap().to_json().unwrap());
}

// ts: DirectoryTimeTravelScenarios › treats an un-witnessed change as a head overlay, then absorbs it on witness re-stamp
// ts: DirectoryTimeTravelScenarios › incremental advance from a cursor does only the new work (no re-emission of the witnessed prefix)
#[test]
fn only_what_is_new() {
    let t = tenant();
    let db = t.open_db(DB).unwrap();
    let first = fill(&db, 4);
    stamp(&t, DB, 1000);
    let (cursor, r) = all(&db, 0);
    assert!(r.len() == 8 && r.iter().all(is_witnessed));
    assert!(all(&db, cursor).1.is_empty());

    db.change(&mut db.get(&first[0]).unwrap(), &[("v", json!("local"))]).unwrap();
    let (stays, local) = all(&db, cursor);
    assert!(stays == cursor && local.len() == 1 && !is_witnessed(&local[0]) && local[0].trusted_time > 1000);
    stamp(&t, DB, 2000);
    let (cursor, r) = all(&db, cursor);
    assert_eq!(r.iter().map(|r| (&r.entry.id, r.trusted_time)).collect::<Vec<_>>(), [(&local[0].entry.id, 2000)]);

    let second = fill(&db, 3);
    stamp(&t, DB, 3000);
    let r = all(&db, cursor).1;
    assert!(r.len() == 6 && r.iter().all(|r| second.contains(&r.doc.id)));
    assert_eq!(all(&db, 0).1.len(), 15);
}

// ts: DirectoryTimeTravelScenarios › LRU eviction at every size bound yields the identical revision sequence
// ts: DirectoryTimeTravelScenarios › a cold reopen seeded from a snapshot reproduces the full revision sequence
#[test]
fn every_reader_sees_the_same_revisions() {
    let dir = Dir::new("feed");
    let read = |t: &Tenant| print(&all(&t.open_db(DB).unwrap(), 0).1);
    let warm = {
        let t = open_in(Some(dir.0.clone()));
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let db = t.open_db(DB).unwrap().with_snapshots(Snapshots { min_changes: 2, cooldown_ms: 0 });
        let docs = fill(&db, 4);
        for round in 0..3 {
            docs.iter().for_each(|id| db.change(&mut db.get(id).unwrap(), &[("round", json!(round))]).unwrap());
        }
        assert!(docs.iter().all(|id| db.store().doc_metas(id).unwrap().iter().any(|m| m.entry_type == "doc_snapshot")));
        let mut at = 0;
        let order: BTreeMap<String, i64> = all(&db, 0).1.iter().map(|r| (at += 1, (r.entry.id.clone(), at)).1).collect();
        stamp_by(&t, DB, |m| order.get(&m.id).copied().unwrap_or(1000));
        // Document by document, with others read in between.
        let mut one_by_one = vec![];
        for id in &{
            let mut d = docs.clone();
            d.sort();
            d
        } {
            for r in db.doc_revisions_since(id, 0).unwrap() {
                db.get(&docs[one_by_one.len() % 4]).unwrap();
                one_by_one.extend(print(&[r.unwrap()]));
            }
        }
        assert_eq!((one_by_one.len(), &one_by_one), (4 + 4 * 4, &read(&t)));
        one_by_one
    };
    assert_eq!(read(&open_in(Some(dir.0.clone()))), warm);
}

// ---- AuthorTrustReconcile.test.ts

/// A device of someone whom `t` does not know, with a document of theirs.
fn unknown_author(t: &Tenant) -> (Tenant, String) {
    let b = Tenant::open(T, admin_pem(), &people().other, PW, bag(), None).unwrap();
    copy_directory(t, &b);
    b.register_user(&people().admin_key, &people().other.to_public(), None).unwrap();
    let contacts = b.open_db("contacts").unwrap();
    let mut doc = contacts.create(None, &[]).unwrap();
    contacts.change(&mut doc, &[("name", json!("Bob"))]).unwrap();
    drop(contacts);
    (b, doc.id)
}
fn name_of(db: &Db, id: &str) -> Value {
    db.find(id).unwrap().map_or(Value::Null, |d| field(&d, "name"))
}

// ts: AuthorTrustReconcile › heals live: directory pull with the missing grantaccess re-materializes skipped entries and re-emits them on the changefeed
#[test]
fn authors_known_later() {
    let t = tenant();
    let (b, id) = unknown_author(&t);
    let db = t.open_db("contacts").unwrap();
    let mine = db.create(None, &[]).unwrap().id;
    pull(&db, &b.open_db("contacts").unwrap());
    assert_eq!(db.store().doc_metas(&id).unwrap().len(), 2);
    assert_eq!((name_of(&db, &id), ids(&changes(&db, 0))), (Value::Null, vec![mine.clone()]));
    let place = db.latest_change();
    assert!(changes(&db, place).is_empty());

    copy_directory(&b, &t);
    assert_eq!(name_of(&db, &id), "Bob");
    assert!(db.latest_change() > place);
    assert_eq!(ids(&changes(&db, place)), [id.as_str()]);
    let states = revisions(db.revisions_since(place).unwrap());
    assert!(states.len() == 2 && states.iter().all(|r| r.doc.id == id));
    // Only once, and nothing waits any more.
    let place = db.latest_change();
    assert!(changes(&db, place).is_empty());
    assert!(db.store().metas_starting("waiting:").unwrap().is_empty());
    assert_eq!(ids(&changes(&db, 0)), [mine, id]);
}

// ts: AuthorTrustReconcile › heals across a restart: directory sync while the content DB is closed, open-time reconcile re-materializes
// ts: AuthorTrustReconcile › heals legacy devices: checkpoint without pendingUntrustedAuthors triggers the one-time scan for unapplied entries
#[test]
fn authors_known_after_a_restart() {
    for forgets in [false, true] {
        let dir = Dir::new("late");
        let t = open_in(Some(dir.0.clone()));
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let (b, id) = unknown_author(&t);
        let place = {
            let db = t.open_db("contacts").unwrap();
            pull(&db, &b.open_db("contacts").unwrap());
            assert!(changes(&db, 0).is_empty());
            let mut store = db.store();
            let marks = store.metas_starting("waiting").unwrap();
            assert!(!marks.is_empty());
            if forgets {
                marks.iter().for_each(|(k, _)| store.delete_meta(k).unwrap());
            }
            drop(store);
            db.latest_change()
        };
        drop(t);
        let t = open_in(Some(dir.0.clone()));
        copy_directory(&b, &t);
        let db = t.open_db("contacts").unwrap();
        assert_eq!(name_of(&db, &id), "Bob");
        // Without the marks nobody knows that it was left out before. It is not lost: a
        // reader that starts over gets it.
        assert_eq!(ids(&changes(&db, if forgets { 0 } else { place })), [id]);
        assert!(db.store().metas_starting("waiting:").unwrap().is_empty());
    }
}

// ts: AuthorTrustReconcile › does NOT materialize entries with a genuinely invalid signature after the author becomes trusted
#[test]
fn a_known_author_does_not_make_forgeries_count() {
    let t = tenant();
    let (b, id) = unknown_author(&t);
    let mut entries = {
        let theirs = b.open_db("contacts").unwrap();
        let store = theirs.store();
        store.get(&store.all_ids().unwrap()).unwrap()
    };
    for e in &mut entries {
        for s in [Some(&mut e.meta.signature), e.meta.metadata_signature.as_mut()].into_iter().flatten() {
            let mut bytes = unb64(s).unwrap();
            bytes[0] ^= 0xff;
            *s = b64(&bytes);
        }
    }
    let db = t.open_db("contacts").unwrap();
    db.store().put(&entries).unwrap();
    assert!(changes(&db, 0).is_empty());
    copy_directory(&b, &t);
    assert!(t.is_trusted(&people().other.user_signing_key_pair.public_key).unwrap());
    // The feed goes by who wrote something and names it; its content is not read.
    assert!(name_of(&db, &id).is_null());
}

// ts: GrantAccess › should find the document where access was granted using iterateChangesSince
#[test]
fn a_grant_is_in_the_feed() {
    let t = tenant();
    let other = people().other.to_public();
    t.register_user(&people().admin_key, &other, None).unwrap();
    let db = t.open_db("directory").unwrap();
    let docs: Vec<Value> = db.changes_since(0).unwrap().map(|c| db.get(&c.unwrap().doc_id).unwrap().to_json().unwrap()).collect();
    let mut found = docs.iter().filter(|d| d["userSigningPublicKey"] == json!(other.user_signing_public_key));
    let grant = found.next().unwrap();
    assert_eq!((&grant["form"], &grant["type"]), (&json!("useroperation"), &json!("grantaccess")));
    assert!(grant["username_hash"].is_string() && grant["user_details_encrypted"].is_string());
    assert_eq!(grant["userEncryptionPublicKey"], json!(other.user_encryption_public_key));
    assert!(!grant.to_string().contains(&other.username));
}
