//! Documents written apart: the graph of their changes and conflicting fields.
//! Counterparts of the TypeScript suites DocumentDagAnalysis and DocumentConflictAnalysis.
mod common;
use anyhow::Result;
use common::*;
use mindoodb_core::clock;
use mindoodb_core::conflicts::{Conflict, Conflicts, Search};
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::{Document, Snapshots};
use mindoodb_core::edit::Draft;
use mindoodb_core::{path, Identity, Tenant};
use serde_json::{json, Value};
use std::sync::OnceLock;

fn other() -> &'static Identity {
    static O: OnceLock<Identity> = OnceLock::new();
    O.get_or_init(|| people().other.unlock(PW).unwrap())
}
/// With two people who can write.
fn two() -> Tenant {
    let t = tenant();
    t.register_user(&people().admin_key, &people().other.to_public(), Some("laptop")).unwrap();
    t
}
fn new_doc(db: &Db, v: Value) -> Document {
    db.create_doc(NewDoc { values: v.as_object().unwrap().clone(), ..Default::default() }).unwrap()
}
/// Both change what they see now, without knowing of each other.
fn apart(db: &Db, id: &str, mine: Value, theirs: Value) {
    let edit = |v: Value| move |d: &mut Draft| v.as_object().unwrap().iter().try_for_each(|(k, v)| d.set(k.as_str(), v.clone()));
    both(db, id, edit(mine), edit(theirs));
}
fn both(db: &Db, id: &str, mine: impl FnOnce(&mut Draft) -> Result<()>, theirs: impl FnOnce(&mut Draft) -> Result<()>) {
    // The other device's copy.
    let copy = db.tenant().open_db("copy").unwrap().with_snapshots(db.snapshot_policy());
    pull(&copy, db);
    copy.edit_with(other(), &mut copy.get(id).unwrap(), theirs).unwrap();
    db.edit(&mut db.get(id).unwrap(), mine).unwrap();
    pull(db, &copy);
}
fn set(db: &Db, id: &str, key: &str, v: Value) {
    db.change(&mut db.get(id).unwrap(), &[(key, v)]).unwrap();
}
fn field(doc: &Document, key: &str) -> Value {
    doc.get(key).unwrap().unwrap_or(Value::Null)
}
fn all(db: &Db, id: &str) -> Conflicts {
    db.conflicts(id, &Search::default()).unwrap()
}
fn on<'a>(c: &'a Conflicts, path: &str) -> Vec<&'a Conflict> {
    c.found.iter().filter(|c| c.path.to_string() == path).collect()
}
fn sorted(mut v: Vec<Value>) -> Vec<Value> {
    v.sort_by_key(Value::to_string);
    v
}

// ---- the graph

// ts: DocumentDagAnalysis › analyzes concurrent heads and reconstructs signer-local branches
#[test]
fn two_heads() {
    let t = two();
    let db = t.open_db("main").unwrap();
    let id = new_doc(&db, json!({})).id.clone();
    apart(&db, &id, json!({ "mine": 1 }), json!({ "theirs": 2 }));
    let g = db.graph(&id, None).unwrap();
    assert_eq!((g.heads.len(), g.branches.len(), g.lanes, g.nodes.len()), (2, 2, 2, 3));
    assert!(g.nodes[0].fork && g.nodes[0].heads == g.heads && g.nodes[0].children.len() == 2);
    let of = |key: &str| g.nodes.iter().skip(1).find(|n| n.entry.created_by_public_key == key).unwrap();
    let (mine, theirs) = (of(&people().me.user_signing_key_pair.public_key), of(&people().other.user_signing_key_pair.public_key));
    assert_ne!(mine.lanes, theirs.lanes);
    let actor = |n: &mindoodb_core::graph::Node| db.describe(&id, &n.entry.id).unwrap().unwrap().actor;
    assert_ne!(actor(mine), actor(theirs));
    let read = |n: &mindoodb_core::graph::Node| {
        let d = db.get_at_heads(&id, &[&n.entry.id]).unwrap().unwrap();
        (field(&d, "mine"), field(&d, "theirs"))
    };
    assert_eq!((read(mine), read(theirs)), ((json!(1), json!(null)), (json!(null), json!(2))));
}

