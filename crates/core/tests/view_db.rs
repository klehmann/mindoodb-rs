//! Views of databases: what they read, when they are brought up to date, and what is
//! left of them after a restart.
mod common;
use common::*;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::draft::Part;
use mindoodb_core::expr::{v, Expr};
use mindoodb_core::query::{Query, QueryError, QueryOptions, SortKey};
use mindoodb_core::summary::{Progress, SummaryConfig, UpdateOptions};
use mindoodb_core::view::{Change, Column, DataSource, Order, Stats, TotalMode, View, ViewBuilder, ViewSource, Views};
use mindoodb_core::watch::Watch;
use mindoodb_core::{clock, value, Tenant};
use serde_json::{json, Map, Value};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::time::Duration;

fn values(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}
fn create(db: &Db, v: Value) -> String {
    db.create_docs(&[NewDoc { values: values(v), ..Default::default() }]).unwrap().remove(0).id
}
fn create_as(db: &Db, docs: &[(&str, Value)]) {
    let new: Vec<NewDoc> = docs.iter().map(|(id, v)| NewDoc { id: Some(id), values: values(v.clone()), ..Default::default() }).collect();
    db.create_docs(&new).unwrap();
}
fn change(db: &Db, id: &str, v: Value) {
    let v: Vec<(&str, Value)> = v.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    db.change(&mut db.get(id).unwrap(), &v).unwrap();
}
fn open_dir(dir: &Dir) -> Tenant {
    open_in(Some(PathBuf::from(&dir.0)))
}
fn new_in(dir: &Dir) -> Tenant {
    let t = open_dir(dir);
    t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
    t
}
fn name() -> Column {
    Column::sorted("name", Order::Ascending)
}
fn staff() -> [Column; 3] {
    [Column::category("dept"), name(), Column::total("salary", TotalMode::Sum)]
}
/// All entries: categories with their documents and totals.
fn listing(v: &View) -> Vec<String> {
    let mut n = v.nav();
    n.expand_all();
    let show = |e: std::sync::Arc<mindoodb_core::view::Entry>| match e.is_category {
        true => format!("[{}] {} {}", e.value.as_str().unwrap_or("-"), e.counts.descendant_documents, e.total("salary").unwrap_or(0.0)),
        false => format!("{} {}", e.text("name").unwrap_or_default(), e.place()),
    };
    let all = n.forward().map(|e| show(e.unwrap())).collect();
    all
}
fn source<'a>(db: &Db<'a>, full: bool) -> ViewSource<'a> {
    let s = ViewSource::from(db);
    if full {
        s.full_documents()
    } else {
        s
    }
}
fn column(v: &View, name: &str) -> Vec<Value> {
    let mut n = v.nav().documents_only();
    n.expand_all();
    let all = n.forward().map(|e| e.unwrap().values.get(name).cloned().unwrap_or(Value::Null)).collect();
    all
}
fn names(v: &View) -> Vec<String> {
    column(v, "name").iter().map(|n| n.as_str().unwrap_or("").to_string()).collect()
}
fn built<'a>(b: ViewBuilder<'a>) -> View<'a> {
    let mut v = b.build().unwrap();
    v.update().unwrap();
    v
}
fn refused<T>(r: anyhow::Result<T>) -> String {
    r.err().expect("an error").downcast::<QueryError>().expect("a query error").message
}
fn size(v: &View) -> u64 {
    v.root().unwrap().counts.descendant_documents
}

// ts: SqlViewFromDb › `match the in-memory view and resume after a restart (${useFullDocuments ? "documents" : "summary"})`
#[test]
fn goes_on_after_a_restart() {
    for full in [false, true] {
        let dir = Dir::new(&format!("view-restart-{full}"));
        let mut docs = vec![];
        {
            let t = new_in(&dir);
            let db = t.open_db("people").unwrap();
            let names = ["Ärger", "Bob", "Alice", "Zoë", "Müller", "Mueller", "Dora", "Emil"];
            for i in 0..40 {
                let dept = ["Sales", "Engineering", "Support"][i % 3];
                docs.push(create(&db, json!({ "name": format!("{} {i}", names[i % 8]), "dept": dept, "salary": 10 + i })));
            }
            let build = || View::of(staff()).from(source(&db, full));
            let mut kept = built(build().stored(&t.views().unwrap(), "people-view", ""));
            let mut memory = built(build());
            assert_eq!(listing(&kept), listing(&memory));
            assert_eq!(listing(&kept).len(), 43);
            change(&db, &docs[0], json!({ "name": "Aaron" }));
            change(&db, &docs[1], json!({ "dept": "Board" }));
            db.delete(&docs[2]).unwrap();
            assert_eq!(kept.update().unwrap(), Stats { added: 2, removed: 1 });
            memory.update().unwrap();
            assert_eq!(listing(&kept), listing(&memory));
            t.save_caches().unwrap();
            change(&db, &docs[3], json!({ "salary": 1000 }));
        }
        let t = open_dir(&dir);
        let db = t.open_db("people").unwrap();
        let build = || View::of(staff()).from(source(&db, full));
        let mut kept = build().stored(&t.views().unwrap(), "people-view", "").build().unwrap();
        assert_eq!(kept.update().unwrap().added, 1, "{full}");
        assert_eq!(listing(&kept), listing(&built(build())));
    }
}

// ts: SqlViewFromDb › are stored under an id and version, rebuilt when the version changes, and dropped
#[test]
fn has_a_version() {
    let t = tenant();
    let db = t.open_db("people").unwrap();
    (0..12).for_each(|i| drop(create(&db, json!({ "name": format!("Person {i}"), "dept": (["Sales", "Support"][i % 2]), "salary": i }))));
    let views = Views::in_memory().unwrap();
    let open = |version| {
        let mut v = View::of(staff()).from(&db).stored(&views, "people", version).build().unwrap();
        let added = v.update().unwrap().added;
        (added, listing(&v))
    };
    let (added, list) = open("v1");
    assert_eq!((added, list.len()), (12, 14));
    assert_eq!(open("v1"), (0, list.clone()));
    assert_eq!(open("v2"), (12, list.clone()));
    // Other columns are another version by themselves.
    let mut v = View::of([name()]).from(&db).stored(&views, "people", "v2").build().unwrap();
    assert_eq!(v.update().unwrap().added, 12);
    assert_eq!(views.ids().unwrap(), ["people"]);
    assert!(views.remove("people").unwrap() && !views.remove("people").unwrap());
    assert!(views.ids().unwrap().is_empty());
}

