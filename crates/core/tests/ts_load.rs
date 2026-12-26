//! What a document costs in memory, and the limit on it. Counterpart of the TypeScript
//! suites DocumentLoadGuard and DocumentLoadGuardDb.
mod common;
use automerge::transaction::{CommitOptions, Transactable};
use automerge::{AutoCommit, ObjId, ObjType, ReadDoc, ScalarValue, ROOT};
use common::*;
use mindoodb_core::db::NewDoc;
use mindoodb_core::load::*;
use mindoodb_core::lock::{Mutex, MutexGuard};
use mindoodb_core::value;
use serde_json::json;

/// The limit is one for the whole process.
fn alone() -> (MutexGuard<'static, ()>, NoBudget) {
    static ONE: Mutex<()> = Mutex::new(());
    (ONE.lock().unwrap_or_else(|e| e.into_inner()), NoBudget)
}
struct NoBudget;
impl Drop for NoBudget {
    fn drop(&mut self) {
        set_budget(None).unwrap();
    }
}

type Step = Box<dyn Fn(&mut AutoCommit)>;
fn text(d: &mut AutoCommit, key: &str, value: &str) -> ObjId {
    let t = d.put_object(ROOT, key, ObjType::Text).unwrap();
    d.splice_text(&t, 0, 0, value).unwrap();
    t
}
fn changes(steps: Vec<Step>) -> (AutoCommit, Vec<Vec<u8>>) {
    let mut d = AutoCommit::new();
    for step in steps {
        step(&mut d);
        d.commit();
    }
    let all = d.get_changes(&[]).iter().map(|c| c.raw_bytes().to_vec()).collect();
    (d, all)
}
fn texts(n: usize, length: usize) -> Vec<Vec<u8>> {
    let step = |i: usize| Box::new(move |d: &mut AutoCommit| drop(text(d, &format!("p{i}"), &"x".repeat(length)))) as Step;
    changes((0..n).map(step).collect()).1
}
fn load(snapshot: Option<&[u8]>, changes: &[Vec<u8>]) -> Load {
    let mut l = Load::default();
    snapshot.into_iter().for_each(|s| l.snapshot(s));
    for c in changes {
        l.change(c);
    }
    l
}

// ts: DocumentLoadGuard › counts the operations of a change exactly, without loading it
#[test]
fn operations_of_a_change() {
    let (_, all) = changes(vec![
        Box::new(|d| {
            text(d, "title", "abc");
            d.put(ROOT, "status", "x".repeat(50_000)).unwrap();
            d.put(ROOT, "n", 1).unwrap();
        }),
        Box::new(|d| {
            let list = d.put_object(ROOT, "list", ObjType::List).unwrap();
            for (i, key) in ["a", "b"].into_iter().enumerate() {
                let o = d.insert_object(&list, i, ObjType::Map).unwrap();
                d.put(&o, key, "y").unwrap();
            }
            d.put(ROOT, "votes", ScalarValue::counter(0)).unwrap();
        }),
        Box::new(|d| {
            d.delete(ROOT, "n").unwrap();
            let (_, title) = d.get(ROOT, "title").unwrap().unwrap();
            d.splice_text(&title, 1, 1, "XYZ").unwrap();
        }),
        // Nothing at all, with a message.
        Box::new(|d| {
            d.empty_change(CommitOptions::default().with_message("hello").with_time(-5));
        }),
    ]);
    assert_eq!(all.len(), 4);
    for c in all {
        assert_eq!(count_ops(&c), Some(automerge::Change::from_bytes(c.clone()).unwrap().len() as u64));
    }
}

// ts: DocumentLoadGuard › counts the operations of a saved document
#[test]
fn operations_of_a_document() {
    let (mut d, _) = changes(vec![
        Box::new(|d| drop(text(d, "body", &"z".repeat(20_000)))),
        Box::new(|d| {
            let (_, t) = d.get(ROOT, "body").unwrap().unwrap();
            // The old text's operations stay.
            d.splice_text(&t, 0, 20_000, &"rewritten ".repeat(500)).unwrap();
        }),
    ]);
    assert_eq!(count_ops(&d.save()), Some(d.stats().num_ops));
}

