//! Drafts. Counterpart of the TypeScript suites Drafts and LayeredContentAddressedStore. Tests that also ask queries,
//! aggregates, the text index or views there are only counted once those exist here;
//! what they check of documents is in this file. The one about syncing is with the
//! server's tests.
mod common;
use common::*;
use mindoodb_core::copy::{CopyOptions, Target};
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::draft::*;
use mindoodb_core::expr::v;
use mindoodb_core::fulltext::{TextConfig, TextSearch};
use mindoodb_core::query::{Aggregate, Filter, Query, SortKey, Total, TotalOp};
use mindoodb_core::store::{Cursor, ScanFilter};
use mindoodb_core::summary::Summary;
use mindoodb_core::tenant::Kind;
use mindoodb_core::view::{Column, View, ViewSource};
use mindoodb_core::{Entry, Tenant};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn seed(db: &Db, n: usize) -> Vec<String> {
    (0..n)
        .map(|i| {
            let fields =
                [("title", json!(format!("Deal {i}"))), ("stage", json!("lead")), ("amount", json!(i * 10)), ("owner", json!("anna"))];
            db.create(None, &fields).unwrap().id
        })
        .collect()
}
fn set(db: &Db, id: &str, key: &str, v: impl Into<Value>) {
    db.change(&mut db.get(id).unwrap(), &[(key, v.into())]).unwrap();
}
fn field(db: &Db, id: &str, key: &str) -> Value {
    db.get(id).unwrap().get(key).unwrap().unwrap_or(Value::Null)
}
/// Everything a reader sees.
fn snapshot(db: &Db) -> BTreeMap<String, Value> {
    let read = |id: String| {
        let doc = db.get(&id).unwrap().to_json().unwrap();
        (id, doc)
    };
    db.doc_ids(&[]).unwrap().into_iter().map(read).collect()
}
/// What queries tell.
fn answers(db: &Db) -> Value {
    let q = |filter: Option<Filter>, sort_by: Vec<SortKey>, limit, offset| Query { filter, sort_by, limit, offset, ..Default::default() };
    let all = [
        q(None, vec![], None, 0),
        q(Some(v::eq(v::field("stage"), "won").into()), vec![], None, 0),
        q(Some(v::gt(v::field("amount"), 500).into()), vec![SortKey::down("amount")], None, 0),
        q(None, vec![SortKey::up("stage"), SortKey::up("amount")], Some(7), 0),
        q(Some(v::eq(v::field("owner"), "ben").into()), vec![SortKey::up("title")], Some(5), 2),
    ];
    let mut out = vec![];
    for q in all {
        let r = db.query(&q).unwrap();
        let mut rows: Vec<String> = r.rows.into_iter().map(|r| r.doc_id).collect();
        if q.sort_by.is_empty() {
            rows.sort();
        }
        out.push(json!([rows, r.total]));
    }
    let sum = [("sum".to_string(), Total::of(TotalOp::Sum, "amount"))];
    let groups = db.aggregate(&Aggregate { group_by: vec!["stage".into()], totals: sum.into(), ..Default::default() }).unwrap();
    json!([out, groups.groups, groups.total])
}
fn with_stage(db: &Db, stage: &str) -> Vec<String> {
    let q = Query { filter: Some(v::eq(v::field("stage"), stage).into()), ..Default::default() };
    let mut ids: Vec<String> = db.query(&q).unwrap().rows.into_iter().map(|r| r.doc_id).collect();
    ids.sort();
    ids
}
fn ids(db: &Db) -> Vec<String> {
    db.store().all_ids().unwrap()
}
fn overlay(t: &Tenant, draft: &str, kind: Kind) -> usize {
    t.store(&format!("draft.{draft}.crm"), kind).unwrap().lock().unwrap().stats().unwrap().entries as usize
}

/// The random numbers of the TypeScript test.
struct Random(u64);
impl Random {
    fn next(&mut self) -> f64 {
        self.0 = (self.0 * 1_103_515_245 + 12_345) % 2_147_483_648;
        self.0 as f64 / 2_147_483_648.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() * n as f64) as usize
    }
}
/// Creates, changes, deletes or brings back a document.
fn random_edit(db: &Db, all: &mut Vec<String>, rnd: &mut Random) {
    const STAGES: [&str; 5] = ["lead", "qualified", "proposal", "won", "lost"];
    let r = rnd.next();
    if r < 0.15 {
        all.push(db.create(None, &[("title", json!(format!("New {}", all.len()))), ("stage", json!("lead"))]).unwrap().id);
        return;
    }
    let id = all[rnd.below(all.len())].clone();
    let Ok(mut doc) = db.get(&id) else {
        if rnd.next() < 0.5 {
            let _ = db.undelete(&id);
        }
        return;
    };
    if r < 0.25 {
        return db.delete(&id).unwrap();
    }
    let mut fields = vec![("stage", json!(STAGES[rnd.below(5)]))];
    if rnd.next() < 0.5 {
        fields.push(("amount", json!(rnd.below(1000))));
    }
    if rnd.next() < 0.2 {
        fields.push(("owner", json!(["anna", "ben", "cleo"][rnd.below(3)])));
    }
    db.change(&mut doc, &fields).unwrap();
}