// ts: SqlViewFromDb › `build in batches, stop, and resume where they stopped (${kept})`
#[test]
fn stops_and_goes_on() {
    let t = tenant();
    let db = t.open_db("people").unwrap();
    let docs: Vec<_> =
        (0..300).map(|i| json!({ "name": format!("Person {i}"), "dept": (["Sales", "Support", "Board"][i % 3]), "salary": i })).collect();
    db.create_docs(&docs.into_iter().map(|d| NewDoc { values: values(d), ..Default::default() }).collect::<Vec<_>>()).unwrap();
    for kept in [false, true] {
        let views = Views::in_memory().unwrap();
        let open = || match kept {
            true => View::of(staff()).from(&db).stored(&views, "people", "").build().unwrap(),
            false => View::of(staff()).from(&db).build().unwrap(),
        };
        let mut view = open();
        let seen = RefCell::new(vec![]);
        let stop = |p: Progress| {
            if p.what == "view" {
                seen.borrow_mut().push((p.processed, p.total));
            }
            seen.borrow().len() < 2
        };
        let (stats, complete) = view.update_with(&UpdateOptions { batch: 50, progress: Some(&stop), until: None }).unwrap();
        assert_eq!((stats.added, complete), (100, false));
        assert_eq!(seen.take(), [(50, 300), (100, 300)]);
        if kept {
            view = open();
        }
        let last = Cell::new(0);
        let all = |p: Progress| {
            last.set(p.total);
            true
        };
        let (stats, complete) = view.update_with(&UpdateOptions { batch: 50, progress: Some(&all), until: None }).unwrap();
        assert_eq!((stats.added, complete, last.get()), (200, true, 200));
        assert_eq!(listing(&view), listing(&built(View::of(staff()).from(&db))));
        assert_eq!(listing(&view).len(), 303);
    }
}

fn deals() -> [Column; 3] {
    [Column::category("stage"), Column::sorted("name", Order::Ascending), Column::total("salary", TotalMode::Sum)]
}
// ts: DraftViews › copies the live view and keeps the copy exact through draft and live changes
// ts: DraftViews › builds from scratch when the live view has another version or none
#[test]
fn a_draft_has_its_own() {
    let t = tenant();
    let live = t.open_db("crm").unwrap();
    let docs: Vec<Value> = (0..60)
        .map(|i| json!({ "name": format!("Deal {i:02}"), "stage": (["lead", "proposal", "won"][i % 3]), "salary": 100 + i }))
        .collect();
    let ids: Vec<String> = docs.into_iter().map(|d| create(&live, d)).collect();
    let views = Views::in_memory().unwrap();
    let again = |db: &Db| listing(&built(View::of(deals()).from(db)));
    let mut live_view = built(View::of(deals()).from(&live).stored(&views, "deals", "v1"));

    let a = t.create_draft(Some("A")).unwrap();
    let in_a = a.open_db("crm").unwrap();
    change(&in_a, &ids[0], json!({ "stage": "won" }));
    change(&in_a, &ids[1], json!({ "stage": "negotiation" }));
    in_a.delete(&ids[2]).unwrap();
    create(&in_a, json!({ "name": "Deal new", "stage": "lead", "salary": 7 }));
    let mut in_draft = View::of(deals()).from(&in_a).stored(&views, "deals", "v1").for_draft(a.id()).build().unwrap();
    let stats = in_draft.update().unwrap();
    assert!(stats.added < 10, "{stats:?}");
    assert_eq!(listing(&in_draft), again(&in_a));
    assert_eq!(listing(&live_view), again(&live));
    assert_ne!(listing(&live_view), listing(&in_draft));

    // Changes to the live database reach the draft, too.
    change(&live, &ids[0], json!({ "name": "Deal 00 renamed live" }));
    change(&live, &ids[5], json!({ "stage": "lead" }));
    live_view.update().unwrap();
    in_draft.update().unwrap();
    assert_eq!(listing(&in_draft), again(&in_a));
    assert_eq!(listing(&live_view), again(&live));

    let b = t.create_draft(Some("B")).unwrap();
    let in_b = b.open_db("crm").unwrap();
    change(&in_b, &ids[3], json!({ "stage": "lost" }));
    let mut other = View::of(deals()).from(&in_b).stored(&views, "deals", "v1").for_draft(b.id()).build().unwrap();
    other.update().unwrap();
    assert_eq!(listing(&other), again(&in_b));
    change(&in_a, &ids[4], json!({ "salary": 99999 }));
    in_draft.update().unwrap();
    other.update().unwrap();
    assert_eq!(listing(&in_draft), again(&in_a));
    assert_eq!(listing(&other), again(&in_b));

    a.discard(Part::Docs("crm", &[&ids[1]])).unwrap();
    in_draft.update().unwrap();
    assert_eq!(listing(&in_draft), again(&in_a));
    let mut reopened = View::of(deals()).from(&in_a).stored(&views, "deals", "v1").for_draft(a.id()).build().unwrap();
    assert_eq!(reopened.update().unwrap(), Stats::default());
    assert_eq!(listing(&reopened), again(&in_a));

    a.commit(Part::All).unwrap();
    b.discard(Part::All).unwrap();
    let mut all = ["deals".to_string(), Views::draft_id("deals", a.id()), Views::draft_id("deals", b.id())];
    all.sort();
    let mut there = views.ids().unwrap();
    there.sort();
    assert_eq!(there, all);
    assert_eq!((views.remove_drafts(a.id()).unwrap(), views.remove_drafts(b.id()).unwrap()), (1, 1));
    assert_eq!(views.ids().unwrap(), ["deals"]);
    live_view.update().unwrap();
    assert_eq!(listing(&live_view), again(&live));

    // Without a live one to begin with.
    let c = t.create_draft(None).unwrap();
    let in_c = c.open_db("crm").unwrap();
    for (id, version) in [("missing", "v1"), ("deals", "v2")] {
        let mut v = View::of(deals()).from(&in_c).stored(&views, id, version).for_draft(c.id()).build().unwrap();
        assert_eq!(v.update().unwrap().added as u64, size(&v));
        assert_eq!(listing(&v), again(&in_c));
    }
}

// ts: ViewIndexingLifecycle › removes deleted documents and re-adds them after undelete
// ts: ViewIndexingLifecycle › uses the final alive state when delete and undelete occur before the next view update
// ts: ViewIndexingLifecycle › recomputes filter-dependent view membership from the restored body
// ts: SummaryDeltaViewJournal › does not scan the summary after the first run and stays correct
#[test]
fn follows_deletions() {
    let t = tenant();
    let db = t.open_db("employees").unwrap();
    let new = |name, dept| create(&db, json!({ "name": name, "dept": dept, "active": true }));
    let (_, bob, _) = (new("Alice", "Sales"), new("Bob", "Sales"), new("Charlie", "Engineering"));
    let columns = || [Column::category("dept"), name()];
    let mut all = built(View::of(columns()).from(&db));
    let mut active = built(View::of(columns()).from(ViewSource::from(&db).filter(v::eq(v::field("active"), true))));
    let mut code = built(View::of(columns()).from(ViewSource::from(&db).code(|d| d.get("active").unwrap() == Some(json!(true)))));
    let whole = ["Charlie", "Alice", "Bob"];
    let mut update = |expected: &[&str], stats: Stats| {
        for v in [&mut all, &mut active, &mut code] {
            assert_eq!(v.update().unwrap(), stats);
            assert_eq!(names(v), expected);
        }
    };
    update(&whole, Stats::default());
    db.delete(&bob).unwrap();
    update(&whole[..2], Stats { added: 0, removed: 1 });
    db.undelete(&bob).unwrap();
    update(&whole, Stats { added: 1, removed: 0 });
    // In between nobody looks.
    db.delete(&bob).unwrap();
    db.undelete(&bob).unwrap();
    update(&whole, Stats::default());
    change(&db, &bob, json!({ "active": false }));
    db.delete(&bob).unwrap();
    db.undelete(&bob).unwrap();
    all.update().unwrap();
    for v in [&mut active, &mut code] {
        assert_eq!(v.update().unwrap(), Stats { added: 0, removed: 1 });
        assert_eq!(names(v), whole[..2]);
    }
    assert_eq!(names(&all), whole);
}

