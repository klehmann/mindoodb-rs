//! Queries over a summary (`MindooQuery.test.ts`, `SummaryTableQuery.test.ts` and the
//! smaller suites around them).
mod common;
#[path = "common/crew.rs"]
mod crew;
#[path = "common/readers.rs"]
mod readers;
use common::*;
use crew::crew;
use mindoodb_core::collate::Collation;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::expr::{v, Expr};
use mindoodb_core::fulltext::TextConfig;
use mindoodb_core::query::{expr_from_json, without_sql, Filter, Query, QueryError, QueryOptions, QueryResult, SortBy, SortKey};
use mindoodb_core::summary::{sql, Coverage, Select, Summary, SummaryConfig, UpdateOptions};
use mindoodb_core::view::{Column, Order, Stats, View, ViewSource};
use mindoodb_core::{load, value, Tenant};
use readers::{add, sealed, to, values, PLAIN};
use serde_json::{json, Value};

fn config(v: Value) -> SummaryConfig {
    SummaryConfig::from_json(&v).unwrap()
}
fn create(db: &Db, v: Value) -> String {
    db.create_docs(&[NewDoc { values: values(v), ..Default::default() }]).unwrap().remove(0).id
}
fn create_all(db: &Db, docs: &[(String, Value)]) {
    let new: Vec<NewDoc> = docs.iter().map(|(id, v)| NewDoc { id: Some(id), values: values(v.clone()), ..Default::default() }).collect();
    db.create_docs(&new).unwrap();
}
/// Four documents, three of them tasks.
fn tasks(t: &Tenant) -> Db<'_> {
    let db = t.open_db("query-db").unwrap();
    for (kind, name, amount, owner) in
        [("task", "Alpha", 30, "alice"), ("task", "Beta", 10, "bob"), ("task", "Gamma", 20, "alice"), ("note", "Delta", 99, "carol")]
    {
        create(&db, json!({ "type": kind, "name": name, "amount": amount, "meta": { "owner": owner } }));
    }
    db
}
fn is_task() -> Expr {
    v::eq(v::field("type"), "task")
}
fn column(r: &QueryResult, name: &str) -> Vec<Value> {
    r.rows.iter().map(|r| r.fields[name].clone()).collect()
}
fn names(r: &QueryResult) -> Vec<String> {
    let mut n: Vec<String> = column(r, "name").iter().map(|v| v.as_str().unwrap().into()).collect();
    n.sort();
    n
}
fn ids(r: &QueryResult) -> Vec<String> {
    let mut n: Vec<String> = r.rows.iter().map(|r| r.doc_id.clone()).collect();
    n.sort();
    n
}
/// The message of a `QueryError`.
fn refused(r: anyhow::Result<QueryResult>) -> String {
    r.unwrap_err().downcast::<QueryError>().unwrap().message
}
const SCAN: QueryOptions = QueryOptions { full_scan: true, update: UpdateOptions { batch: 100, progress: None, until: None } };