// ts: Drafts › keeps draft writes out of the live database and shows live writes in the draft
#[test]
fn live_and_draft_side_by_side() {
    let t = tenant();
    let live = t.open_db("crm").unwrap();
    let all = seed(&live, 20);
    let draft = t.start_draft(Some("agent run")).unwrap();
    let mine = draft.open_db("crm").unwrap();
    assert_eq!((mine.draft_id(), live.draft_id()), (Some(draft.id()), None));
    let before = ids(&live);
    let from = mine.latest_change();

    let new = mine.create(None, &[("title", json!("Draft only"))]).unwrap().id;
    set(&mine, &all[0], "stage", "won");
    mine.delete(&all[1]).unwrap();
    assert_eq!(ids(&live), before);
    assert!(live.get(&new).is_err() && live.get(&all[1]).is_ok());
    assert_eq!(field(&mine, &all[0], "stage"), "won");
    assert!(mine.get(&all[1]).is_err());
    assert_eq!((mine.doc_ids(&[]).unwrap().len(), live.doc_ids(&[]).unwrap().len()), (20, 20));
    assert_eq!(mine.deleted_doc_ids(&[]).unwrap(), [all[1].clone()]);
    assert_eq!((with_stage(&mine, "won"), with_stage(&live, "won")), (vec![all[0].clone()], vec![]));
    // Three documents, and nothing of the others, went into the draft.
    assert_eq!(overlay(&t, draft.id(), Kind::Docs), 3);

    // What arrives meanwhile shows, also merged into what the draft changed.
    set(&live, &all[0], "owner", "cleo");
    set(&live, &all[2], "amount", 4242);
    assert_eq!([field(&mine, &all[0], "stage"), field(&mine, &all[0], "owner")], [json!("won"), json!("cleo")]);
    assert_eq!(field(&mine, &all[2], "amount"), 4242);
    let q = Query { filter: Some(v::eq(v::field("amount"), 4242).into()), ..Default::default() };
    assert_eq!(mine.query(&q).unwrap().rows.iter().map(|r| &r.doc_id).collect::<Vec<_>>(), [&all[2]]);
    assert_eq!(field(&live, &all[0], "stage"), "lead");

    // The feed holds a place in both.
    let read = |after| mine.changes_since(after).unwrap().map(|c| c.unwrap()).collect::<Vec<_>>();
    let seen: Vec<(String, bool)> = read(from).into_iter().map(|c| (c.doc_id, c.deleted)).collect();
    assert_eq!(seen, [(all[2].clone(), false), (new.clone(), false), (all[0].clone(), false), (all[1].clone(), true)]);
    let mut place = from;
    for i in 0..4 {
        assert_eq!(read(place).len(), 4 - i);
        place = read(place)[0].cursor;
    }
    assert!(read(place).is_empty() && place == mine.latest_change());
    set(&live, &all[3], "amount", 1);
    set(&mine, &all[4], "amount", 1);
    assert_eq!(read(place).iter().map(|c| &c.doc_id).collect::<Vec<_>>(), [&all[3], &all[4]]);
    assert_eq!(mine.revisions_since(place).unwrap().count(), 2);
    let r = mine.revisions_since(from).unwrap();
    // All of it is still without a receipt, so it may come again.
    assert_eq!(r.cursor, from);
    assert_eq!(r.count(), 7);
}

#[test]
fn scanning_both() {
    let t = tenant();
    let live = t.open_db("crm").unwrap();
    let all = seed(&live, 5);
    let mine = t.create_draft(None).unwrap().open_db("crm").unwrap();
    all.iter().for_each(|id| set(&mine, id, "stage", "won"));
    // An entry that is in both, as after a commit that stopped halfway, comes once.
    let twice = mine.store().doc_entries(&all[0]).unwrap();
    live.store().put(&twice).unwrap();
    for limit in 1..12 {
        let (store, mut cursor, mut seen) = (mine.store(), None, vec![]);
        loop {
            let (page, next) = store.scan(cursor.as_ref(), limit).unwrap();
            if page.is_empty() {
                break;
            }
            assert!(page.len() <= limit);
            seen.extend(page.into_iter().map(|m| m.id));
            cursor = next;
        }
        assert_eq!(seen, store.all_ids().unwrap(), "{limit}");
        assert_eq!((seen.len(), store.count().unwrap()), (10, 10));
    }
    let store = mine.store();
    assert_eq!(store.doc_metas(&all[0]).unwrap().len(), 2);
    let mut sorted = all.clone();
    sorted.sort();
    assert_eq!(store.doc_ids("", 3).unwrap(), sorted[..3]);
    assert_eq!(store.doc_ids(&sorted[2], 9).unwrap(), sorted[3..]);
}

/// An entry of which only the metadata matter.
fn raw(doc: &str, id: &str, deps: &[&str], kind: &str) -> Entry {
    let meta = json!({
        "entryType": kind, "id": id, "contentHash": format!("h-{id}"), "docId": doc, "dependencyIds": deps, "createdAt": 1000,
        "createdByPublicKey": "pk", "decryptionKeyId": "default", "signature": "AQ==", "originalSize": 1, "encryptedSize": 3
    });
    Entry { meta: serde_json::from_value(meta).unwrap(), data: vec![1, 2, 3] }
}