// ts: virtual-view.spec › updates categories and sorting after document changes
#[test]
fn moves_documents() {
    let t = tenant();
    let db = t.open_db("employees").unwrap();
    let [alice, bob, _] =
        [("Alice", "Sales"), ("Bob", "Sales"), ("Charlie", "Engineering")].map(|(n, d)| create(&db, json!({ "name": n, "dept": d })));
    let mut v = built(View::of([Column::category("dept"), name()]).from(&db));
    assert_eq!(listing(&v), ["[Engineering] 1 0", "Charlie 1.1", "[Sales] 2 0", "Alice 2.1", "Bob 2.2"]);
    change(&db, &bob, json!({ "name": "Aaron", "dept": "Engineering" }));
    change(&db, &alice, json!({ "name": "Zoe" }));
    v.update().unwrap();
    assert_eq!(listing(&v), ["[Engineering] 2 0", "Aaron 1.1", "Charlie 1.2", "[Sales] 1 0", "Zoe 2.1"]);
}

const ROWS: [(&str, &str); 6] = [
    ("m_r1_202610_1", "r1 oct a"),
    ("m_r1_202610_2", "r1 oct b"),
    ("m_r1_202611_1", "r1 nov"),
    ("m_r2_202611_1", "r2 nov"),
    ("chunk_1", "chunk one"),
    ("chunk_2", "chunk two"),
];
fn seeded<'a>(t: &'a Tenant) -> Db<'a> {
    let db = t.open_db("prefixes").unwrap();
    create_as(&db, &ROWS.map(|(id, n)| (id, json!({ "name": n }))));
    db
}
fn scope(l: &[&str]) -> SummaryConfig {
    SummaryConfig::from_json(&json!({ "idPrefixes": l })).unwrap()
}

// ts: ViewIdPrefix › iterates and counts a list of prefixes
// ts: ViewIdPrefix › document views only scan the prefix
// ts: ViewIdPrefix › summary views filter by prefix and follow new documents
// ts: ViewIdPrefix › db.query and db.queryView honor idPrefix
// ts: ViewIdPrefix › drops restored rows outside a changed prefix filter
#[test]
fn only_some_ids() {
    let t = tenant();
    let db = seeded(&t);
    let some = ["m_r1_202611", "m_r2"];
    let mut ids: Vec<String> = db.changes_since(0).unwrap().with_prefixes(&some).map(|c| c.unwrap().doc_id).collect();
    ids.sort();
    assert_eq!(ids, ["m_r1_202611_1", "m_r2_202611_1"]);
    assert_eq!(db.changes_since(0).unwrap().with_prefixes(&some).len(), 2);
    let mut ids = db.doc_ids(&["chunk", "m_r2"]).unwrap();
    ids.sort();
    assert_eq!(ids, ["chunk_1", "chunk_2", "m_r2_202611_1"]);

    // It does not even have to look at a document outside.
    let looked = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let l = looked.clone();
    let source = ViewSource::from(&db).id_prefixes(&["m_r1"]).code(move |d| {
        l.lock().unwrap().push(d.id.clone());
        true
    });
    let v = built(View::of([name()]).from(source));
    assert_eq!(names(&v), ["r1 nov", "r1 oct a", "r1 oct b"]);
    assert!(looked.lock().unwrap().iter().all(|id| id.starts_with("m_r1_")));

    let source = || ViewSource::from(&db).id_prefixes(&["m_r1_202610", "m_r2"]);
    let mut v = built(View::of([name()]).from(source()));
    let origin = db.origin();
    assert!(!v.data_source(&origin).unwrap().unwrap().documents);
    assert_eq!(names(&v), ["r1 oct a", "r1 oct b", "r2 nov"]);
    create_as(&db, &[("m_r2_202612_1", json!({ "name": "r2 dec" })), ("m_r3_202612_1", json!({ "name": "r3 dec" }))]);
    assert_eq!(v.update().unwrap().added, 1);
    assert_eq!(names(&v), ["r1 oct a", "r1 oct b", "r2 dec", "r2 nov"]);

    let q = |l: &[&str]| Query {
        id_prefixes: l.iter().map(|p| p.to_string()).collect(),
        sort_by: vec![SortKey::up("name")],
        ..Default::default()
    };
    let ids = |q: &Query, o: &QueryOptions| db.query_with(q, o).unwrap().rows.into_iter().map(|r| r.doc_id).collect::<Vec<_>>();
    assert_eq!(ids(&q(&["chunk"]), &QueryOptions::default()), ["chunk_1", "chunk_2"]);
    assert_eq!(ids(&q(&["m_r1_202611"]), &QueryOptions { full_scan: true, ..Default::default() }), ["m_r1_202611_1"]);

    // The same stored view with other prefixes.
    let views = Views::in_memory().unwrap();
    for (l, expected) in [(["m_r2_202611"], ["r2 nov"].as_slice()), (["chunk"], ["chunk one", "chunk two"].as_slice())] {
        for full in [false, true] {
            let mut s = ViewSource::from(&db).id_prefixes(&l);
            s.full_documents = full;
            assert_eq!(names(&built(View::of([name()]).from(s).stored(&views, "v", ""))), expected);
        }
    }
}

// ts: ViewIdPrefix › only summarizes documents inside the scope and never loads the rest
// ts: ViewIdPrefix › routes queries and views by scope coverage
#[test]
fn a_summary_of_some_ids() {
    let t = tenant();
    let db = seeded(&t);
    db.set_summary_setup(Some(&scope(&["m"]))).unwrap();
    let s = db.summary().unwrap();
    s.update().unwrap();
    let mut ids: Vec<String> = s.entries().unwrap().into_iter().map(|e| e.doc_id).collect();
    ids.sort();
    assert_eq!(ids, ["m_r1_202610_1", "m_r1_202610_2", "m_r1_202611_1", "m_r2_202611_1"]);
    let q = |l: &[&str]| Query { id_prefixes: l.iter().map(|p| p.to_string()).collect(), ..Default::default() };
    assert_eq!(db.query(&q(&["m_r2"])).unwrap().rows[0].doc_id, "m_r2_202611_1");
    refused(db.query(&q(&[])));
    let why = refused(db.query(&q(&["chunk"])));
    assert!(why.contains("only covers documents with id prefix \"m\""), "{why}");
    assert_eq!(db.query_with(&q(&["chunk"]), &QueryOptions { full_scan: true, ..Default::default() }).unwrap().total, 2);

    let origin = db.origin();
    let of = |l: &[&str]| {
        let v = built(View::of([name()]).from(ViewSource::from(&db).id_prefixes(l)));
        (v.data_source(&origin).unwrap().unwrap(), names(&v).len())
    };
    assert_eq!(of(&["m_r1"]), (DataSource { documents: false, reasons: vec![] }, 3));
    let (outside, n) = of(&["chunk"]);
    assert_eq!((outside.documents, n), (true, 2));
    assert_eq!(outside.reasons, ["id prefix \"chunk\" is outside the summary scope (\"m\")"]);
    let (all, n) = of(&[]);
    assert!(all.documents && n == 6, "{n}");
    assert_eq!(all.reasons, ["the summary only covers id prefixes \"m\"; pass a matching idPrefix"]);
    refused(View::of([name()]).from(ViewSource::from(&db).id_prefixes(&["chunk"])).summary_only().build());
}