// ts: DocumentDagAnalysis › reuses branch-compatible snapshots when materializing a concurrent head
#[test]
fn a_branch_starts_at_its_snapshot() {
    let t = two();
    let db = t.open_db("main").unwrap().with_snapshots(Snapshots { min_changes: 1, cooldown_ms: 0 });
    let id = new_doc(&db, json!({})).id.clone();
    apart(&db, &id, json!({ "mine": 1 }), json!({ "theirs": 2 }));
    let g = db.graph(&id, None).unwrap();
    assert_eq!(g.heads.len(), 2);
    for b in &g.branches {
        assert_eq!(b.entries.len(), 2);
        assert!(b.snapshot.is_some());
        assert_eq!(db.get_at_heads(&id, &[&b.head]).unwrap().unwrap().snapshot, b.snapshot);
    }
    let snapshots: Vec<_> = g.nodes.iter().filter(|n| n.entry.entry_type == "doc_snapshot").collect();
    assert!(!snapshots.is_empty() && snapshots.iter().all(|s| s.lanes.len() == 1 && !s.fork && !s.heads.is_empty()));
}

// ts: DocumentDagAnalysis › keeps merge timelines bounded by timestamp slices
// ts: DocumentDagAnalysis › materializes one merged before image from a merge entry's parents
#[test]
fn a_merge() {
    let t = two();
    clock::fix(Some(1_800_000_000_000));
    let db = t.open_db("main").unwrap();
    let id = new_doc(&db, json!({})).id.clone();
    apart(&db, &id, json!({ "mine": 1 }), json!({ "theirs": 2 }));
    clock::fix(Some(1_800_000_000_010));
    set(&db, &id, "merged", json!(true));
    let before = db.graph(&id, Some(1_800_000_000_005)).unwrap();
    let after = db.graph(&id, None).unwrap();
    clock::fix(None);
    assert_eq!((before.heads.len(), after.heads.len(), after.lanes), (2, 1, 2));
    let lane = |id: &String| after.node(id).unwrap().lanes[0];
    assert_ne!(lane(&before.heads[0]), lane(&before.heads[1]));
    let merge = after.node(&after.heads[0]).unwrap();
    assert!(merge.merge && merge.entry.dependency_ids.len() == 2 && merge.lanes.len() == 2);
    for h in &before.heads {
        assert_eq!(field(&db.get_at_heads(&id, &[h]).unwrap().unwrap(), "merged"), Value::Null);
    }
    let parents: Vec<&str> = merge.entry.dependency_ids.iter().map(String::as_str).collect();
    let mut doc = db.get_at_heads(&id, &parents).unwrap().unwrap();
    assert_eq!(
        (doc.heads().len(), field(&doc, "mine"), field(&doc, "theirs"), field(&doc, "merged")),
        (2, json!(1), json!(2), json!(null))
    );
    let doc = db.get_at_heads(&id, &[&merge.entry.id]).unwrap().unwrap();
    assert_eq!(field(&doc, "merged"), true);
}

// ts: DocumentDagAnalysis › matches branch materialization for a single head and ignores unknown heads
// ts: DocumentDagAnalysis › reports no document when no head resolves
#[test]
fn heads_that_are_not_there() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let id = new_doc(&db, json!({})).id.clone();
    set(&db, &id, "step", json!(1));
    let first = db.graph(&id, None).unwrap().heads.remove(0);
    set(&db, &id, "step", json!(2));
    let unknown = format!("{id}_d_deadbeef_deadbeef");
    let mut with = db.get_at_heads(&id, &[&first, &unknown]).unwrap().unwrap();
    let mut without = db.get_at_heads(&id, &[&first]).unwrap().unwrap();
    assert_eq!((field(&with, "step"), with.heads()), (json!(1), without.heads()));
    assert!(db.get_at_heads(&id, &[]).unwrap().is_none());
    assert!(db.get_at_heads(&id, &[&unknown]).unwrap().is_none());
}

// ts: DocumentDagAnalysis › describes and materializes delete heads
#[test]
fn what_a_change_did() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let mut doc = new_doc(&db, json!({ "old": 1 }));
    let id = doc.id.clone();
    db.edit(&mut doc, |d| {
        d.set("status", "active")?;
        d.set("counter", 1)?;
        d.set("empty", json!([]))?;
        d.remove("old")?;
        d.add_attachment("status.txt", "text/plain", &[1u8, 2, 3][..]).map(|_| ())
    })
    .unwrap();
    let head = db.graph(&id, None).unwrap().heads.remove(0);
    let d = db.describe(&id, &head).unwrap().unwrap();
    for p in ["status", "counter", "empty", "old", "_attachments[].fileName", "_attachments[].mimeType"] {
        assert!(d.touched.iter().any(|t| t == p), "{p} in {:?}", d.touched);
    }
    assert!(d.operations > 5 && d.message.is_none() && d.entry.id == head);
    assert!(!d.touched.iter().any(|t| t == "_attachments" || t == "_attachments[]"));

    db.delete(&id).unwrap();
    let g = db.graph(&id, None).unwrap();
    assert_eq!((g.heads.len(), g.nodes.last().unwrap().deleted, g.nodes[1].deleted, g.branches[0].deleted), (1, true, false, true));
    assert!(db.get_at_heads(&id, &[&g.heads[0]]).unwrap().unwrap().deleted);
    db.undelete(&id).unwrap();
    let g = db.graph(&id, None).unwrap();
    let last = g.nodes.last().unwrap();
    assert_eq!((last.entry.entry_type.as_str(), last.deleted, g.branches[0].deleted), ("doc_undelete", false, false));
    assert!(db.describe(&id, "no-such-entry").unwrap().is_none());
    assert!(db.graph("no-such-document", None).unwrap().nodes.is_empty());
}