// ts: LayeredContentAddressedStore › reads both layers and writes only the overlay
#[test]
fn the_store_of_a_draft() {
    let t = tenant();
    let live = t.open_db("db").unwrap();
    let mine = t.create_draft(None).unwrap().open_db("db").unwrap();
    let (a1, a2, b1) = (raw("a", "a1", &[], "doc_create"), raw("a", "a2", &["a1"], "doc_change"), raw("b", "b1", &[], "doc_create"));
    live.store().put(std::slice::from_ref(&a1)).unwrap();
    // One of them is known already.
    assert_eq!(mine.store().put(&[a2, b1, a1]).unwrap(), 2);
    assert_eq!(ids(&live), ["a1"]);
    let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let store = mine.store();
    assert_eq!(store.stats().unwrap().entries, 2);
    assert_eq!(store.get(&list(&["b1", "a1", "a2"])).unwrap().iter().map(|e| &e.meta.id).collect::<Vec<_>>(), ["b1", "a1", "a2"]);
    assert_eq!(store.missing(&list(&["a1", "nope", "b1"])).unwrap(), ["nope"]);
    assert_eq!(store.doc_metas("a").unwrap().iter().map(|m| &m.id).collect::<Vec<_>>(), ["a1", "a2"]);
    assert_eq!(store.resolve("a2", None, None).unwrap(), ["a1", "a2"]);
    assert_eq!(store.plan("a").unwrap().apply, ["a1", "a2"]);
    assert_eq!(store.plan("b").unwrap().apply, ["b1"]);
    drop(store);
    // Purging it there leaves the live one alone.
    mine.store().purge_doc("a").unwrap();
    assert_eq!((ids(&live), ids(&mine)), (list(&["a1"]), list(&["a1", "b1"])));
}

// ts: LayeredContentAddressedStore › pages through both layers without losing or repeating entries
#[test]
fn scanning_on_where_it_stopped() {
    for limit in [1, 2, 3, 7, 1000] {
        let t = tenant();
        let live = t.open_db("db").unwrap();
        let mine = t.create_draft(None).unwrap().open_db("db").unwrap();
        let put = |db: &Db, id: &str| {
            db.store().put(&[raw(id, id, &[], "doc_create")]).unwrap();
        };
        (0..5).for_each(|i| put(&live, &format!("b{i}")));
        (0..4).for_each(|i| put(&mine, &format!("o{i}")));
        let scan = |mut cursor: Option<Cursor>| {
            let mut seen = vec![];
            loop {
                let page = mine.store().scan_filtered(cursor.as_ref(), limit, &ScanFilter::default()).unwrap();
                seen.extend(page.entries.into_iter().map(|m| m.id));
                cursor = page.next;
                if !page.more {
                    return (seen, cursor);
                }
            }
        };
        let (first, at) = scan(None);
        assert_eq!(first, ids(&mine));
        put(&live, "b9");
        put(&mine, "o9");
        let (next, at) = scan(at);
        assert_eq!(next, ["b9", "o9"]);
        assert!(scan(at).0.is_empty());
        // A place in the live database, from before there was a draft.
        let (_, plain) = live.store().scan(None, 3).unwrap();
        assert_eq!(scan(plain).0.len(), 9 + 2 - 3);
    }
}

// ts: Drafts › reads like the live database after the commit (property test)
#[test]
fn a_draft_reads_like_the_live_database_after_the_commit() {
    for seed_value in [11, 12, 13] {
        let (t, mut rnd) = (tenant(), Random(seed_value));
        let live = t.open_db("crm").unwrap();
        let mut all = seed(&live, 15);
        let draft = t.start_draft(None).unwrap();
        let mine = draft.open_db("crm").unwrap();
        let mut in_draft = all.clone();
        for step in 0..40 {
            if step % 10 == 9 {
                with_stage(&mine, "won");
            }
            if rnd.next() < 0.25 {
                random_edit(&live, &mut all, &mut rnd);
            } else {
                random_edit(&mine, &mut in_draft, &mut rnd);
            }
        }
        let expected = snapshot(&mine);
        let told = answers(&mine);
        assert_ne!(snapshot(&live), expected);
        assert!(draft.commit(Part::All).unwrap().finished);
        assert!(t.active_draft().unwrap().is_none());
        assert_eq!(snapshot(&live), expected);
        assert_eq!(answers(&live), told);
        assert!(live.doc_ids(&[]).unwrap().iter().all(|id| in_draft.contains(id) || all.contains(id)));
    }
}