// ts: ViewIdPrefix › prunes on narrowing and backfills on widening
#[test]
fn the_scope_changes() {
    let t = tenant();
    let db = seeded(&t);
    let mut v = built(View::of([name()]).from(ViewSource::from(&db).id_prefixes(&["m_r1"])));
    let s = db.summary().unwrap();
    for (l, n) in [(None, 6), (Some(&["m_r1"][..]), 3), (Some(&["m_r1", "chunk"][..]), 5), (None, 6)] {
        db.set_summary_setup(l.map(scope).as_ref()).unwrap();
        s.update().unwrap();
        assert_eq!((s.len().unwrap(), s.coverage()), (n, mindoodb_core::summary::Coverage::Full));
        v.update().unwrap();
        assert_eq!(names(&v), ["r1 nov", "r1 oct a", "r1 oct b"]);
    }
}

// ts: VirtualViewUpdateProgress › counts remaining changes without iterating
// ts: VirtualViewUpdateProgress › reports batch progress with a total and a final report
// ts: VirtualViewUpdateProgress › stops after the current batch when onProgress returns false, then resumes
// ts: VirtualViewUpdateProgress › stops at the next batch boundary when the AbortSignal fires
// ts: VirtualViewUpdateProgress › resumes from a cursor restored via importCacheState
#[test]
fn tells_how_far_it_is() {
    let t = tenant();
    let db = t.open_db("progress").unwrap();
    let ids: Vec<String> = (0..25).map(|i| create(&db, json!({ "name": format!("doc-{i:03}"), "index": i }))).collect();
    assert_eq!(db.changes_since(0).unwrap().len(), 25);
    let third = db.changes_since(0).unwrap().nth(2).unwrap().unwrap().cursor;
    assert_eq!(db.changes_since(third).unwrap().len(), 22);

    for full in [false, true] {
        let mut s = ViewSource::from(&db).named("mine");
        s.full_documents = full;
        let views = Views::in_memory().unwrap();
        let open = || View::of([name()]).from(s.clone()).stored(&views, "v", "").build().unwrap();
        let told = RefCell::new(vec![]);
        let update = |v: &mut View, until: usize| {
            let note = |p: Progress| {
                if p.what == "view" {
                    assert_eq!(p.origin, "mine");
                    told.borrow_mut().push((p.processed, p.total));
                }
                p.what != "view" || p.processed < until
            };
            let (_, complete) = v.update_with(&UpdateOptions { batch: 10, progress: Some(&note), until: None }).unwrap();
            (told.take(), complete, size(v))
        };
        let mut v = open();
        assert_eq!(update(&mut v, 10), (vec![(10, 25)], false, 10));
        assert_eq!(update(&mut v, 10), (vec![(10, 15)], false, 20));
        // Someone else goes on.
        let mut v = open();
        assert_eq!(update(&mut v, 100), (vec![(5, 5)], true, 25));
        assert!(ids.iter().all(|id| v.entries_of(&mindoodb_core::view::EntryId::new("mine", id)).unwrap().len() == 1));
        views.remove("v").unwrap();
        assert_eq!(update(&mut open(), 100), (vec![(10, 25), (20, 25), (25, 25)], true, 25));
    }
}

fn employees(db: &Db) {
    for (d, n, s) in [("Engineering", "Alice", 100), ("Engineering", "Bob", 90), ("Sales", "Charlie", 80)] {
        create(db, json!({ "department": d, "name": n, "salary": s }));
    }
}

// ts: QueryView › builds a categorized, sorted view from summary entries
// ts: QueryView › filters entries with an expression
// ts: QueryView › evaluates declarative expression columns
// ts: QueryView › shows the document id in a column via docId()
// ts: QueryView › re-sorts dynamically over the same summary via resort()
// ts: QueryView › keeps up with document changes and deletions on update()
// ts: QueryView › guards against use after dispose()
#[test]
fn asks_with_a_view() {
    let t = tenant();
    let db = t.open_db("people").unwrap();
    employees(&db);
    let mut view = db.view([Column::category("department"), name()]).unwrap();
    assert_eq!((size(&view), names(&view)), (3, vec!["Alice".into(), "Bob".into(), "Charlie".to_string()]));
    let filtered = ViewSource::from(&db).filter(v::eq(v::field("department"), "Engineering"));
    assert_eq!(names(&built(View::of([name()]).from(filtered).summary_only())), ["Alice", "Bob"]);
    let double = Column::display("double").by(v::mul(v::field("salary"), 2));
    // A column can use those before it.
    let more = Column::display("more").by(v::add(v::value("double"), 1));
    let v2 = db.view([name(), double, more]).unwrap();
    assert_eq!(
        (column(&v2, "double"), column(&v2, "more")),
        (vec![json!(200), json!(180), json!(160)], vec![json!(201), json!(181), json!(161)])
    );

    create_as(&db, &[("person_dora", json!({ "department": "Sales", "name": "Dora", "salary": 70 }))]);
    let dora = ViewSource::from(&db).filter(v::eq(v::doc_id(), "person_dora"));
    let one = built(View::of([name(), Column::display("id").by(v::doc_id())]).from(dora));
    assert_eq!((names(&one), column(&one, "id")), (vec!["Dora".to_string()], vec![json!("person_dora")]));

    assert_eq!(view.update().unwrap(), Stats { added: 1, removed: 0 });
    let old = view.nav().documents_only();
    view.resort([Column::sorted("salary", Order::Descending)]).unwrap();
    assert_eq!(column(&view, "salary"), [json!(100), json!(90), json!(80), json!(70)]);
    db.delete("person_dora").unwrap();
    view.update().unwrap();
    assert_eq!(size(&view), 3);
    // Whoever still reads the old order can go on, also when the view is gone.
    drop(view);
    let mut old = old;
    old.expand_all();
    assert_eq!(old.forward().count(), 4);
}