// ts: DocumentLoadGuard › reads a saved document with thousands of mixed changes
#[test]
fn a_long_mixed_history() {
    let mut d = AutoCommit::new();
    let t = d.put_object(ROOT, "text", ObjType::Text).unwrap();
    let items = d.put_object(ROOT, "items", ObjType::List).unwrap();
    d.commit();
    for i in 0..3000i64 {
        match i % 3 {
            0 => d.splice_text(&t, 0, 0, "ab").unwrap(),
            1 => {
                let o = d.insert_object(&items, d.length(&items), ObjType::Map).unwrap();
                d.put(&o, "i", i).unwrap();
                d.put(&o, "s", format!("v{i}")).unwrap();
            }
            _ => d.put(ROOT, format!("k{}", i % 50), i).unwrap(),
        }
        d.commit();
    }
    assert_eq!(count_ops(&d.save()), Some(d.stats().num_ops));
}

// ts: DocumentLoadGuard › tells collaborative text from an atomic string of the same size
#[test]
fn text_and_strings() {
    let (_, atomic) = changes(vec![Box::new(|d| d.put(ROOT, "v", "t".repeat(100_000)).unwrap())]);
    assert_eq!((load(None, &texts(1, 100_000)).ops(), load(None, &atomic).ops()), (100_001, 1));
}

// ts: DocumentLoadGuard › weighs snapshot ops, the ops that stay and the largest step by their measured costs
#[test]
fn snapshot_and_changes() {
    let (mut d, _) = changes(vec![Box::new(|d| drop(text(d, "v", &"s".repeat(1000))))]);
    let l = load(Some(&d.save()), &texts(1, 2000));
    assert_eq!((l.ops(), l.largest_step_ops()), (1001 + 2001, 2001));
    assert_eq!(l.bytes(), Some(1001 * SNAPSHOT_OP + 2001 * KEPT_OP + KEPT_CHANGE + 2001 * STEP_OP + STEP_CHANGE));
}

// ts: DocumentLoadGuard › charges a long history by what stays, and only its most expensive step at the step rate
#[test]
fn many_changes() {
    let l = load(None, &texts(60, 9_999));
    assert_eq!((l.ops(), l.largest_step_ops()), (600_000, STEP_MAX_OPS));
    assert_eq!(l.bytes(), Some(600_000 * KEPT_OP + 60 * KEPT_CHANGE + STEP_MAX_OPS * STEP_OP + 50 * STEP_CHANGE));
}

// ts: DocumentLoadGuard › charges a single change above the step size as a step of its own
#[test]
fn one_huge_change() {
    let (_, all) = changes(vec![
        Box::new(|d| drop(text(d, "v", &"t".repeat(STEP_MAX_OPS as usize + 10_000)))),
        Box::new(|d| drop(text(d, "w", "small"))),
    ]);
    let mut l = Load::default();
    assert_eq!(all.iter().map(|c| l.change(c)).collect::<Vec<_>>(), [false, true]);
    assert_eq!(l.largest_step_ops(), STEP_MAX_OPS + 10_001);
}

// ts: DocumentLoadGuard › returns null for bytes it cannot read, so the guard does not block
#[test]
fn unreadable_bytes() {
    let _one = alone();
    set_budget(Some(1)).unwrap();
    for bytes in [vec![1, 2, 3], vec![0; 64]] {
        assert_eq!(count_ops(&bytes), None);
        let l = load(None, &[bytes]);
        assert!(l.bytes().is_none() && l.check("doc").is_ok());
    }
    // Neither cut off anywhere nor damaged does it do more than give up.
    let good = texts(1, 300).remove(0);
    for n in 0..good.len() {
        let _ = count_ops(&good[..n]);
        for b in [0, 0x7f, 0x80, 0xff] {
            let mut bad = good.clone();
            bad[n] = b;
            let _ = count_ops(&bad);
        }
    }
}