// ts: Drafts › leaves the live database as it was when discarded (property test)
#[test]
fn a_discarded_draft_leaves_nothing() {
    let dir = Dir::new("discard");
    let (t, mut rnd) = (open_in(Some(dir.0.clone())), Random(21));
    t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
    let live = t.open_db("crm").unwrap();
    let mut all = seed(&live, 10);
    let (before, stored, told) = (snapshot(&live), ids(&live), answers(&live));
    let draft = t.start_draft(None).unwrap();
    let mine = draft.open_db("crm").unwrap();
    for _ in 0..30 {
        random_edit(&mine, &mut all, &mut rnd);
    }
    assert_ne!(snapshot(&mine), before);
    assert_ne!(answers(&mine), told);
    let folders =
        || std::fs::read_dir(&dir.0).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("draft.")).count();
    assert_eq!(folders(), 1);
    draft.discard(Part::All).unwrap();
    assert!(t.active_draft().unwrap().is_none() && folders() == 0);
    assert_eq!((snapshot(&live), ids(&live), answers(&live)), (before.clone(), stored, told.clone()));
    // Whoever still holds something of it cannot lose changes in it.
    assert!(why(mine.create(None, &[])).contains("has ended"));
    assert!(why(draft.open_db("crm")).contains("has ended"));
    let next = t.start_draft(None).unwrap();
    assert_ne!(next.id(), draft.id());
    let next = next.open_db("crm").unwrap();
    assert_eq!((snapshot(&next), answers(&next)), (before, told));
}

// ts: Drafts › commits and discards single documents
#[test]
fn single_documents() {
    let t = tenant();
    let live = t.open_db("crm").unwrap();
    let all = seed(&live, 10);
    let draft = t.start_draft(None).unwrap();
    let mine = draft.open_db("crm").unwrap();
    for (i, stage) in ["won-in-draft", "lost-in-draft", "proposal-in-draft"].into_iter().enumerate() {
        set(&mine, &all[i], "stage", stage);
    }
    let mut held = mine.get(&all[1]).unwrap();
    let new = mine.create(None, &[("title", json!("New"))]).unwrap().id;
    let changes = draft.changes(None).unwrap();
    let seen: Vec<(&str, Difference)> = changes[0].docs.iter().map(|d| (d.doc_id.as_str(), d.kind)).collect();
    use Difference::{Changed, Created, Deleted};
    let mut expected = vec![(all[0].as_str(), Changed), (&all[1], Changed), (&all[2], Changed), (&new, Created)];
    // Changes of the same millisecond are in the order of the ids.
    let place = |id: &str| changes[0].docs.iter().find(|d| d.doc_id == id).unwrap().first_changed_at;
    expected.sort_by_key(|(id, _)| (place(id), id.to_string()));
    assert_eq!((changes.len(), seen, changes[0].entries), (1, expected, 4));
    assert!(changes[0].bytes > 0 && changes[0].count(Changed) == 3);
    let d = draft.diff("crm", &all[0]).unwrap();
    let field_of = |before: Option<&str>, after: Option<&str>| FieldDiff {
        field: "stage".into(),
        before: before.map(Value::from),
        after: after.map(Value::from),
    };
    assert_eq!(d, DocDiff { kind: Changed, fields: vec![field_of(Some("lead"), Some("won-in-draft"))] });
    assert_eq!(draft.diff("crm", &new).unwrap().kind, Created);
    assert_eq!(draft.diff("crm", &all[5]).unwrap(), DocDiff { kind: Difference::None, fields: vec![] });

    let done = draft.commit(Part::Docs("crm", &[&all[0]])).unwrap();
    assert_eq!((done.finished, &done.databases[0].doc_ids[..], done.databases[0].entries), (false, &all[..1], 1));
    assert_eq!([field(&live, &all[0], "stage"), field(&live, &all[1], "stage")], [json!("won-in-draft"), json!("lead")]);

    draft.discard(Part::Docs("crm", &[&all[1], &new])).unwrap();
    assert_eq!(field(&mine, &all[1], "stage"), "lead");
    assert!(mine.get(&new).is_err());
    let one = |i: usize| vec![all[i].clone()];
    assert_eq!(["proposal-in-draft", "won-in-draft", "lost-in-draft"].map(|s| with_stage(&mine, s)), [one(2), one(0), vec![]]);
    let mut told: Vec<String> = mine.query(&Query::default()).unwrap().rows.into_iter().map(|r| r.doc_id).collect();
    let mut there = all.clone();
    told.sort();
    there.sort();
    assert_eq!(told, there);
    // A document read before does not bring back what was discarded.
    mine.change(&mut held, &[("amount", json!(7))]).unwrap();
    assert_eq!([held.get("stage").unwrap(), held.get("amount").unwrap()], [Some(json!("lead")), Some(json!(7))]);
    draft.discard(Part::Docs("crm", &[&all[1]])).unwrap();
    let left = draft.changes(Some("crm")).unwrap();
    assert_eq!(left[0].docs.iter().map(|d| &d.doc_id).collect::<Vec<_>>(), [&all[2]]);
    assert_eq!(mine.doc_ids(&[]).unwrap().len(), 10);

    mine.delete(&all[3]).unwrap();
    assert_eq!((draft.changes(None).unwrap()[0].count(Deleted), draft.diff("crm", &all[3]).unwrap().kind), (1, Deleted));
    assert!(draft.commit(Part::All).unwrap().finished);
    assert_eq!(field(&live, &all[2], "stage"), "proposal-in-draft");
    assert!(live.get(&all[3]).is_err());
}