// ts: QueryView › rejects JS valueFunction columns (summary views are declarative-only)
// ts: QueryView › rejects filters referencing uncovered fields
// ts: SummaryNestedCoverage › lets views fall back to documents for such paths
#[test]
fn needs_the_summary() {
    let t = tenant();
    let db = t.open_db("people").unwrap();
    employees(&db);
    let why = refused(db.view([Column::display("computed").code(|_, _, _| json!("x"))]));
    assert!(why.contains("column 'computed' uses a function"), "{why}");
    refused(View::of([name()]).summary_only().build());
    let decrypted = View::of([Column::display("x").by(v::decrypt("x_encrypted", None))]).from(&db).summary_only().build();
    assert!(refused(decrypted).contains("decrypt expressions"));
    db.set_summary_setup(Some(&SummaryConfig::from_json(&json!({ "exclude": ["salary"] })).unwrap())).unwrap();
    let paid = || ViewSource::from(&db).filter(v::gt(v::field("salary"), 85));
    let why = refused(View::of([name()]).from(paid()).summary_only().build());
    assert!(why.contains("field \"salary\" is not covered"), "{why}");
    let mut view = db.view([name()]).unwrap();
    refused(view.resort([Column::sorted("salary", Order::Ascending)]));
    // Nothing happened to the view then.
    assert_eq!(names(&view).len(), 3);
    // It is an answer from the documents if that is allowed.
    let v = built(View::of([name()]).from(paid()));
    assert_eq!(names(&v), ["Alice", "Bob"]);
    let nested = View::of([name()]).from(ViewSource::from(&db).filter(v::exists(v::field("crm.title")))).build().unwrap();
    let source = nested.data_source(&db.origin()).unwrap().unwrap();
    assert!(source.documents);
    assert_eq!(source.reasons, ["field \"crm.title\" is not covered by the summary configuration"]);
    assert_eq!(nested.data_source("other").unwrap(), None);
}

// ts: QueryView › combines two databases of the same tenant into one sorted view
// ts: QueryView › combines databases from DIFFERENT tenants
// ts: QueryView › applies per-source filters (overriding the shared filter)
// ts: QueryView › resorts across all sources and stays live-bound on every source db
// ts: QueryView › rejects duplicate origins when combining the same database twice
#[test]
fn shows_several_databases() {
    let t = tenant();
    let (a, b) = (t.open_db("a").unwrap(), t.open_db("b").unwrap());
    create(&a, json!({ "name": "Alice", "region": "EU", "salary": 100, "type": "task" }));
    create(&a, json!({ "name": "Dora", "region": "US", "salary": 150, "type": "note" }));
    create(&b, json!({ "name": "Bob", "region": "EU", "salary": 200, "type": "task" }));
    create(&b, json!({ "name": "Charlie", "region": "US", "salary": 250, "type": "note" }));
    let mut v = built(View::of([Column::category("region"), name()]).from(&a).from(&b));
    assert_eq!(names(&v), ["Alice", "Bob", "Charlie", "Dora"]);
    assert_eq!(v.origins(), [format!("{T}/a"), format!("{T}/b")]);
    let is = |s| v::eq(v::field("type"), s);
    let per = View::of([name()]).from(ViewSource::from(&a).filter(is("task"))).from(ViewSource::from(&b).filter(is("note")));
    assert_eq!(names(&built(per)), ["Alice", "Charlie"]);
    // Only one of them is asked.
    create(&a, json!({ "name": "Eve" }));
    create(&b, json!({ "name": "Frank" }));
    v.update_origin(&b.origin()).unwrap();
    assert_eq!(size(&v), 5);
    v.update().unwrap();
    assert_eq!(size(&v), 6);

    v.resort([Column::sorted("salary", Order::Descending)]).unwrap();
    // Those without a value come first, as they are last in the other direction.
    assert_eq!(column(&v, "salary")[2..], [json!(250), json!(200), json!(150), json!(100)]);
    v.watch_with(Watch::new());
    create(&b, json!({ "salary": 300 }));
    assert_eq!(v.next(Duration::from_secs(5)).unwrap(), Some(Stats { added: 1, removed: 0 }));
    assert_eq!(column(&v, "salary")[2], 300);

    let elsewhere = tenant();
    let c = elsewhere.open_db("c").unwrap();
    create(&c, json!({ "name": "Carl" }));
    assert!(names(&built(View::of([name()]).from(&a).from(&c))).contains(&"Carl".to_string()));

    let twice = || View::of([name()]).from(&a).from(&a);
    assert!(refused(twice().summary_only().build()).starts_with("Duplicate view source origin"));
    assert_eq!(why(twice().build().map(|_| ())), format!("Data provider with origin '{T}/a' already added"));
    let named = View::of([name()]).from(ViewSource::from(&a).named("left")).from(ViewSource::from(&a).named("right"));
    assert_eq!(size(&built(named.summary_only())), 6);
}

// ts: SummaryFirstViews › chooses the summary buffer for declarative view definitions
// ts: SummaryFirstViews › falls back to documents for JS valueFunction columns and JS filters
// ts: SummaryFirstViews › falls back to documents when a referenced field is not covered
// ts: SummaryFirstViews › serves attachment expressions from the summary only when the projection is enabled
// ts: SummaryFirstViews › honors useFullDocuments as an explicit override
// ts: SummaryFirstViews › buildAndUpdate uses the summary path by default and both paths agree
// ts: SummaryFirstViews › build() without buildAndUpdate() also resolves summary-first
// ts: SummaryFirstViews › still supports legacy JS filter functions through buildAndUpdate
#[test]
fn reads_documents_only_if_it_must() {
    let t = tenant();
    let db = t.open_db("people").unwrap();
    employees(&db);
    let ask = |columns: Vec<Column>, s: ViewSource<'_>| {
        let v = built(View::of(columns).from(ViewSource { db: db.clone(), ..s }));
        (v.data_source(&db.origin()).unwrap().unwrap(), names(&v))
    };
    let sales = || v::eq(v::field("department"), "Sales");
    let from = || ViewSource::from(&db);
    let (source, list) = ask(vec![name()], from().filter(sales()));
    assert_eq!((source, list), (DataSource { documents: false, reasons: vec![] }, vec!["Charlie".to_string()]));
    let (source, list) = ask(vec![name()], from().filter(sales()).full_documents());
    assert_eq!((source, list), (DataSource { documents: true, reasons: vec![] }, vec!["Charlie".to_string()]));
    let (source, list) = ask(vec![name()], from().code(|d| d.get("department").unwrap() == Some(json!("Sales"))));
    assert_eq!(list, ["Charlie"]);
    assert_eq!(source.reasons, ["the filter is a function that needs the materialized document"]);
    let upper = Column::display("upper").code(|d, before, origin| {
        assert!(before.contains_key("name") && origin.ends_with("/people"));
        json!(d.get("name").unwrap().unwrap().as_str().unwrap().to_uppercase())
    });
    let view = built(View::of([name(), upper]).from(&db));
    assert_eq!(column(&view, "upper"), [json!("ALICE"), json!("BOB"), json!("CHARLIE")]);
    let (source, _) = ask(vec![name()], from().all_fields());
    assert_eq!(source.reasons, ["includeAllDocumentFields copies whole documents into view entries"]);
    assert_eq!(column(&built(View::of([name()]).from(from().all_fields())), "salary"), [json!(100), json!(90), json!(80)]);

    let files = || vec![Column::display("files").by(v::attachment_count())];
    assert!(!ask(files(), from()).0.documents);
    db.set_summary_setup(Some(&SummaryConfig::from_json(&json!({ "includeAttachments": false })).unwrap())).unwrap();
    let (source, _) = ask(files(), from());
    assert!(source.reasons[0].contains("_attachments"), "{source:?}");
    let only_name = json!({ "autoInclude": false, "include": ["name"] });
    let mut view = built(View::of([Column::sorted("salary", Order::Descending)]).from(&db));
    db.set_summary_setup(Some(&SummaryConfig::from_json(&only_name).unwrap())).unwrap();
    let (source, _) = ask(vec![Column::sorted("salary", Order::Descending)], from());
    assert_eq!(source.reasons, ["field \"salary\" is not covered by the summary configuration"]);
    // A view from before changes over, too.
    view.update().unwrap();
    assert_eq!(column(&view, "salary"), [json!(100), json!(90), json!(80)]);
}

