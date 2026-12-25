//! Drafts. Counterpart of the TypeScript suites Drafts and LayeredContentAddressedStore. Tests that also ask queries,
//! aggregates, the text index or views there are only counted once those exist here;
//! what they check of documents is in this file. The one about syncing is with the
//! server's tests.
mod common;
use common::*;
use mindoodb_core::copy::{CopyOptions, Target};
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::draft::*;
use mindoodb_core::store::{Cursor, ScanFilter};
use mindoodb_core::tenant::Kind;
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
    // Three documents, and nothing of the others, went into the draft.
    assert_eq!(overlay(&t, draft.id(), Kind::Docs), 3);

    // What arrives meanwhile shows, also merged into what the draft changed.
    set(&live, &all[0], "owner", "cleo");
    set(&live, &all[2], "amount", 4242);
    assert_eq!([field(&mine, &all[0], "stage"), field(&mine, &all[0], "owner")], [json!("won"), json!("cleo")]);
    assert_eq!(field(&mine, &all[2], "amount"), 4242);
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

#[test]
fn a_draft_reads_like_the_live_database_after_the_commit() {
    for seed_value in [11, 12, 13] {
        let (t, mut rnd) = (tenant(), Random(seed_value));
        let live = t.open_db("crm").unwrap();
        let mut all = seed(&live, 15);
        let draft = t.start_draft(None).unwrap();
        let mine = draft.open_db("crm").unwrap();
        let mut in_draft = all.clone();
        for _ in 0..40 {
            if rnd.next() < 0.25 {
                random_edit(&live, &mut all, &mut rnd);
            } else {
                random_edit(&mine, &mut in_draft, &mut rnd);
            }
        }
        let expected = snapshot(&mine);
        assert_ne!(snapshot(&live), expected);
        assert!(draft.commit(Part::All).unwrap().finished);
        assert!(t.active_draft().unwrap().is_none());
        assert_eq!(snapshot(&live), expected);
        assert!(live.doc_ids(&[]).unwrap().iter().all(|id| in_draft.contains(id) || all.contains(id)));
    }
}

#[test]
fn a_discarded_draft_leaves_nothing() {
    let dir = Dir::new("discard");
    let (t, mut rnd) = (open_in(Some(dir.0.clone())), Random(21));
    t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
    let live = t.open_db("crm").unwrap();
    let mut all = seed(&live, 10);
    let (before, stored) = (snapshot(&live), ids(&live));
    let draft = t.start_draft(None).unwrap();
    let mine = draft.open_db("crm").unwrap();
    for _ in 0..30 {
        random_edit(&mine, &mut all, &mut rnd);
    }
    assert_ne!(snapshot(&mine), before);
    let folders =
        || std::fs::read_dir(&dir.0).unwrap().filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("draft.")).count();
    assert_eq!(folders(), 1);
    draft.discard(Part::All).unwrap();
    assert!(t.active_draft().unwrap().is_none() && folders() == 0);
    assert_eq!((snapshot(&live), ids(&live)), (before.clone(), stored));
    // Whoever still holds something of it cannot lose changes in it.
    assert!(why(mine.create(None, &[])).contains("has ended"));
    assert!(why(draft.open_db("crm")).contains("has ended"));
    let next = t.start_draft(None).unwrap();
    assert_ne!(next.id(), draft.id());
    assert_eq!(snapshot(&next.open_db("crm").unwrap()), before);
}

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
    assert_eq!(t.drafts().unwrap().iter().map(|i| i.label.as_deref().unwrap()).collect::<Vec<_>>(), ["agent A", "agent B"]);
    assert!(a.commit(Part::All).unwrap().finished);
    assert!(t.draft(a.id()).unwrap().is_none());
    let both = [json!("won-in-a"), json!("owner-from-b")];
    assert_eq!([field(&in_b, &all[0], "stage"), field(&in_b, &all[0], "owner")], both);
    assert_eq!(field(&in_b, &only_a, "title"), "Only A");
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