// ts: Drafts › purges a document from every draft and keeps several drafts over a restart
#[test]
fn over_a_restart() {
    let dir = Dir::new("restart");
    let open = || open_in(Some(dir.0.clone()));
    let (all, drafts) = {
        let t = open();
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let live = t.open_db("crm").unwrap();
        let all = seed(&live, 4);
        let drafts = ["one", "two"].map(|label| t.create_draft(Some(label)).unwrap().id().to_string());
        for (id, label) in drafts.iter().zip(["one", "two"]) {
            let db = t.draft(id).unwrap().unwrap().open_db("crm").unwrap();
            set(&db, &all[0], "stage", format!("stage-{label}"));
            set(&db, &all[1], "stage", format!("kept-{label}"));
        }
        live.purge(&all[0]).unwrap();
        assert!(live.get(&all[0]).is_err());
        for id in &drafts {
            assert!(t.draft(id).unwrap().unwrap().open_db("crm").unwrap().get(&all[0]).is_err());
            assert_eq!(overlay(&t, id, Kind::Docs), 1);
        }
        (all, drafts)
    };
    let t = open();
    let listed: Vec<_> = t.drafts().unwrap().into_iter().map(|i| (i.id, i.label.unwrap(), i.databases)).collect();
    let crm = vec!["crm".to_string()];
    assert_eq!(listed, [(drafts[0].clone(), "one".into(), crm.clone()), (drafts[1].clone(), "two".into(), crm)]);
    for (id, label) in drafts.iter().zip(["one", "two"]) {
        let db = t.draft(id).unwrap().unwrap().open_db("crm").unwrap();
        assert_eq!(field(&db, &all[1], "stage"), format!("kept-{label}"));
        assert!(db.get(&all[0]).is_err());
    }
    // The newest one.
    assert_eq!(t.active_draft().unwrap().unwrap().id(), drafts[1]);
    assert_eq!(t.start_draft(Some("other")).unwrap().id(), drafts[1]);
    t.draft(&drafts[0]).unwrap().unwrap().discard(Part::All).unwrap();
    assert_eq!(t.drafts().unwrap().into_iter().map(|i| i.id).collect::<Vec<_>>(), [drafts[1].clone()]);
}

// ts: Drafts › changes many documents in a draft and leaves the live database alone until commit
#[test]
fn many_in_a_draft() {
    let t = tenant();
    let live = t.open_db("crm").unwrap();
    let all = seed(&live, 6);
    let ids: Vec<&str> = all.iter().map(String::as_str).collect();
    let draft = t.create_draft(None).unwrap();
    let mine = draft.open_db("crm").unwrap();
    assert_eq!(mine.change_all(&ids, |i, d| d.set("stage", format!("bulk-{i}"))).unwrap().changed, all);
    assert_eq!(with_stage(&mine, "bulk-3"), [all[3].clone()]);
    assert_eq!(field(&live, &all[0], "stage"), "lead");
    assert!(draft.commit(Part::All).unwrap().finished);
    all.iter().enumerate().for_each(|(i, id)| assert_eq!(field(&live, id, "stage"), format!("bulk-{i}")));
}

// ts: Drafts › undeletes many documents in a draft and leaves the live database alone until commit
#[test]
fn many_back_in_a_draft() {
    let t = tenant();
    let live = t.open_db("crm").unwrap();
    let all = seed(&live, 6);
    let ids: Vec<&str> = all.iter().map(String::as_str).collect();
    live.delete_all(&ids).unwrap();
    let draft = t.create_draft(None).unwrap();
    let mine = draft.open_db("crm").unwrap();
    assert_eq!(mine.undelete_all(&ids).unwrap().changed, all);
    assert_eq!(field(&mine, &all[0], "stage"), "lead");
    assert!(ids.iter().all(|id| live.get(id).is_err()));
    assert!(draft.commit(Part::All).unwrap().finished);
    assert!(ids.iter().all(|id| live.get(id).is_ok()));
}

// ts: Drafts › keeps parallel drafts apart and commits them one after the other
#[test]
fn two_drafts() {
    let t = tenant();
    let live = t.open_db("crm").unwrap();
    let all = seed(&live, 6);
    let (a, b) = (t.create_draft(Some("agent A")).unwrap(), t.create_draft(Some("agent B")).unwrap());
    let (in_a, in_b) = (a.open_db("crm").unwrap(), b.open_db("crm").unwrap());
    set(&in_a, &all[0], "stage", "won-in-a");
    set(&in_b, &all[0], "owner", "owner-from-b");
    set(&in_b, &all[1], "stage", "lost-in-b");
    let only_a = in_a.create(None, &[("title", json!("Only A"))]).unwrap().id;
    assert_eq!([field(&in_a, &all[0], "owner"), field(&in_b, &all[0], "stage")], [json!("anna"), json!("lead")]);
    assert!(in_b.get(&only_a).is_err());
    assert!(with_stage(&in_a, "lost-in-b").is_empty() && with_stage(&in_b, "won-in-a").is_empty());
    assert_eq!(field(&live, &all[0], "stage"), "lead");
    assert_eq!(t.drafts().unwrap().iter().map(|i| i.label.as_deref().unwrap()).collect::<Vec<_>>(), ["agent A", "agent B"]);
    assert!(a.commit(Part::All).unwrap().finished);
    assert!(t.draft(a.id()).unwrap().is_none());
    let both = [json!("won-in-a"), json!("owner-from-b")];
    assert_eq!([field(&in_b, &all[0], "stage"), field(&in_b, &all[0], "owner")], both);
    assert_eq!(field(&in_b, &only_a, "title"), "Only A");
    assert_eq!(with_stage(&in_b, "won-in-a"), [all[0].clone()]);
    assert!(b.commit(Part::All).unwrap().finished);
    assert_eq!([field(&live, &all[0], "stage"), field(&live, &all[0], "owner")], both);
    assert_eq!(field(&live, &all[1], "stage"), "lost-in-b");
    assert!(t.drafts().unwrap().is_empty());
}