// ts: SummaryFirstViews › keeps an existing summary store current without explicit update()
// ts: SummaryFirstViews › activates the summary store when a dbsetup config appears
// ts: SummaryFirstViews › does not activate anything without a dbsetup config
// ts: SummaryFirstViews › can be disabled and re-enabled
#[test]
fn the_summary_is_filled_when_someone_asks() {
    let t = tenant();
    let db = t.open_db("people").unwrap();
    let s = db.summary().unwrap();
    create(&db, json!({ "name": "Alice" }));
    create(&db, json!({ "name": "Bob" }));
    assert_eq!(s.len().unwrap(), 0);
    assert_eq!(db.query(&Query::default()).unwrap().total, 2);
    assert_eq!(s.len().unwrap(), 2);
    db.set_summary_setup(Some(&scope(&["none"]))).unwrap();
    assert_eq!(db.query(&Query { id_prefixes: vec!["none".into()], ..Default::default() }).unwrap().total, 0);
    assert_eq!(s.len().unwrap(), 0);
}

// ts: SummaryDeltaViewJournal › returns only the entries written and removed after a position
// ts: SummaryDeltaViewJournal › re-evaluates entries re-extracted by a configuration backfill
#[test]
fn only_changes_are_read() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let [a, b, c] = ["a", "b", "c"].map(|s| create(&db, json!({ "subject": s })));
    let s = db.summary().unwrap();
    s.update().unwrap();
    let p1 = s.position();
    let none = s.changes_since(&p1).unwrap().unwrap();
    assert!(none.entries.is_empty() && none.removed.is_empty());
    change(&db, &b, json!({ "subject": "b2" }));
    change(&db, &b, json!({ "subject": "b3" }));
    db.delete(&c).unwrap();
    s.update().unwrap();
    let delta = s.changes_since(&p1).unwrap().unwrap();
    assert_eq!(delta.entries.iter().map(|e| (&e.doc_id, &e.fields["subject"])).collect::<Vec<_>>(), [(&b, &json!("b3"))]);
    assert_eq!(delta.removed, [c]);
    let mut other = p1.clone();
    other.generation = "other".into();
    assert!(s.changes_since(&other).unwrap().is_none());
    let p2 = s.position();
    s.remove(&a).unwrap();
    assert_eq!(s.changes_since(&p2).unwrap().unwrap().removed, [a]);
    s.reset().unwrap();
    assert!(s.changes_since(&p2).unwrap().is_none());

    let c = |l: &[&str]| SummaryConfig::from_json(&json!({ "autoInclude": false, "include": l })).unwrap();
    create(&db, json!({ "extra": "hidden" }));
    db.set_summary_setup(Some(&c(&["subject"]))).unwrap();
    s.update().unwrap();
    let position = s.position();
    db.set_summary_setup(Some(&c(&["subject", "extra"]))).unwrap();
    s.update().unwrap();
    let delta = s.changes_since(&position).unwrap().unwrap();
    assert!(delta.entries.iter().any(|e| e.fields.get("extra") == Some(&json!("hidden"))));
}

// ts: SummaryPositionRestart › reads nothing again without changes, however often it restarts
// ts: SummaryPositionRestart › works for an empty database
// ts: SummaryPositionRestart › shows every document after runs that ended before the summary was saved
// ts: SummaryDeltaViewJournal › never hands out a sequence number twice after restoring an older cache state
// ts: SummaryDeltaViewJournal › stops replaying at a missing segment and catches up through the providers
// ts: SummaryTableQuery › loads every row for a view after a restore
#[test]
fn starts_again_and_again() {
    let dir = Dir::new("view-restarts");
    drop(new_in(&dir));
    // What was written and what is in it then.
    let run = |save: bool, during: &[&dyn Fn(&Db)]| {
        let t = open_dir(&dir);
        let db = t.open_db("people").unwrap();
        let mut v = View::of([name()]).from(&db).stored(&t.views().unwrap(), "people", "v1").build().unwrap();
        let mut written = v.update().unwrap();
        for f in during {
            f(&db);
            written += v.update().unwrap();
        }
        if save {
            t.save_caches().unwrap();
        }
        (written.added + written.removed, names(&v))
    };
    let edit = |f: &dyn Fn(&Db)| {
        let t = open_dir(&dir);
        f(&t.open_db("people").unwrap());
    };
    for _ in 0..3 {
        assert_eq!(run(true, &[]), (0, vec![]));
    }
    let ids = RefCell::new(vec![]);
    edit(&|db| ids.borrow_mut().extend(["a", "b", "c", "d"].map(|n| create(db, json!({ "name": n })))));
    let ids = ids.take();
    let expect = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(run(true, &[]), (4, expect(&["a", "b", "c", "d"])));
    for _ in 0..5 {
        assert_eq!(run(true, &[]).0, 0);
    }
    edit(&|db| change(db, &ids[1], json!({ "name": "b2" })));
    assert_eq!(run(true, &[]), (1, expect(&["a", "b2", "c", "d"])));
    edit(&|db| db.delete(&ids[0]).unwrap());
    assert_eq!(run(true, &[]), (1, expect(&["b2", "c", "d"])));
    assert_eq!(run(true, &[]).0, 0);
    // A program that ended before it saved.
    let more: [&dyn Fn(&Db); 2] = [&|db| change(db, &ids[1], json!({ "name": "b3" })), &|db| change(db, &ids[1], json!({ "name": "b4" }))];
    run(false, &more);
    edit(&|db| drop(create(db, json!({ "name": "e" }))));
    assert_eq!(run(true, &[]).1, ["b4", "c", "d", "e"]);
    assert_eq!(run(true, &[]).0, 0);
    // An older summary, as after a loss of power, and a newer view.
    let summary = PathBuf::from(&dir.0).join("people/summary.cache");
    let before = std::fs::read(&summary).unwrap();
    run(true, &more);
    std::fs::write(&summary, &before).unwrap();
    assert_eq!(run(true, &[]).1, ["b4", "c", "d", "e"]);
    assert_eq!(run(true, &[]).0, 0);
    // A new summary, and only an older state of the view.
    let old = std::fs::read(PathBuf::from(&dir.0).join("views.cache")).unwrap();
    for n in ["b5", "b6"] {
        run(true, &[&|db: &Db| change(db, &ids[1], json!({ "name": n }))]);
    }
    std::fs::write(PathBuf::from(&dir.0).join("views.cache"), &old).unwrap();
    assert_eq!(run(true, &[]), (1, expect(&["b6", "c", "d", "e"])));
    // One that cannot be read is made again.
    std::fs::write(PathBuf::from(&dir.0).join("views.cache"), &old[..old.len() / 2]).unwrap();
    assert_eq!(run(true, &[]), (4, expect(&["b6", "c", "d", "e"])));
    // It must not tell what is in it.
    let kept = std::fs::read(PathBuf::from(&dir.0).join("views.cache")).unwrap();
    assert!(!kept.windows(6).any(|w| w == b"SQLite"));
    open_dir(&dir).wipe().unwrap();
    assert!(!PathBuf::from(&dir.0).join("views.cache").exists());
}

