//! Following the changes of a database. Counterparts of the TypeScript suites
//! IterateChangesSince and CreateArrivesLate.
mod common;
use common::*;
use mindoodb_core::clock;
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