// ts: Drafts › shares the draft list with other objects of the same tenant
#[test]
fn several_objects_of_one_draft() {
    let t = tenant();
    let live = t.open_db("crm").unwrap();
    let all = seed(&live, 2);
    let made: Vec<String> = ["a", "b", "c"].map(|l| t.create_draft(Some(l)).unwrap().id().to_string()).into();
    let again = t.draft(&made[1]).unwrap().unwrap();
    set(&again.open_db("crm").unwrap(), &all[0], "stage", "only-in-b");
    assert_eq!(field(&live, &all[0], "stage"), "lead");
    assert_eq!(t.drafts().unwrap().into_iter().map(|i| i.id).collect::<Vec<_>>(), made);
    let (one, other) = (t.draft(&made[2]).unwrap().unwrap(), t.draft(&made[2]).unwrap().unwrap());
    assert!(one.info().unwrap().databases.is_empty());
    set(&other.open_db("crm").unwrap(), &all[1], "stage", "only-in-c");
    assert_eq!(one.info().unwrap().databases, ["crm"]);
    assert_eq!(one.changes(None).unwrap()[0].docs[0].doc_id, all[1]);
}

#[test]
fn files_in_a_draft() {
    let t = tenant();
    let live = t.open_db("crm").unwrap().with_chunk_bytes(100);
    let mut doc = live.create(None, &[]).unwrap();
    let mut file = String::new();
    live.edit(&mut doc, |d| {
        file = d.add_attachment("a", "b", &[1; 250][..])?.attachment_id;
        Ok(())
    })
    .unwrap();
    let draft = t.start_draft(None).unwrap();
    let mine = draft.open_db("crm").unwrap();
    // The new chunk builds on those of the live database.
    mine.edit(&mut mine.get(&doc.id).unwrap(), |d| d.append_to_attachment(&file, &[2; 50][..])).unwrap();
    let read = |db: &Db| db.read_attachment(&db.get(&doc.id).unwrap(), &file).unwrap().len();
    assert_eq!((read(&mine), read(&live), overlay(&t, draft.id(), Kind::Attachments)), (300, 250, 1));
    assert_eq!(draft.changes(None).unwrap()[0].entries, 2);
    assert!(draft.commit(Part::Db("crm")).unwrap().finished);
    assert_eq!(read(&live), 300);
}

// ts: Drafts › refuses what would reach beyond the draft
#[test]
fn what_a_draft_cannot_do() {
    let t = tenant();
    let live = t.open_db("crm").unwrap();
    let all = seed(&live, 2);
    let draft = t.start_draft(None).unwrap();
    let mine = draft.open_db("crm").unwrap();
    let refused = |e: anyhow::Error| assert!(e.is::<DraftNotAllowed>(), "{e}");
    for db in ["directory", "userdirectory", "joinrequests"] {
        refused(draft.open_db(db).map(|_| ()).unwrap_err());
    }
    refused(mine.create_doc(NewDoc { id: Some("dbsetup"), ..Default::default() }).map(|_| ()).unwrap_err());
    refused(mine.set_summary_setup(Some(&Default::default())).unwrap_err());
    let mut doc = mine.get(&all[0]).unwrap();
    refused(mine.add_readers(&mut doc, &[], &Default::default()).map(|_| ()).unwrap_err());
    refused(mine.purge(&all[0]).unwrap_err());
    refused(mine.copy_doc(&all[0], &live, &CopyOptions::default()).map(|_| ()).unwrap_err());
    refused(
        mine.copy_doc(&all[0], &live, &CopyOptions { history: true, target: Target::Same, keep_authors: true, ..Default::default() })
            .map(|_| ())
            .unwrap_err(),
    );
    // Within it, and into it, is fine.
    let copy = mine.copy_doc(&all[0], &mine, &CopyOptions::default()).unwrap().doc_id;
    let second = mine.copy_doc(&all[0], &draft.open_db("other").unwrap(), &CopyOptions::default()).unwrap().doc_id;
    let third = live.copy_doc(&all[1], &mine, &CopyOptions::default()).unwrap().doc_id;
    assert!(live.get(&copy).is_err() && live.get(&third).is_err());
    assert_eq!(draft.commit(Part::All).unwrap().databases.len(), 2);
    assert!(live.get(&copy).is_ok() && live.get(&third).is_ok() && t.open_db("other").unwrap().get(&second).is_ok());
}