// ts: SummaryDeltaViewJournal › keeps the journal chains of several instances on one cache key apart
// ts: SummaryDeltaViewJournal › keeps unwritten changes after a failed journal write (e.g. disk full) and writes them later
// ts: SummaryDeltaViewJournal › appends journal segments, replays them on restore and compacts
#[test]
fn two_of_the_same_stored_view() {
    let dir = Dir::new("view-twice");
    let id;
    {
        let t = new_in(&dir);
        let db = t.open_db("main").unwrap();
        id = create(&db, json!({ "name": "m0" }));
        create(&db, json!({ "name": "m1" }));
        let open = || View::of([name()]).from(&db).stored(&t.views().unwrap(), "shared", "").build().unwrap();
        let (mut a, mut b) = (open(), open());
        assert_eq!((a.update().unwrap().added, b.update().unwrap().added), (2, 0));
        change(&db, &id, json!({ "name": "m0 changed" }));
        a.update().unwrap();
        // Both show the same rows.
        assert_eq!(names(&b), ["m0 changed", "m1"]);
        assert_eq!(b.update().unwrap(), Stats::default());
    }
    let t = open_dir(&dir);
    let db = t.open_db("main").unwrap();
    let mut v = View::of([name()]).from(&db).stored(&t.views().unwrap(), "shared", "").build().unwrap();
    assert_eq!(names(&v), ["m0 changed", "m1"]);
    assert_eq!(v.update().unwrap(), Stats::default());
}

/// Damage inside of the file is found when that part is read. All views in it are built again.
#[test]
fn a_damaged_file_is_built_again() {
    let dir = Dir::new("view-damaged");
    let path = PathBuf::from(&dir.0).join("views.cache");
    let docs: Vec<(String, Value)> =
        (0..600).map(|i| (format!("p_{i:03}"), json!({ "name": format!("{i:03}{}", "x".repeat(300)) }))).collect();
    let open = |t: &Tenant, id: &str, at: &dyn Fn(View)| {
        let db = t.open_db("main").unwrap();
        at(View::of([name()]).from(&db).stored(&t.views().unwrap(), id, "").build().unwrap());
    };
    {
        let t = new_in(&dir);
        create_as(&t.open_db("main").unwrap(), &docs.iter().map(|(id, v)| (id.as_str(), v.clone())).collect::<Vec<_>>());
        for id in ["one", "two"] {
            open(&t, id, &|mut v| assert_eq!(v.update().unwrap().added, 600));
        }
        t.save_caches().unwrap();
    }
    let mut bytes = std::fs::read(&path).unwrap();
    let from = bytes.len() / 2;
    bytes[from..].iter_mut().for_each(|b| *b ^= 1);
    std::fs::write(&path, bytes).unwrap();
    let t = open_dir(&dir);
    let whole = |v: &View| v.nav().children(None).unwrap().len();
    for id in ["one", "two"] {
        open(&t, id, &|mut v| {
            let _ = v.nav().children(None);
            v.update().unwrap();
            assert_eq!((size(&v), whole(&v)), (600, 600));
        });
    }
    // The first one is empty again if the damage was found in the second.
    open(&t, "one", &|mut v| {
        v.update().unwrap();
        assert_eq!(whole(&v), 600);
    });
}

// ts: SummaryDeltaViewJournal.bench › `incremental update and cache flush over ${N} documents`
// ts: SummaryTableViews › builds and updates without reading every row, and shows what a view in memory shows
#[test]
fn a_filter_reads_only_what_it_needs() {
    let t = tenant();
    let db = t.open_db("people").unwrap();
    let depts = ["Sales", "Engineering", "Support", "Board", ""];
    let docs: Vec<(String, Value)> = (0..1000usize)
        .map(|i| {
            (format!("p_{i:05}"), json!({ "name": format!("Name {}", (i * 7919) % 1000), "dept": depts[i % 5], "salary": (i * 37) % 100 }))
        })
        .collect();
    create_as(&db, &docs.iter().map(|(id, v)| (id.as_str(), v.clone())).collect::<Vec<_>>());
    let filter = || v::and([v::neq(v::field("dept"), "Board"), v::gte(v::field("salary"), 20)]);
    let mut views: Vec<View> = [None, Some(filter())]
        .map(|f: Option<Expr>| {
            let s = ViewSource::from(&db);
            View::of(staff()).from(match f {
                Some(f) => s.filter(f),
                None => s,
            })
        })
        .into_iter()
        .map(built)
        .collect();
    let started = std::time::Instant::now();
    change(&db, "p_00001", json!({ "dept": "Board" }));
    change(&db, "p_00002", json!({ "salary": 99 }));
    db.delete("p_00003").unwrap();
    create_as(&db, &[("p_new", json!({ "name": "Aaron", "dept": "Sales", "salary": 50 }))]);
    let processed = Cell::new(0);
    let note = |p: Progress| {
        processed.set(p.processed);
        true
    };
    for v in &mut views {
        assert!(v.update_with(&UpdateOptions { progress: Some(&note), ..Default::default() }).unwrap().1);
        assert_eq!(processed.get(), 3, "documents that changed");
    }
    println!("four changes in two views: {:?}", started.elapsed());
    // Of a new one only what matches is read, and it is the same.
    let again = View::of(staff()).from(ViewSource::from(&db).filter(filter())).build();
    let mut again = again.unwrap();
    again.update_with(&UpdateOptions { batch: 5000, progress: Some(&note), until: None }).unwrap();
    assert_eq!(processed.get() as u64, size(&again));
    assert!(size(&again) > 500 && listing(&again) == listing(&views[1]));
    let full = built(View::of(staff()).from(ViewSource::from(&db).filter(filter()).full_documents()));
    assert_eq!(listing(&full), listing(&again));
}