// ---- conflicts

// ts: DocumentConflictAnalysis › does not report conflicts for concurrent edits to different keys
#[test]
fn different_fields_do_not_conflict() {
    let t = two();
    let db = t.open_db("main").unwrap();
    let id = new_doc(&db, json!({ "n": 1 })).id.clone();
    apart(&db, &id, json!({ "title": "mine" }), json!({ "status": "theirs" }));
    let c = all(&db, &id);
    assert!(c.found.is_empty() && c.resolved.is_empty());
}

// ts: DocumentConflictAnalysis › reports conflict paths and value summaries for concurrent edits to the same key
// ts: DocumentConflictAnalysis › reports later writes as conflict resolutions in full reports
// ts: DocumentConflictAnalysis › supports early generator termination and AbortSignal cancellation
#[test]
fn the_same_field_conflicts_until_somebody_decides() {
    let t = two();
    let db = t.open_db("main").unwrap();
    let id = new_doc(&db, json!({})).id.clone();
    apart(&db, &id, json!({ "title": "mine", "a": 1 }), json!({ "title": "theirs", "a": 2 }));
    let c = all(&db, &id);
    assert_eq!((c.found.len(), c.resolved.len()), (2, 0));
    let title = on(&c, "title")[0];
    assert!(title.open);
    assert_eq!(title.sides[0].value, field(&db.get(&id).unwrap(), "title"));
    assert_eq!(sorted(title.sides.iter().map(|s| s.value.clone()).collect()), [json!("mine"), json!("theirs")]);
    let writers: Vec<String> = title.sides.iter().map(|s| s.entry_id.clone()).collect();
    let mut heads = db.graph(&id, None).unwrap().heads;
    assert!(heads.contains(&writers[0]) && heads.contains(&writers[1]) && writers[0] != writers[1]);
    heads.clear();
    assert_eq!(db.conflicts(&id, &Search { first_only: true, ..Default::default() }).unwrap().found.len(), 1);

    set(&db, &id, "title", json!("decided"));
    let c = all(&db, &id);
    assert!(!on(&c, "title")[0].open && on(&c, "a")[0].open);
    assert_eq!(c.resolved.iter().map(|r| r.path.to_string()).collect::<Vec<_>>(), ["title"]);
    assert_eq!(c.resolved[0].entry.id, db.graph(&id, None).unwrap().heads[0]);
}

// ts: DocumentConflictAnalysis › filters out already-seen conflicts when a checkpoint is provided
// ts: DocumentConflictAnalysis › can include unresolved conflicts that predate the checkpoint
// ts: DocumentConflictAnalysis › reports resolutions that happen after the checkpoint
// ts: DocumentConflictAnalysis › emits a final conflict scan checkpoint
#[test]
fn conflicts_since_the_last_look() {
    let t = two();
    let db = t.open_db("main").unwrap();
    let start = db.latest_change();
    let id = new_doc(&db, json!({})).id.clone();
    apart(&db, &id, json!({ "title": "mine" }), json!({ "title": "theirs" }));
    let since = Some(db.latest_change());
    assert!(since > Some(start));
    let look = |open| db.conflicts(&id, &Search { since, open, ..Default::default() }).unwrap();
    assert_eq!((look(false).found.len(), look(true).found.len()), (0, 1));
    set(&db, &id, "other", json!(1));
    assert_eq!((look(false).found.len(), look(true).found.len()), (0, 1));
    set(&db, &id, "title", json!("decided"));
    assert_eq!((look(false).found.len(), look(true).found.len(), look(false).resolved.len()), (0, 0, 1));
}