#[test]
fn long_database_names() {
    let t = tenant();
    let id = "a_rather_long_name_of_a_database_that_leaves_no_room";
    let draft = t.start_draft(None).unwrap();
    draft.open_db(id).unwrap().create(None, &[]).unwrap();
    draft.commit(Part::All).unwrap();
    assert_eq!(t.open_db(id).unwrap().doc_ids(&[]).unwrap().len(), 1);
}

// ts: LayeredContentAddressedStore › resolves a chain across the layers whose first entry names "" as its predecessor
// ts: DocHistoryPurgeStores › resolves a chunk chain whose first chunk names "" as its predecessor
#[test]
fn chains_that_begin_with_an_empty_id() {
    let t = tenant();
    let (live, draft) = (t.open_db("db").unwrap(), t.create_draft(None).unwrap());
    let mine = draft.open_db("db").unwrap();
    // Older versions wrote that when they appended to an empty file.
    live.store().put(&[raw("a", "c1", &[""], "attachment_chunk")]).unwrap();
    mine.store().put(&[raw("a", "c2", &["c1"], "attachment_chunk")]).unwrap();
    assert_eq!(mine.store().resolve("c2", None, None).unwrap(), ["c1", "c2"]);
    live.store().put(&[raw("a", "c2", &["c1"], "attachment_chunk")]).unwrap();
    assert_eq!(live.store().resolve("c2", None, None).unwrap(), ["c1", "c2"]);
    assert!(live.store().resolve("", None, None).is_err());
}

// ts: Drafts › keeps the draft over a restart
#[test]
fn one_draft_over_a_restart() {
    let dir = Dir::new("draft-restart");
    let open = || open_in(Some(dir.0.clone()));
    let (id, expected) = {
        let t = open();
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let all = seed(&t.open_db("crm").unwrap(), 8);
        let draft = t.start_draft(Some("review later")).unwrap();
        let mine = draft.open_db("crm").unwrap();
        set(&mine, &all[3], "stage", "won");
        let expected = (snapshot(&mine), answers(&mine));
        t.save_caches().unwrap();
        (draft.id().to_string(), expected)
    };
    let t = open();
    let again = t.active_draft().unwrap().unwrap();
    let info = again.info().unwrap();
    assert_eq!((again.id(), info.label.as_deref(), info.databases), (id.as_str(), Some("review later"), vec!["crm".to_string()]));
    assert_eq!(t.start_draft(None).unwrap().id(), id);
    let mine = again.open_db("crm").unwrap();
    assert_eq!((snapshot(&mine), answers(&mine)), expected);
}

// ts: Drafts › drops a document purged in the live database from the draft too
#[test]
fn deleted_for_good() {
    let t = tenant();
    let live = t.open_db("crm").unwrap();
    let mut all = seed(&live, 4);
    let draft = t.start_draft(None).unwrap();
    let mine = draft.open_db("crm").unwrap();
    set(&mine, &all[0], "stage", "won-in-draft");
    assert_eq!(with_stage(&mine, "won-in-draft").len(), 1);
    live.purge(&all[0]).unwrap();
    assert!(mine.get(&all[0]).is_err());
    assert!(with_stage(&mine, "won-in-draft").is_empty());
    all.remove(0);
    all.sort();
    assert_eq!(with_stage(&mine, "lead"), all);
    assert_eq!(overlay(&t, draft.id(), Kind::Docs), 0);
}

// ts: Drafts › keeps a summary view of the draft up to date
#[test]
fn a_view_of_a_draft() {
    let t = tenant();
    let live = t.open_db("crm").unwrap();
    let all = seed(&live, 12);
    all[..3].iter().for_each(|id| set(&live, id, "stage", "won"));
    let draft = t.start_draft(None).unwrap();
    let mine = draft.open_db("crm").unwrap();
    let filter = v::eq(v::field("stage"), "won");
    let mut view = View::of([Column::display("title")]).from(ViewSource::from(&mine).filter(filter)).summary_only().build().unwrap();
    let mut shows = |expected: &[&String]| {
        view.update().unwrap();
        let mut ids: Vec<String> = view.nav().forward().map(|e| e.unwrap().id.clone()).collect();
        let mut expected: Vec<String> = expected.iter().map(|s| s.to_string()).collect();
        ids.sort();
        expected.sort();
        assert_eq!(ids, expected);
    };
    shows(&[&all[0], &all[1], &all[2]]);
    set(&mine, &all[7], "stage", "won");
    shows(&[&all[0], &all[1], &all[2], &all[7]]);
    mine.delete(&all[0]).unwrap();
    shows(&[&all[1], &all[2], &all[7]]);
    draft.discard(Part::Docs("crm", &[&all[7]])).unwrap();
    shows(&[&all[1], &all[2]]);
}