// ts: DocumentLoadGuard › throws DocumentTooLargeError above the budget and passes below it
#[test]
fn above_and_below_the_budget() {
    let _one = alone();
    let l = load(None, &texts(1, 10_000));
    assert!(budget().is_none() && l.check("doc1").is_ok());
    set_budget(Some(10_001 * (KEPT_OP + STEP_OP) + KEPT_CHANGE + STEP_CHANGE)).unwrap();
    assert!(l.check("doc1").is_ok());
    set_budget(Some(1024 * 1024)).unwrap();
    let e = l.check("doc1").unwrap_err();
    let e = e.downcast_ref::<TooLarge>().unwrap();
    assert_eq!((e.doc_id.as_str(), e.ops, e.budget), ("doc1", 10_001, 1024 * 1024));
    assert_eq!(e.to_string(), "Document doc1 is too large to load here: about 5 MB of Automerge memory for 10001 operations, budget 1 MB");
}

// ts: DocumentLoadGuard › rejects a budget that is not a positive number
#[test]
fn no_budget_of_nothing() {
    let _one = alone();
    assert!(why(set_budget(Some(0))).contains("must be a positive number"));
    assert!(budget().is_none());
}

// ts: DocumentLoadGuardDb › refuses a large text document and still loads an atomic one of the same size
#[test]
fn documents_beyond_the_budget() {
    let _one = alone();
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    let big = "x".repeat(200_000);
    let new =
        |value| db.create_doc(NewDoc { values: json!({ "body": value }).as_object().unwrap().clone(), ..Default::default() }).unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    db.edit(&mut doc, |d| d.set("body", value::text(&big))).unwrap();
    let atomic = new(json!(big)).id;
    set_budget(Some(20 * 1024 * 1024)).unwrap();
    let e = db.get(&doc.id).map(|_| ()).unwrap_err();
    assert_eq!(e.downcast_ref::<TooLarge>().unwrap().doc_id, doc.id);
    assert_eq!(db.get(&atomic).unwrap().get("body").unwrap(), Some(json!(big)));
    // Listing them reads none.
    assert_eq!(db.doc_ids(&[]).unwrap().len(), 2);
    set_budget(None).unwrap();
    assert_eq!(db.get(&doc.id).unwrap().get("body").unwrap(), Some(json!(big)));
}

/// What somebody elsewhere makes of the changes, and what they write on top.
fn elsewhere(changes: &[Vec<u8>]) -> AutoCommit {
    let mut am = AutoCommit::new();
    changes.iter().for_each(|c| _ = am.load_incremental(c).unwrap());
    am
}
fn delete_change(am: &AutoCommit, edit: impl FnOnce(&mut AutoCommit)) -> Vec<u8> {
    let mut am = am.clone().fork();
    am.put(ROOT, "_lastModified", ScalarValue::Timestamp(mindoodb_core::now_ms())).unwrap();
    edit(&mut am);
    am.commit();
    am.get_last_local_change().unwrap().raw_bytes().to_vec()
}

// ts: DocumentPayloads › reads the signed changes of a refused document and deletes it from a prepared change
// ts: DocumentPayloads › returns null for an unknown document
#[test]
fn deleted_without_reading_it() {
    let _one = alone();
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    let mut doc = db.create(None, &[("title", json!("big"))]).unwrap();
    db.edit(&mut doc, |d| d.set("body", value::text("y".repeat(200_000)))).unwrap();
    db.change(&mut doc, &[("title", json!("bigger"))]).unwrap();
    set_budget(Some(20 * 1024 * 1024)).unwrap();
    assert!(db.get(&doc.id).map(|_| ()).unwrap_err().is::<TooLarge>());
    let p = db.payloads(&doc.id).unwrap().unwrap();
    assert_eq!((p.changes.len(), p.key_id.as_str()), (3, "default"));
    assert!(p.load.ops() > 200_000);
    let mut am = elsewhere(&p.changes);
    let title = am.get(ROOT, "title").unwrap().unwrap().1;
    assert_eq!(am.text(title).unwrap(), "bigger");
    let mut heads: Vec<String> = am.get_heads().iter().map(ToString::to_string).collect();
    heads.sort();
    assert_eq!(heads, p.heads);
    let why = |change: Vec<u8>| db.delete_by(&doc.id, &change, None).unwrap_err().to_string();
    let more = why(delete_change(&am, |am| am.put(ROOT, "title", "x").unwrap()));
    assert!(more.contains("touches more"), "{more}");
    let stale = why(delete_change(&elsewhere(&p.changes[..2]), |_| ()));
    assert!(stale.contains("current heads"), "{stale}");
    db.delete_by(&doc.id, &delete_change(&am, |_| ()), None).unwrap();
    set_budget(None).unwrap();
    assert_eq!(db.get(&doc.id).map(|_| ()).unwrap_err().to_string(), format!("document {} is deleted", doc.id));
    assert!(db.doc_ids(&[]).unwrap().is_empty());
    // Once more changes nothing.
    db.delete_by(&doc.id, &delete_change(&am, |_| ()), None).unwrap();
    assert!(db.payloads("nope").unwrap().is_none());
}