// ts: MindooQuery › filters with an expression and reports total + coverage
// ts: MindooQuery › accepts a filter as formula source text
#[test]
fn documents_that_match() {
    let t = tenant();
    let db = tasks(&t);
    let r = db.query(&Query::of(is_task())).unwrap();
    assert_eq!((r.total, r.rows.len(), r.coverage), (3, 3, Coverage::Full));
    assert_eq!(names(&r), ["Alpha", "Beta", "Gamma"]);
    assert_eq!(db.query(&Query::of(r#"v.eq(v.field("type"), "task")"#)).unwrap().total, 3);
    assert_eq!(db.query(&Query::default()).unwrap().total, 4);
}

// ts: MindooQuery › compares numbers numerically in gt/gte/lt/lte filters
#[test]
fn numbers_compare_as_numbers() {
    let t = tenant();
    let db = tasks(&t);
    create(&db, json!({ "type": "task", "name": "Epsilon", "amount": 100, "meta": { "owner": "dan" } }));
    let found = |f: Filter| names(&db.query(&Query { filter: Some(f), ..Default::default() }).unwrap());
    let amount = || v::field("amount");
    assert_eq!(found(v::gt(amount(), 25).into()), ["Alpha", "Delta", "Epsilon"]);
    assert_eq!(found(v::gte(amount(), 99).into()), ["Delta", "Epsilon"]);
    assert_eq!(found(v::lt(amount(), 99).into()), ["Alpha", "Beta", "Gamma"]);
    assert_eq!(found(v::lte(amount(), 10).into()), ["Beta"]);
    assert_eq!(found(r#"v.gt(v.field("amount"), 25)"#.into()), ["Alpha", "Delta", "Epsilon"]);
}

// ts: MindooQuery › sorts by field keys in both directions
// ts: MindooQuery › sorts by expression keys
// ts: MindooQuery › pages with limit/offset while keeping the full total
#[test]
fn sorted_and_in_pages() {
    let t = tenant();
    let db = tasks(&t);
    let amounts = |by: SortKey| column(&db.query(&Query::of(is_task()).sorted([by])).unwrap(), "amount");
    assert_eq!(amounts(SortKey::up("amount")), [10, 20, 30]);
    assert_eq!(amounts(SortKey::down("amount")), [30, 20, 10]);
    assert_eq!(amounts(SortKey::by(v::sub(0, v::field("amount")))), [30, 20, 10]);
    let page = Query { offset: 1, ..Query::of(is_task()).sorted([SortKey::up("amount")]).limit(1) };
    let r = db.query(&page).unwrap();
    assert_eq!((r.total, column(&r, "amount")), (3, vec![json!(20)]));
}

// ts: MindooQuery › projects returned fields
// ts: MindooQuery › queries nested fields when explicitly included in the summary config
// ts: MindooQuery › exposes _lastModified on the summary path
#[test]
fn which_fields_come_back() {
    let t = tenant();
    let db = tasks(&t);
    let r = db.query(&Query::of(v::eq(v::field("name"), "Alpha")).fields(&["name", "missing"])).unwrap();
    assert_eq!((r.rows.len(), Value::Object(r.rows[0].fields.clone())), (1, json!({ "name": "Alpha" })));
    let newest = Query::of(v::gt(v::field("_lastModified"), 0)).sorted([SortKey::down("_lastModified")]).fields(&["name", "_lastModified"]);
    let r = db.query(&newest).unwrap();
    assert_eq!(r.total, 4);
    assert!(r.rows.iter().all(|r| r.fields["_lastModified"] == r.last_modified));
    db.summary_with(config(json!({ "include": ["meta.owner"] }))).unwrap();
    assert_eq!(db.query(&Query::of(v::eq(v::field("meta.owner"), "alice"))).unwrap().total, 2);
}

// ts: MindooQuery › rejects filters on fields outside the summary coverage
// ts: MindooQuery › does not cover ciphertext fields (encrypted-field convention)
// ts: MindooQuery › rejects attachment expressions when the projection is disabled
// ts: MindooQuery › rejects decrypt expressions without allowFullScan
// ts: MindooQuery › rejects view-tree operations with a clear error
#[test]
fn what_a_summary_cannot_answer() {
    let t = tenant();
    let db = tasks(&t);
    let why = |e: Expr| refused(db.query(&Query::of(e)));
    assert!(why(v::eq(v::field("notes_encrypted"), "x")).contains("notes_encrypted"));
    assert!(why(v::eq(v::decrypt("secret", None), "x")).contains("allowFullScan"));
    assert!(why(v::gt(v::child_count(), 0)).contains("view-tree"));
    assert!(why(v::in_folder("main", "x")).contains("folders()"));
    assert!(why(v::eq(v::parent("x"), 1)).contains("no parent document at the top level"));
    assert!(why(v::is_awaiting_witness()).contains("allowFullScan"));
    db.summary_with(config(json!({ "exclude": ["secret"], "includeAttachments": false, "idPrefixes": ["task"] }))).unwrap();
    assert_eq!(
        why(v::eq(v::field("secret"), "x")),
        "Field \"secret\" is not covered by the summary configuration \
         (check include/exclude in SummaryConfig, or re-run with allowFullScan: true)."
    );
    assert!(why(v::gt(v::attachment_count(), 0)).contains("_attachments"));
    assert!(refused(db.query(&Query::default().sorted([SortKey::up("secret")]))).contains("secret"));
    let all = Query { id_prefixes: vec!["note".into()], ..Default::default() };
    assert!(refused(db.query(&all)).contains("only covers documents with id prefix \"task\""));
}

// ts: MindooQuery › rejects formula source text that does not parse
// ts: MindooQuery › rejects an expression node the language does not define
#[test]
fn nonsense_is_an_error() {
    let t = tenant();
    let db = tasks(&t);
    assert!(refused(db.query(&Query::of(r#"v.eq(v.field("type")"#))).contains("formula source"));
    assert!(refused(db.query(&Query::of("not a formula"))).contains("formula source"));
    let typo = json!({ "kind": "feild", "path": "type" });
    let nested = json!({ "kind": "operation", "op": "eq", "args": [typo, { "kind": "literal", "value": "task" }] });
    for v in [typo, nested] {
        for e in [Filter::from_json(&v).unwrap_err(), expr_from_json(&v).unwrap_err()] {
            assert!(e.downcast::<QueryError>().unwrap().message.contains("feild"));
        }
    }
    assert_eq!(Filter::from_json(&json!("v.docId()")).unwrap(), "v.docId()".into());
}

// ts: MindooQuery › answers uncovered fields via allowFullScan (materialized documents)
// ts: MindooQuery › drops deleted documents from query results
#[test]
fn from_the_documents_themselves() {
    let t = tenant();
    let db = tasks(&t);
    db.summary_with(config(json!({ "exclude": ["secret"] }))).unwrap();
    let q = Query::of(v::eq(v::field("meta.owner"), "alice")).sorted([SortKey::up("name")]);
    let r = db.query_with(&q, &SCAN).unwrap();
    assert_eq!((r.coverage, r.total, column(&r, "name")), (Coverage::FullScan, 2, vec![json!("Alpha"), json!("Gamma")]));
    // Encrypted fields are readable there, and who witnessed is known.
    let mut doc = db.get(&r.rows[0].doc_id).unwrap();
    db.change(&mut doc, &[("pin_encrypted", json!(t.encrypt_field("1234", None).unwrap()))]).unwrap();
    let r = db.query_with(&Query::of(v::eq(v::decrypt("pin_encrypted", None), "1234")), &SCAN).unwrap();
    assert_eq!(r.doc_ids(), [&doc.id]);
    assert_eq!(db.query_with(&Query::of(v::is_witnessed()), &SCAN).unwrap().total, 0);
    let stop = QueryOptions { full_scan: true, update: UpdateOptions { batch: 1, progress: Some(&|p| p.processed < 2), until: None } };
    assert_eq!(refused(db.query_with(&q, &stop)), "Query cancelled by progress callback during full scan.");

    db.delete(&doc.id).unwrap();
    for o in [SCAN, QueryOptions::default()] {
        let r = db.query_with(&Query::of(is_task()), &o).unwrap();
        assert_eq!((r.total, names(&r)), (2, vec!["Beta".into(), "Gamma".into()]));
    }
}

// ts: MindooQuery › answers attachment expressions from the slim summary projection
#[test]
fn documents_with_files() {
    let t = tenant();
    let db = tasks(&t);
    let id = create(&db, json!({ "type": "task", "name": "WithFile", "amount": 1 }));
    db.edit(&mut db.get(&id).unwrap(), |d| d.add_attachment("spec.pdf", "application/pdf", &[1u8, 2, 3][..]).map(|_| ())).unwrap();
    let r = db.query(&Query::of(v::gt(v::attachment_count(), 0))).unwrap();
    assert_eq!((r.total, &r.rows[0].fields["name"]), (1, &json!("WithFile")));
    let a = &r.rows[0].fields["_attachments"][0];
    assert_eq!((&a["fileName"], &a["size"]), (&json!("spec.pdf"), &json!(3)));
}

// ---- paging behind a row

/// Few priorities, so that most rows are equal and the ids decide.
fn many(t: &Tenant) -> Db<'_> {
    let db = t.open_db("keyset-db").unwrap();
    let doc = |i: usize| {
        let kind = if i.is_multiple_of(5) { "note" } else { "task" };
        (format!("t_{:03}", (i * 37) % 95), json!({ "type": kind, "priority": i % 4, "title": format!("Task {i}") }))
    };
    create_all(&db, &(0..95).map(doc).collect::<Vec<_>>());
    db
}
fn all_pages(db: &Db, q: &Query, limit: usize, o: &QueryOptions) -> Vec<String> {
    let mut q = Query { limit: Some(limit), ..q.clone() };
    let mut out = vec![];
    loop {
        let page = db.query_with(&q, o).unwrap();
        assert!(page.rows.len() <= limit);
        out.extend(page.rows.into_iter().map(|r| r.doc_id));
        q.after = page.next_cursor;
        if q.after.is_none() {
            return out;
        }
    }
}

// ts: MindooQueryKeysetPaging › pages through the same rows as one unpaged query, ties included
// ts: MindooQueryKeysetPaging › orders a paged query without sortBy by document id
// ts: MindooQueryKeysetPaging › also pages full-scan queries
#[test]
fn pages_are_the_whole_in_pieces() {
    let t = tenant();
    let db = many(&t);
    let q = Query::of(is_task()).sorted([SortKey::down("priority")]);
    let full = db.query(&q).unwrap();
    assert_eq!((full.total, full.next_cursor.as_ref()), (76, None));
    for limit in [1, 7, 25, 76, 200] {
        assert_eq!(all_pages(&db, &q, limit, &QueryOptions::default()), full.doc_ids());
    }
    let all = all_pages(&db, &Query::default(), 10, &QueryOptions::default());
    assert_eq!(all, (0..95).map(|i| format!("t_{i:03}")).collect::<Vec<_>>());
    let q = Query::default().sorted([SortKey::up("priority"), SortKey::down("title")]);
    assert_eq!(all_pages(&db, &q, 30, &SCAN), db.query_with(&q, &SCAN).unwrap().doc_ids());
}

// ts: MindooQueryKeysetPaging › keeps total at the number of all matches and applies offset after the cursor
// ts: MindooQueryKeysetPaging › does not repeat rows when documents are added in front of the cursor
#[test]
fn a_page_goes_on_behind_a_row() {
    let t = tenant();
    let db = many(&t);
    let q = Query::default().sorted([SortKey::up("title")]);
    let full = db.query(&q).unwrap();
    let first = db.query(&q.clone().limit(10)).unwrap();
    let next = db.query(&Query { offset: 3, after: first.next_cursor, ..q.clone().limit(5) }).unwrap();
    assert_eq!((next.total, next.doc_ids()), (95, full.doc_ids()[13..18].to_vec()));

    let q = Query { filter: Some(v::eq(v::field("type"), "note").into()), ..q };
    let first = db.query(&q.clone().limit(5)).unwrap();
    create_all(&db, &[("t_new".into(), json!({ "type": "note", "priority": 0, "title": "AAA first" }))]);
    let second = db.query(&Query { after: first.next_cursor.clone(), ..q.limit(100) }).unwrap();
    assert!(second.doc_ids().iter().all(|id| !first.doc_ids().contains(id) && *id != "t_new"));
    assert_eq!(first.rows.len() + second.rows.len(), 19);
}

// ts: MindooQueryKeysetPaging › rejects a cursor of another sort order or a malformed one
#[test]
fn cursors_of_other_queries() {
    let t = tenant();
    let db = many(&t);
    let by = |f: &str| Query::default().sorted([SortKey::up(f)]).limit(5);
    let first = db.query(&by("title")).unwrap();
    assert!(refused(db.query(&Query { after: first.next_cursor, ..by("priority") })).contains("different sort order"));
    let garbage = Query { after: Some("garbage".into()), ..Query::default().limit(5) };
    assert!(refused(db.query(&garbage)).contains("not valid"));
}

// ---- with and without SQL

const TITLES: [&str; 17] = [
    "résumé",
    "Resume",
    "resume",
    "Straße",
    "Strasse",
    "zebra",
    "Zürich",
    "Zug",
    "a b",
    "a-b",
    "ab",
    "AB",
    "",
    "ñandú",
    "nandu",
    "日本",
    "😀 smile",
];
fn folder(i: usize) -> Option<Value> {
    let names = ["Inbox", "inbox", "Archiv", "Ärger", "ärger", "Zebra", "Äpfel", "Apfel", "", "Œuvre", "Müller", "Muller", "10", "9"];
    match i % 16 {
        14 => Some(Value::Null),
        15 => None,
        i => Some(names[i].into()),
    }
}
fn seed(i: usize) -> Value {
    let amounts = json!([0, -0.5, 1, 2, 2, 10, 100, 1e6, -42, 3.25, "100", "abc", "", null, true, false, [1, 2], "12.5"]);
    let mut v = json!({
        "type": (["note", "task", "mail"][i % 3]),
        "title": TITLES[(i * 5) % TITLES.len()],
        "flag": i.is_multiple_of(4),
        "when": value::timestamp(1_767_225_600_000 + (i as i64 * 31 % 340) * 86_400_000),
        "meta": { "owner": (["ann", "bob", "Åke"][i % 3]), "size": i }
    });
    if let Some(f) = folder(i * 7) {
        v["folder"] = f;
    }
    if i % 19 != 18 {
        v["amount"] = amounts[(i * 11) % 18].clone();
    }
    if i.is_multiple_of(9) {
        v["tags"] = json!(["x", "y"]);
    }
    v
}
fn doc_id(i: usize) -> String {
    format!("{}_{:03}", ["a", "b", "ab"][i % 3], (i * 37) % 1000)
}
fn seeded(t: &Tenant, count: usize) -> Db<'_> {
    let db = t.open_db("summary-sql").unwrap();
    db.summary_with(seeded_config()).unwrap();
    create_all(&db, &(0..count).map(|i| (doc_id(i), seed(i))).collect::<Vec<_>>());
    db
}
fn seeded_config() -> SummaryConfig {
    config(json!({ "include": ["meta.owner"], "indexes": [["folder", "amount"], "title", "amount", "when", "tags", ["meta"]] }))
}
fn queries() -> Vec<Query<'static>> {
    use SortKey as K;
    let f = v::field;
    let q = |filter: Expr, by: &[SortKey]| Query::of(filter).sorted(by);
    let sorted = |by: &[SortKey]| Query::default().sorted(by);
    vec![
        q(v::eq(f("folder"), "Inbox"), &[K::down("amount")]),
        q(is_task(), &[K::up("title")]),
        sorted(&[K::up("folder"), K::down("title")]),
        sorted(&[K::up("amount")]),
        sorted(&[K::down("_lastModified")]),
        sorted(&[K::up("when")]),
        sorted(&[K::up("tags")]),
        q(v::and([v::eq(f("type"), "mail"), v::neq(f("flag"), true)]), &[K::down("folder")]),
        q(v::or([v::eq(f("folder"), "Ärger"), v::eq(f("amount"), 2)]), &[K::up("title")]),
        q(v::not(v::eq(f("folder"), "Inbox")), &[K::up("folder")]),
        q(v::exists(f("folder")), &[K::up("folder")]),
        q(v::not_exists(f("tags")), &[K::up("amount")]),
        q(v::eq(f("amount"), Value::Null), &[]),
        q(v::gt(f("amount"), 2), &[K::up("amount")]),
        q(v::lte(f("amount"), 10), &[]),
        q(v::gte(f("title"), "r"), &[K::up("title")]),
        q(v::lt("m", f("folder")), &[K::up("folder")]),
        q(v::gt(f("_lastModified"), 0), &[K::up("type")]),
        q(v::eq(v::doc_id(), doc_id(5)), &[]),
        q(v::gte(v::doc_id(), "b"), &[K::up("title")]),
        q(v::eq(f("meta"), "x"), &[]),
        q(v::eq(f("meta.owner"), "bob"), &[K::up("meta.owner")]),
        q(v::contains(f("title"), "e"), &[K::up("title")]),
        Query { id_prefixes: vec!["ab".into()], ..sorted(&[K::up("title")]) },
        Query { id_prefixes: vec!["a".into(), "b".into()], ..q(v::eq(f("type"), "note"), &[K::down("amount")]) },
        q(v::eq(f("toString"), "x"), &[]),
        q(v::and::<Expr>([]), &[K::up("title")]),
        q(v::or::<Expr>([]), &[K::up("title")]),
        sorted(&[K::up("title")]).fields(&["title", "amount"]),
        sorted(&[SortKey { by: SortBy::Expr(v::lower(f("title"))), descending: true }]),
    ]
}
/// The same with and without SQL.
fn both(db: &Db, q: &Query) -> QueryResult {
    without_sql(true);
    let scan = db.query(q);
    without_sql(false);
    let (scan, sql) = (scan.unwrap(), db.query(q).unwrap());
    assert_eq!(sql, scan, "{q:?}");
    sql
}

// ts: SummaryTableQuery › answers every query like the in-memory scan, paged and unpaged
#[test]
fn sql_answers_like_the_evaluation() {
    let t = tenant();
    let db = seeded(&t, 240);
    for q in queries() {
        let full = both(&db, &q);
        for (limit, offset) in [(1, 0), (7, 0), (5, 3), (50, 0), (0, 0)] {
            let page = both(&db, &Query { offset, ..q.clone().limit(limit) });
            let end = (offset + limit).min(full.rows.len());
            assert_eq!((page.total, &page.rows[..]), (full.total, &full.rows[offset.min(end)..end]), "{q:?}");
        }
        let mut next = q.clone().limit(13);
        for _ in 0..6 {
            next.after = both(&db, &next).next_cursor;
            if next.after.is_none() {
                break;
            }
        }
    }
    // The filters do select something, and not everything.
    assert_eq!(both(&db, &queries()[0]).total, 15);
}

// ts: SummaryTableQuery › sees changes that were not flushed yet
// ts: SummaryTableQuery › answers like the scan while the rows are still only in the table
#[test]
fn queries_see_the_latest_changes() {
    let t = tenant();
    let db = seeded(&t, 60);
    let q = Query::of(v::eq(v::field("folder"), "Inbox")).sorted([SortKey::up("title")]).limit(20);
    both(&db, &q);
    db.change(&mut db.get(&doc_id(1)).unwrap(), &[("folder", json!("Inbox")), ("title", json!("AAA moved"))]).unwrap();
    db.delete(&doc_id(8)).unwrap();
    assert_eq!(both(&db, &q).rows[0].doc_id, doc_id(1));
    create_all(&db, &[("a_new".into(), json!({ "type": "task", "folder": "Inbox", "title": "fresh", "amount": 5 }))]);
    let all = both(&db, &Query::default().sorted([SortKey::up("title")]));
    assert_eq!((all.total, db.summary().unwrap().len().unwrap()), (60, 60));
    assert!(all.doc_ids().contains(&"a_new") && !all.doc_ids().contains(&doc_id(8).as_str()));
}

// ts: SummaryTableQuery › keeps the rows in the table and restores from it
// ts: SummaryTableQuery › moves a bucket snapshot into the table
#[test]
fn queries_after_a_restart() {
    let dir = Dir::new("query-file");
    let t = open_in(Some(dir.0.clone()));
    t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
    let db = seeded(&t, 50);
    db.change(&mut db.get(&doc_id(2)).unwrap(), &[("title", json!("changed"))]).unwrap();
    let q = Query::default().sorted([SortKey::up("title")]);
    let before = db.query(&q).unwrap();
    t.save_caches().unwrap();
    drop(t);
    let open = || open_in(Some(dir.0.clone()));
    let t = open();
    let db = t.open_db("summary-sql").unwrap();
    let read = db.store().payloads_read();
    db.summary_with(seeded_config()).unwrap();
    assert_eq!(db.query(&q).unwrap(), before);
    assert_eq!(db.store().payloads_read(), read, "nothing was read again");
    drop(t);
    // Without a file that this version understands everything is built again.
    std::fs::write(dir.0.join("summary-sql/summary.cache"), b"what an earlier version wrote").unwrap();
    let t = open();
    let db = t.open_db("summary-sql").unwrap();
    db.summary_with(seeded_config()).unwrap();
    assert_eq!(db.query(&q).unwrap(), before);
    t.save_caches().unwrap();
    assert!(std::fs::metadata(dir.0.join("summary-sql/summary.cache")).unwrap().len() > 1000);
}

// ts: SummaryTableQuery › creates and drops the declared indexes, and rewrites the sort keys when they change
// ts: SummaryTableQuery › rewrites the sort keys when the collation changes
#[test]
fn indexes_follow_the_configuration() {
    let t = tenant();
    let db = seeded(&t, 30);
    let s = db.summary().unwrap();
    s.update().unwrap();
    let c = s.config().unwrap();
    let inbox = sql::compile(&v::eq(v::field("folder"), "Inbox"), &c);
    let by_amount = [sql::SortColumn::of("amount", true, &c).unwrap()];
    let select = Select { order: Some(sql::order_by(&by_amount)), ..Default::default() };
    let plan = s.plan(&inbox, &select).unwrap().join(" | ");
    assert!(plan.contains("USING INDEX by_") && !plan.contains("SCAN"), "{plan}");
    let by_title = [sql::SortColumn::of("title", false, &c).unwrap()];
    let select = Select { order: Some(sql::order_by(&by_title)), ..Default::default() };
    let plan = s.plan(&sql::Condition::all(vec![]), &select).unwrap().join(" | ");
    assert!(plan.contains("USING INDEX by_order") && !plan.contains("TEMP B-TREE"), "{plan}");
    s.set_config(config(json!({ "include": ["meta.owner"], "indexes": ["title"] }))).unwrap();
    assert_eq!(s.coverage(), Coverage::Full, "indexes are no reason to read again");
    let plan = s.plan(&inbox, &Select::default()).unwrap().join(" | ");
    assert!(plan.contains("SCAN"), "{plan}");

    create_all(&db, &[("x_1".into(), json!({ "title": "Öl" })), ("x_2".into(), json!({ "title": "Zz" }))]);
    let q = Query { id_prefixes: vec!["x".into()], ..Query::default().sorted([SortKey::up("title")]) };
    assert_eq!(both(&db, &q).doc_ids(), ["x_1", "x_2"]);
    t.set_collation(Collation::of("sv"));
    assert_eq!(both(&db, &q).doc_ids(), ["x_2", "x_1"], "Ö is the last letter in Swedish");
}

// ---- field names in SQL

/// Ends the text and asks another table.
const READ: &str = "q' || char(34)) IS NULL AND CASE WHEN (SELECT count(*) FROM state) > 0 THEN json('x') ELSE 1 END OR ('";
/// Ends the statement and goes on with one of its own.
const DROP: &str = "n' || char(34)) ); DROP TABLE IF EXISTS row; CREATE TABLE IF NOT EXISTS pwned(x); --";

// ts: SummarySqlFieldNames › rejects names with quotes, backslashes, dots and control characters
// ts: SummarySqlFieldNames › never puts a rejected name into SQL text
// ts: SummarySqlFieldNames › leaves conditions on such fields to the evaluator
// ts: SummarySqlFieldNames › drops index declarations naming such fields
#[test]
fn names_that_cannot_be_in_sql() {
    use mindoodb_core::summary::is_indexable;
    for name in ["status", "Kunde_Name", "größe", "a b", "a-b"] {
        assert!(is_indexable(name), "{name}");
    }
    for name in ["", "Kunde's", "a\"b", "a\\b", "a.b", "a\0b", "a\nb", READ, DROP] {
        assert!(!is_indexable(name) && sql::path(name).is_err(), "{name:?}");
    }
    assert_eq!(sql::path("status").unwrap(), "'$.\"status\"'");
    let c = SummaryConfig::default().resolved();
    for name in ["Kunde's", READ] {
        let f = || v::field(name);
        for e in [
            v::eq(f(), "x"),
            v::eq(f(), 3),
            v::gt(f(), "x"),
            v::lt(f(), 5),
            v::exists(f()),
            v::not(v::eq(f(), true)),
            v::and([is_task(), v::eq(f(), "y")]),
        ] {
            let condition = sql::compile(&e, &c);
            assert!(!condition.sql.contains(name) && !condition.exact);
        }
        assert!(sql::Condition::joins(name, &[&json!("a")], &c).is_none());
        assert!(sql::SortColumn::of(name, false, &c).is_none());
    }
    let c = config(json!({ "indexes": ["Kunde's", DROP, ["name", "a'b"], "name"] })).resolved();
    assert_eq!(c.indexes, [vec!["type"], vec!["_lastModified"], vec!["name"]]);
}

// ts: SummarySqlFieldNames › answers queries on fields with a quote in JavaScript, with the right rows
// ts: SummarySqlFieldNames › does not run SQL from a crafted filter field name
// ts: SummarySqlFieldNames › does not run SQL from a crafted index name in the synced summary setup
#[test]
fn crafted_names_do_no_harm() {
    let t = tenant();
    let db = t.open_db("contacts").unwrap();
    db.set_summary_setup(Some(&config(json!({ "indexes": [DROP, "name"] })))).unwrap();
    create_all(
        &db,
        &[
            ("a".into(), json!({ "type": "contact", "name": "Ann", "Kunde's": "yes" })),
            ("b".into(), json!({ "type": "contact", "name": "Bob", "Kunde's": "no" })),
        ],
    );
    let by_name = |e: Expr| Query::of(e).sorted([SortKey::up("name")]);
    assert_eq!(db.query(&by_name(v::eq(v::field("Kunde's"), "yes"))).unwrap().doc_ids(), ["a"]);
    assert_eq!(db.query(&by_name(v::eq(v::field(READ), "x"))).unwrap().total, 0);
    assert_eq!(db.query(&by_name(v::eq(v::field("type"), "contact"))).unwrap().doc_ids(), ["a", "b"]);
}

// ---- documents that cannot be read

fn mails(db: &Db) -> Vec<String> {
    ids(&db.query(&Query::of(r#"v.eq(v.field("type"), v.string("mail"))"#).fields(&["n"]).limit(100)).unwrap())
}
fn group(db: &Db, id: &str, who: &[&Tenant]) {
    let new = NewDoc {
        id: Some(id),
        assume_unique_id: true,
        readers: Some(to(who)),
        values: values(json!({ "type": "group" })),
        ..Default::default()
    };
    db.create_docs(&[new]).unwrap();
}
fn mail(db: &Db, id: &str, group: &str) {
    let new = NewDoc {
        id: Some(id),
        assume_unique_id: true,
        group: Some(group),
        values: values(json!({ "type": "mail", "n": id })),
        ..Default::default()
    };
    db.create_docs(&[new]).unwrap();
}

// ts: UndecryptableDocumentQuery › queries the delegated account's documents and skips the other account's
// ts: UndecryptableDocumentQuery › lets the delegate query the shared account while the other account's group and deposit key stay closed
#[test]
fn only_what_the_reader_may_read() {
    let (f, all) = crew(&["ada", "hedy"]);
    let (ada, hedy) = (&all[0], &all[1]);
    let db = ada.open_db("mail").unwrap();
    group(&db, "group_own", &[ada]);
    group(&db, "group_shared", &[ada, hedy]);
    group(&db, "group_later", &[ada]);
    for i in 0..2 {
        for (id, of) in [("own", "group_own"), ("shared", "group_shared"), ("later", "group_later")] {
            mail(&db, &format!("{id}_{i}"), of);
        }
    }
    f.sync("mail");
    let theirs = hedy.open_db("mail").unwrap();
    assert_eq!(mails(&theirs), ["shared_0", "shared_1"]);
    assert_eq!(mails(&db).len(), 6);
    // Granted afterwards, with what was there before.
    add(&db, "group_later", &[hedy], &PLAIN);
    f.sync("mail");
    assert_eq!(mails(&theirs), ["later_0", "later_1", "shared_0", "shared_1"]);
    let all = theirs.query(&Query::default().fields(&["type"]).limit(100)).unwrap();
    assert_eq!(ids(&all), ["group_later", "group_shared", "later_0", "later_1", "shared_0", "shared_1"]);
    // Also for someone who looks for the first time now.
    let fresh = Summary::new(&theirs, None).unwrap();
    assert_eq!(fresh.query(&Query::default(), &UpdateOptions::default()).unwrap().total, 6);
}

// ts: UndecryptableDocumentQuery › drops out of queries, full-text and listings; the others stay queryable
// ts: DocumentLoadGuardQuery › keeps the other documents queryable on a replica that cannot load the big one
#[test]
fn one_bad_document_does_not_stop_a_query() {
    let t = tenant();
    let db = t.open_db("notes").unwrap();
    t.keys().create(T, "project", None).unwrap();
    let doc = |id: &'static str, key: Option<&'static str>, body: usize| NewDoc {
        id: Some(id),
        key_id: key,
        values: values(json!({ "type": "mail", "n": id, "body": value::text("x".repeat(body)) })),
        ..Default::default()
    };
    db.create_docs(&[doc("n_1", None, 1), doc("n_2", Some("project"), 1), doc("n_3", None, 1), doc("n_big", None, 200_000)]).unwrap();
    let other = second_device(&t);
    let theirs = other.open_db("notes").unwrap();
    pull(&theirs, &db);
    load::set_budget(Some(20 * 1024 * 1024)).unwrap();
    let found = mails(&theirs);
    let (big, small) = (theirs.get("n_big").map(|_| ()), theirs.get("n_3").unwrap().get("n").unwrap());
    load::set_budget(None).unwrap();
    assert_eq!(found, ["n_1", "n_3"]);
    assert!(big.unwrap_err().is::<load::TooLarge>());
    assert_eq!(small, Some(json!("n_3")));
    let hidden = theirs.summary().unwrap().unreadable().unwrap();
    assert_eq!(hidden.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["n_2", "n_big"]);
    assert!(!readers::seen(&theirs).contains(&"n_2".into()));
    assert_eq!(mails(&theirs), ["n_1", "n_3", "n_big"]);
}

/// The letters in a view from the summary, in one from documents, in a stored one, and
/// those found by their text.
struct Letters<'a>(Db<'a>, [View<'a>; 3]);
impl<'a> Letters<'a> {
    fn new(t: &'a Tenant) -> Self {
        let db = t.open_db("mbox").unwrap();
        db.fulltext_with(TextConfig::on()).unwrap();
        let build =
            |s: ViewSource<'a>| View::of([Column::sorted("subject", Order::Ascending)]).from(s.filter(v::eq(v::field("type"), "message")));
        let source = || ViewSource::from(&db);
        let stored = build(source()).stored(&t.views().unwrap(), "messages", "v1");
        let views = [build(source()), build(source().full_documents()), stored].map(|b| b.build().unwrap());
        Self(db, views)
    }
    fn seen(&mut self) -> [usize; 5] {
        let [a, b, c] = self.1.each_mut().map(|v| {
            v.update().unwrap();
            v.nav().documents_only().forward().filter(|e| e.as_ref().unwrap().values["subject"] == "From Ben").count()
        });
        let s = self.0.summary().unwrap();
        s.update().unwrap();
        [a, b, c, s.len().unwrap(), self.0.search("quarterly").unwrap().hits.len()]
    }
}
fn letter(from: &Tenant, to: &Tenant) {
    let fields = json!({ "type": "message", "subject": "From Ben", "body": "quarterly invoice" });
    sealed(&from.open_db("mbox").unwrap(), &[to], fields);
}
// ts: AuthorTrustSealedSummary › shows the document in the summary once its author becomes trusted
// ts: AuthorTrustSealedConsumers › keeps the document in every view and in the full-text index
#[test]
fn a_letter_of_someone_who_was_unknown() {
    let (mut f, all) = crew(&["anna"]);
    let anna = all[0].clone();
    let everyone = std::mem::take(&mut f.all);
    // Anna does not hear that Ben was registered.
    f.all = everyone.into_iter().filter(|t| !std::rc::Rc::ptr_eq(t, &anna)).collect();
    let ben = f.enrolled("ben", "desk");
    for db in ["directory", crew::UD] {
        pull(&ben.open_db(db).unwrap(), &anna.open_db(db).unwrap());
    }
    letter(&ben, &anna);
    let mut letters = Letters::new(&anna);
    pull(&letters.0, &ben.open_db("mbox").unwrap());
    assert_eq!(letters.seen(), [0; 5]);
    pull(&anna.open_db("directory").unwrap(), &f.host.open_db("directory").unwrap());
    assert_eq!(letters.seen(), [1; 5]);
    assert_eq!(Letters::new(&anna).seen(), [1; 5]);
}
// ts: AuthorTrustSealedConsumers › re-emits documents lost by the old heal once, when the checkpoint predates the fix
#[test]
fn a_letter_whose_key_comes_later() {
    let (mut f, all) = crew(&["anna", "ben"]);
    letter(&all[1], &all[0]);
    let phone = f.device(&all[0], "phone");
    f.sync_all();
    let mut letters = Letters::new(&phone);
    pull(&letters.0, &all[1].open_db("mbox").unwrap());
    // Everybody trusts Ben, but the phone cannot read what is for Anna yet.
    assert_eq!(letters.seen(), [0; 5]);
    let row = all[0].pending_user_key_devices().unwrap().remove(0);
    all[0].approve_device(&row.fingerprint).unwrap();
    f.sync(crew::UD);
    crew::settle(&phone);
    assert_eq!(letters.seen(), [1; 5]);
    assert_eq!(letters.1.each_mut().map(|v| v.update().unwrap()), [Stats::default(); 3]);
}

// ---- fields inside others

// ts: SummaryNestedCoverage › refuses a summary query over a nested path that is not included, instead of matching nothing
// ts: SummaryNestedCoverage › answers from the summary once the paths are included
// ts: SummaryNestedCoverage › knows the included paths on the first query of a fresh summary (setup document not read yet)
#[test]
fn nested_fields_have_to_be_included() {
    let t = tenant();
    let db = t.open_db("nested").unwrap();
    let crm = json!({ "title": "Budget", "folders": ["Customers\\Miller", "Finance"] });
    create(&db, json!({ "form": "sheet", "crm": crm }));
    let q = Query::of(v::exists(v::field("crm.title"))).fields(&["crm.title", "crm.folders"]);
    assert!(refused(db.query(&q)).contains("\"crm.title\" is not covered"));
    assert_eq!(db.query_with(&q, &SCAN).unwrap().total, 1);
    db.set_summary_setup(Some(&config(json!({ "include": ["crm.title", "crm.folders"] })))).unwrap();
    let want = json!({ "crm.title": "Budget", "crm.folders": crm["folders"] });
    let r = db.query(&q).unwrap();
    assert_eq!((r.total, Value::Object(r.rows[0].fields.clone())), (1, want));
    let fresh = Summary::new(&db, None).unwrap();
    assert_eq!(fresh.query(&q, &UpdateOptions::default()).unwrap().total, 1);
}