// ts: Drafts › searches the draft's text: live documents plus the draft's changes
#[test]
fn words_in_a_draft() {
    let t = tenant();
    let live = t.open_db("crm").unwrap();
    live.set_text_setup(Some(&TextConfig::on())).unwrap();
    let all = seed(&live, 20);
    let draft = t.start_draft(None).unwrap();
    let mine = draft.open_db("crm").unwrap();
    set(&mine, &all[0], "title", "Zebra crossing");
    let new = mine.create(None, &[("title", json!("Zebra stripes")), ("stage", json!("lead"))]).unwrap().id;
    mine.delete(&all[1]).unwrap();

    let hits = |db: &Db, words: &str| {
        let mut ids: Vec<String> = db.search(TextSearch::of(words).whole_words()).unwrap().hits.into_iter().map(|h| h.doc_id).collect();
        ids.sort();
        ids
    };
    let sorted = |ids: &[&String]| {
        let mut ids: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
        ids.sort();
        ids
    };
    assert_eq!((hits(&mine, "zebra"), hits(&live, "zebra")), (sorted(&[&new, &all[0]]), vec![]));
    // Of the changed document the old title, and the deleted one, are gone from the draft only.
    assert_eq!((hits(&mine, "1"), hits(&live, "1")), (vec![], vec![all[1].clone()]));
    let deals = hits(&live, "deal");
    assert!(deals.contains(&all[0]) && !hits(&mine, "deal").contains(&all[0]));
    let leads = Query::of(v::eq(v::field("stage"), "lead")).text("zebra");
    assert_eq!(mine.query(&leads).unwrap().total, 2);
    // A change to a document the draft did not touch is found in the draft, too.
    set(&live, &all[2], "title", "Zebra from sync");
    let expected = hits(&mine, "zebra");
    assert_eq!(expected, sorted(&[&new, &all[0], &all[2]]));
    assert_eq!(mine.fulltext().unwrap().search(&"zebra".into(), Some(2)).unwrap().hits.len(), 2);

    draft.commit(Part::All).unwrap();
    assert_eq!((hits(&live, "zebra"), hits(&live, "1")), (expected, vec![]));
}

/// A draft starts with copies of the live indexes. Whatever happens, they must be what
/// reading everything gives.
#[test]
fn copied_indexes_stay_right() {
    const WORDS: [&str; 6] = ["apple", "pear", "plum", "cherry", "quince", "lemon"];
    for seed in 0..15u32 {
        let dir = Dir::new(&format!("draft-copies-{seed}"));
        // In a file, and in memory.
        let t = if seed % 2 == 0 { open_in(Some(dir.0.clone())) } else { open_in(None) };
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let mut state = seed * 7919 + 1;
        let mut roll = |n: usize| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as usize % n
        };
        let live = t.open_db("fruit").unwrap();
        live.set_text_setup(Some(&TextConfig { enabled: true, ..Default::default() })).unwrap();
        let new = |w: &str| NewDoc { values: json!({ "name": w, "n": 1 }).as_object().cloned().unwrap(), ..Default::default() };
        let mut ids: Vec<String> = (0..12).map(|i| live.create_doc(new(WORDS[i % 6])).unwrap().id).collect();
        if seed % 3 == 0 {
            live.search("apple").unwrap();
        }
        let draft = t.start_draft(None).unwrap();
        let db = draft.open_db("fruit").unwrap();
        for step in 0..40 {
            let (w, id) = (WORDS[roll(6)], ids[roll(ids.len())].clone());
            let at = if roll(2) == 0 { &live } else { &db };
            match roll(12) {
                0 | 1 => ids.push(at.create_doc(new(w)).unwrap().id),
                2..=5 => {
                    if let Some(mut d) = at.find(&id).unwrap() {
                        at.edit(&mut d, |d| d.set("name", w)).unwrap();
                    }
                }
                6 => _ = at.delete(&id),
                7 => _ = live.purge(&id),
                8 => _ = draft.discard(Part::Docs("fruit", &[&id])),
                9 => _ = draft.commit(Part::Docs("fruit", &[&id])),
                _ => {}
            }
            // With its last change it ends.
            if t.draft(draft.id()).unwrap().is_none() {
                break;
            }
            if roll(3) > 0 {
                continue;
            }
            let rows = |s: &Summary| {
                s.update().unwrap();
                let all = s.entries().unwrap().into_iter();
                all.map(|e| (e.doc_id, e.fields, e.last_modified, e.created_at, e.key_id)).collect::<Vec<_>>()
            };
            let right = rows(&Summary::new(&db, None).unwrap());
            assert_eq!(rows(&db.summary().unwrap()), right, "{seed} {step}");
            for w in WORDS {
                let mut found: Vec<String> = db.search(w).unwrap().hits.into_iter().map(|h| h.doc_id).collect();
                found.sort();
                let mut expected: Vec<String> =
                    db.doc_ids(&[]).unwrap().into_iter().filter(|id| db.get(id).unwrap().to_json().unwrap()["name"] == w).collect();
                expected.sort();
                assert_eq!(found, expected, "{seed} {step} {w}");
            }
        }
    }
}

/// The clock goes on between making a document and its first entry.
#[test]
fn a_new_document_knows_when_it_was_made() {
    let t = open_in(None);
    t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
    let db = t.open_db("fruit").unwrap();
    mindoodb_core::clock::fix_running(mindoodb_core::now_ms());
    for id in [None, Some("named")] {
        let new = db.create(id, &[("name", json!("apple"))]).unwrap();
        let first = db.store().doc_metas(&new.id).unwrap().iter().map(|m| m.created_at).min();
        assert_eq!(Some(new.created_at), first);
    }
    mindoodb_core::clock::fix(None);
}