// ts: ReactiveSupport › updates a bound VirtualView automatically after local writes
// ts: ReactiveSupport › keeps ephemeral summary views live via bindTo
#[test]
fn stays_live() {
    let t = tenant();
    let db = t.open_db("live").unwrap();
    let full = built(View::of([name()]).from(ViewSource::from(&db).full_documents()));
    for mut view in [full, db.view([name()]).unwrap()] {
        let soon = Duration::from_millis(20);
        assert_eq!(view.next(soon).unwrap(), None);
        let id = create(&db, json!({ "name": "Alice" }));
        assert_eq!(view.next(Duration::from_secs(5)).unwrap(), Some(Stats { added: 1, removed: 0 }));
        assert_eq!(names(&view), ["Alice"]);
        db.delete(&id).unwrap();
        assert_eq!(view.next(Duration::from_secs(5)).unwrap(), Some(Stats { added: 0, removed: 1 }));
        assert_eq!(view.next(soon).unwrap(), None);
    }
}

// ts: AwaitingWitnessFlag › drives a VirtualView filtered on witness status (dropped, then re-admitted)
#[test]
fn shows_what_was_witnessed() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let code = View::of([name()]).from(ViewSource::from(&db).code(|d| !d.is_awaiting_witness()));
    let expression = View::of([name()]).from(ViewSource::from(&db).filter(v::not(v::is_awaiting_witness())));
    let mut views = [built(code), built(expression)];
    create(&db, json!({ "name": "Alice" }));
    for v in &mut views {
        v.update().unwrap();
        assert_eq!(size(v), 0);
        assert!(v.data_source(&db.origin()).unwrap().unwrap().documents);
    }
    stamp(&t, "main", mindoodb_core::now_ms());
    for v in &mut views {
        v.update().unwrap();
        assert_eq!(names(v), ["Alice"]);
    }
}

/// Encrypted fields, and what is not there any more.
#[test]
fn reads_what_the_summary_does_not_have() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let secret = t.encrypt_field("4711", None).unwrap();
    let id = create(&db, json!({ "name": "Alice", "pin_encrypted": secret, "at": value::timestamp(5) }));
    let mut v = built(View::of([name(), Column::display("pin").by(v::decrypt("pin_encrypted", None)), Column::display("at")]).from(&db));
    assert_eq!((column(&v, "pin"), column(&v, "at")), (vec![json!("4711")], vec![json!(value::iso(5))]));
    // Of documents with this key nothing is left.
    let key = v.entries_of(&mindoodb_core::view::EntryId::new(&db.origin(), &id)).unwrap()[0].key_id.clone().unwrap();
    assert_eq!(v.remove_key(&db.origin(), "other").unwrap(), 0);
    assert_eq!(v.remove_key(&db.origin(), &key).unwrap(), 1);
    assert_eq!(size(&v), 0);
    // All again.
    v.clear().unwrap();
    v.update().unwrap();
    assert_eq!(size(&v), 1);
    let mut free = View::of([name()]).build().unwrap();
    free.apply(&Change::of("x").add("1", json!({ "name": "free" }))).unwrap();
    assert_eq!(free.update().unwrap(), Stats::default());
    assert_eq!(names(&free), ["free"]);
}

// ts: TimeTravelSummaryCache › summary on a time-travel instance reflects the cutoff state and answers queries
// ts: TimeTravelSummaryCache › persistTimeTravelCache writes under a cutoff-scoped prefix and restores on re-open
// ts: TimeTravelSummaryCache › a time-travel open without the opt-in leaves no persisted records behind
// ts: TimeTravelSummaryCache › purgeTimeTravelCache removes exactly the cutoff's records
// ts: TimeTravelSummaryCache › listTimeTravelCacheDates enumerates the persisted cutoffs of a database
// ts: TimeTravelSummaryCache › activates a setup-document-configured summary at time-travel open
// ts: SqlRpc › keeps the summary of a persisted time-travel snapshot in the table, lists and purges it
#[test]
fn a_time_of_the_past() {
    let dir = Dir::new("view-past");
    let files = |t: &Tenant| t.kept_past("tt").unwrap();
    let ask = |db: &Db| {
        let q = Query { filter: Some(v::eq(v::field("type"), "task").into()), sort_by: vec![SortKey::up("amount")], ..Default::default() };
        let r = db.query(&q).unwrap();
        assert_eq!(r.coverage, mindoodb_core::summary::Coverage::Full);
        r.rows.iter().map(|r| (r.fields["name"].as_str().unwrap().to_string(), r.fields["amount"].as_i64().unwrap())).collect::<Vec<_>>()
    };
    let then = [("Alpha".to_string(), 1), ("Beta".to_string(), 2)];
    let start = 1_700_000_000_000;
    let cutoff = start + 3_600_000;
    let gone;
    {
        let t = new_in(&dir);
        let db = t.open_db("tt").unwrap();
        let task = |n: &str, a: i64| create(&db, json!({ "type": "task", "name": n, "amount": a, "secret": "x" }));
        clock::fix(Some(start));
        let a = task("Alpha", 1);
        gone = task("Beta", 2);
        db.set_summary_setup(Some(&SummaryConfig::from_json(&json!({ "exclude": ["secret"] })).unwrap())).unwrap();
        clock::fix(Some(cutoff + 1000));
        change(&db, &a, json!({ "amount": 100 }));
        task("Gamma", 3);
        clock::fix(None);
        let past = t.open_db_at("tt", cutoff).unwrap();
        assert_eq!(ask(&past), then);
        // As it was configured then.
        assert!(!past.summary().unwrap().get(&a).unwrap().unwrap().fields.contains_key("secret"));
        assert_eq!(names(&built(View::of([name()]).from(&past))), ["Alpha", "Beta"]);
        assert_eq!(ask(&db).iter().map(|r| r.1).collect::<Vec<_>>(), [2, 3, 100]);
        t.save_caches().unwrap();
        assert_eq!(files(&t), [] as [i64; 0]);

        for at in [cutoff, cutoff + 1] {
            assert_eq!(ask(&t.open_db_at_kept("tt", at).unwrap()), then);
        }
        t.save_caches().unwrap();
        assert_eq!((files(&t), t.kept_past("other-db").unwrap()), (vec![cutoff, cutoff + 1], vec![]));
        t.forget_past("tt", cutoff).unwrap();
        t.forget_past("tt", cutoff + 999).unwrap();
        t.save_caches().unwrap();
        assert_eq!(files(&t), [cutoff + 1]);
    }
    let t = open_dir(&dir);
    let past = t.open_db_at_kept("tt", cutoff + 1).unwrap();
    assert_eq!(past.summary().unwrap().len().unwrap(), 2, "from the file");
    assert_eq!(ask(&past), then);
    // Whatever is deleted for good is not kept there either.
    t.open_db("tt").unwrap().purge(&gone).unwrap();
    assert_eq!(files(&t), [] as [i64; 0]);
    assert!(why(t.kept_past("../x")).len() > 3);
}