/// More than one step, read piece by piece, is the same document.
#[test]
fn reading_in_steps() {
    let _one = alone();
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    for i in 0..3 {
        db.edit(&mut doc, |d| d.set(format!("t{i}").as_str(), value::text("x".repeat(260_000)))).unwrap();
    }
    assert_eq!(db.get(&doc.id).unwrap().to_json().unwrap(), doc.to_json().unwrap());
}

// ---- ApplyChangesInSlices

/// Changes that each replace the same text.
fn rewrites(size: usize, count: usize) -> (AutoCommit, AutoCommit, Vec<Vec<u8>>) {
    let mut base = AutoCommit::new();
    text(&mut base, "profile", "");
    base.commit();
    let mut d = base.fork();
    for i in 0..count {
        let (_, t) = d.get(ROOT, "profile").unwrap().unwrap();
        let new = char::from(b'a' + i as u8).to_string().repeat(size);
        d.splice_text(&t, 0, d.length(&t) as isize, &new).unwrap();
        d.put(ROOT, "updatedAt", (i + 1).to_string()).unwrap();
        d.commit();
    }
    let all = d.get_changes(&base.get_heads()).iter().map(|c| c.raw_bytes().to_vec()).collect();
    (base, d, all)
}
fn apply(mut to: AutoCommit, load: Load, changes: &[Vec<u8>]) -> AutoCommit {
    let mut steps = Steps::new(&mut to, load);
    changes.iter().for_each(|c| steps.add("doc", c).unwrap());
    steps.finish().unwrap();
    to
}
fn same(mut a: AutoCommit, mut b: AutoCommit) {
    assert_eq!(a.get_heads(), b.get_heads());
    let read = |d: &AutoCommit| d.text(d.get(ROOT, "profile").unwrap().unwrap().1).unwrap();
    assert_eq!(read(&a), read(&b));
}

// ts: ApplyChangesInSlices › bounds a slice by operations as well as by bytes
#[test]
fn steps_of_so_many_operations() {
    let _one = alone();
    let (base, d, all) = rewrites(1000, 12);
    let steps = |mut l: Load| 1 + all.iter().filter(|c| l.change(c)).count();
    assert_eq!(steps(Load::in_steps_of(2500, 64 << 20)), 12);
    assert_eq!(steps(Load::in_steps_of(100_000, 64 << 20)), 1);
    assert_eq!(steps(Load::in_steps_of(100_000, 1)), 12);
    same(apply(base, Load::in_steps_of(2500, 64 << 20), &all), d);
}

// ts: ApplyChangesInSlices › applies small batches in one go and gives the same document
#[test]
fn few_changes_at_once() {
    let _one = alone();
    let (base, d, all) = rewrites(100, 5);
    let mut l = Load::default();
    assert!(!all.iter().any(|c| l.change(c)));
    same(apply(base, Load::default(), &all), d);
}

// ts: ApplyChangesInSlices › converges when the changes arrive out of causal order across slices
#[test]
fn steps_in_the_wrong_order() {
    let _one = alone();
    let (base, d, mut all) = rewrites(1000, 12);
    all.reverse();
    same(apply(base, Load::in_steps_of(STEP_MAX_OPS, 2500), &all), d);
}