// ts: DocumentConflictAnalysis › uses receipt order for since filtering instead of only wall-clock time
#[test]
fn a_late_arrival_makes_a_new_conflict() {
    let t = two();
    let (db, theirs) = (t.open_db("main").unwrap(), t.open_db("theirs").unwrap());
    let id = new_doc(&db, json!({})).id.clone();
    pull(&theirs, &db);
    // Written first, but it arrives last.
    clock::fix(Some(1_700_000_000_000));
    theirs.edit_with(other(), &mut theirs.get(&id).unwrap(), |d| d.set("title", "theirs")).unwrap();
    clock::fix(None);
    set(&db, &id, "title", json!("mine"));
    let since = Some(db.latest_change());
    pull(&db, &theirs);
    let c = db.conflicts(&id, &Search { since, ..Default::default() }).unwrap();
    assert_eq!(c.found.len(), 1);
    assert_eq!(c.found[0].entry.created_at, 1_700_000_000_000);
}

// ts: DocumentConflictAnalysis › resolves the prior value at the merge base for a conflicted path
// ts: DocumentConflictAnalysis › coalesces multiple queries that share a merge base into a single materialization
// ts: DocumentConflictAnalysis › returns no-prior-value when the conflicted field did not exist before the conflict
// ts: DocumentConflictAnalysis › returns missing-entry when the conflict location's entry is not in the local store
// ts: DocumentConflictAnalysis › returns an empty array when no queries are supplied
#[test]
fn what_a_field_was_before() {
    let t = two();
    let db = t.open_db("main").unwrap();
    let id = new_doc(&db, json!({ "title": "old title", "status": "old" })).id.clone();
    apart(&db, &id, json!({ "title": "a", "status": "a", "new": 1 }), json!({ "title": "b", "status": "b", "new": 2 }));
    let c = all(&db, &id);
    let before = |p: &str| db.before_conflict(&id, on(&c, p)[0]).unwrap().unwrap();
    // One state serves all fields.
    let mut doc = before("title");
    assert_eq!((field(&doc, "title"), field(&doc, "status"), field(&doc, "new")), (json!("old title"), json!("old"), json!(null)));
    assert_eq!((doc.heads(), doc.heads().len()), (before("new").heads(), 1));
    let mut lost = on(&c, "title")[0].clone();
    lost.sides[0].entry_id = "no-such-entry".into();
    assert!(db.before_conflict(&id, &lost).unwrap().is_none());
    lost.sides.clear();
    assert!(db.before_conflict(&id, &lost).unwrap().is_none());
}

#[test]
fn conflicts_in_lists_keep_their_place() {
    let t = two();
    let db = t.open_db("main").unwrap();
    let id = new_doc(&db, json!({ "rows": [{ "n": 1 }, { "n": 2 }], "list": ["a", "b"] })).id.clone();
    let edit = |n: i64| {
        move |d: &mut Draft| {
            d.set(path!["rows", 1, "n"], n)?;
            d.set(path!["list", 1], n)
        }
    };
    both(&db, &id, edit(10), edit(20));
    let c = all(&db, &id);
    assert_eq!(c.found.iter().filter(|c| c.open).count(), 2);
    assert_eq!((on(&c, "rows.1.n").len(), on(&c, "list.1").len()), (1, 1));
    // They move, and one of them is deleted with its row.
    db.edit(&mut db.get(&id).unwrap(), |d| {
        d.insert("list", 0, "first")?;
        d.insert("rows", 0, json!({}))
    })
    .unwrap();
    assert_eq!(all(&db, &id).resolved.len(), 0);
    db.edit(&mut db.get(&id).unwrap(), |d| {
        d.splice("rows", 2, 1, vec![])?;
        d.set(path!["list", 2], "decided")
    })
    .unwrap();
    let mut resolved: Vec<String> = all(&db, &id).resolved.iter().map(|r| r.path.to_string()).collect();
    resolved.sort();
    assert_eq!(resolved, ["list.2", "rows.2.n"]);
}
#[test]
fn three_sides_and_new_objects() {
    let t = two();
    let db = t.open_db("main").unwrap();
    let id = new_doc(&db, json!({})).id.clone();
    let third = t.open_db("third").unwrap();
    pull(&third, &db);
    apart(&db, &id, json!({ "o": { "x": 1 } }), json!({ "o": { "x": 2 } }));
    set(&third, &id, "o", json!("three"));
    pull(&db, &third);
    let c = all(&db, &id);
    let o = on(&c, "o");
    // The third makes a new conflict of the first one.
    assert_eq!(o.iter().map(|c| (c.sides.len(), c.open)).collect::<Vec<_>>(), [(2, false), (3, true)]);
    assert_eq!(sorted(o[1].sides.iter().map(|s| s.value.clone()).collect()), [json!("three"), json!({ "x": 1 }), json!({ "x": 2 })]);
    assert!(c.resolved.is_empty());
}
