//! Includes, figures about related documents, aggregation, queries across databases and
//! live queries.
mod common;
use common::*;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::expr::{v, Expr};
use mindoodb_core::query::{
    query_across, without_sql, Aggregate, AggregateResult, Include, Included, Join, Query, QueryError, QueryOptions, QueryResult, Related,
    Require, Row, Side, SortBy, SortKey, Source, Total, TotalOp, Totals,
};
use mindoodb_core::summary::{Coverage, SummaryConfig, UpdateOptions};
use mindoodb_core::watch::Watch;
use mindoodb_core::Tenant;
use serde_json::{json, Value};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

fn config(v: Value) -> SummaryConfig {
    SummaryConfig::from_json(&v).unwrap()
}
fn create_all(db: &Db, docs: &[(String, Value)]) {
    let values = |v: &Value| v.as_object().unwrap().clone();
    let new: Vec<NewDoc> = docs.iter().map(|(id, v)| NewDoc { id: Some(id), values: values(v), ..Default::default() }).collect();
    db.create_docs(&new).unwrap();
}
fn put(db: &Db, id: &str, v: Value) {
    create_all(db, &[(id.into(), v)]);
}
fn change(db: &Db, id: &str, name: &str, v: Value) {
    db.change(&mut db.get(id).unwrap(), &[(name, v)]).unwrap();
}
fn is(field: &str, v: &str) -> Expr {
    v::eq(v::field(field), v)
}
fn refused<T>(r: anyhow::Result<T>) -> String {
    r.err().unwrap().downcast::<QueryError>().unwrap().message
}
fn row<'r>(r: &'r QueryResult, id: &str) -> &'r Row {
    r.rows.iter().find(|r| r.doc_id == id).unwrap()
}
fn one<'r>(r: &'r Row, slot: &str) -> Option<&'r Row> {
    r.includes.as_ref().unwrap()[slot].one()
}
fn many<'r>(r: &'r Row, slot: &str) -> &'r [Row] {
    r.includes.as_ref().unwrap()[slot].many()
}
fn ids(rows: &[Row]) -> Vec<&str> {
    rows.iter().map(|r| r.doc_id.as_str()).collect()
}
fn column(rows: &[Row], field: &str) -> Vec<Value> {
    rows.iter().map(|r| r.fields[field].clone()).collect()
}

// ---- includes

struct Shop<'a> {
    invoices: Db<'a>,
    customers: Db<'a>,
    catalog: Db<'a>,
}
fn shop(t: &Tenant) -> Shop<'_> {
    let [invoices, customers, catalog] = ["invoices-db", "customers-db", "catalog-db"].map(|n| t.open_db(n).unwrap());
    for (id, total, customer) in [("inv_1", 120, "c_9"), ("inv_2", 50, "c_9"), ("inv_3", 70, "c_gone"), ("inv_4", 10, "c_8")] {
        put(&invoices, id, json!({ "type": "invoice", "total": total, "customerId": customer, "secret": "s" }));
    }
    for (id, invoice, amount, status, product) in
        [("line_a", "inv_1", 80, "open", "p_1"), ("line_b", "inv_1", 40, "draft", "p_2"), ("line_c", "inv_2", 50, "open", "p_1")]
    {
        put(&invoices, id, json!({ "type": "line", "invoiceId": invoice, "amount": amount, "status": status, "productId": product }));
    }
    put(&invoices, "ord_1", json!({ "type": "order", "memberIds": ["c_9", "c_8"] }));
    put(&customers, "c_9", json!({ "type": "customer", "name": "Acme", "active": true, "addressId": "a_1" }));
    put(&customers, "c_8", json!({ "type": "customer", "name": "Beta", "active": false }));
    put(&customers, "a_1", json!({ "type": "address", "city": "Berlin" }));
    put(&catalog, "p_1", json!({ "type": "product", "title": "Widget" }));
    put(&catalog, "p_2", json!({ "type": "product", "title": "Gadget" }));
    Shop { invoices, customers, catalog }
}
fn invoices<'a>() -> Query<'a> {
    Query::of(is("type", "invoice"))
}
fn of_invoice() -> Expr {
    v::eq(v::field("invoiceId"), v::parent_doc_id())
}
fn lines<'a>() -> Include<'a> {
    Include::many(of_invoice())
}
fn customer<'a>(s: &Shop<'a>) -> Include<'a> {
    Include { db: Some(s.customers.clone()), ..Include::one("customerId").fields(&["name"]) }
}

// ts: MindooQueryInclude › joins children of the same database via a v.parent() filter
// ts: MindooQueryInclude › accepts an include filter as formula source text
// ts: MindooQueryInclude › accepts the joinable filter shapes
#[test]
fn children_of_each_row() {
    let t = tenant();
    let s = shop(&t);
    let sorted =
        Include { sort_by: vec![SortKey::down("amount")], ..Include::many(v::and([is("type", "line"), of_invoice()])).fields(&["amount"]) };
    let r = s.invoices.query(&invoices().fields(&["total"]).with("lines", sorted)).unwrap();
    assert_eq!((r.total, r.coverage), (4, Coverage::Full));
    let first = many(row(&r, "inv_1"), "lines");
    assert_eq!((ids(first), column(first, "amount")), (vec!["line_a", "line_b"], vec![json!(80), json!(40)]));
    assert_eq!(first[0].fields.len(), 1);
    assert_eq!(ids(many(row(&r, "inv_2"), "lines")), ["line_c"]);
    assert_eq!(row(&r, "inv_4").includes.as_ref().unwrap()["lines"], Included::Many(vec![]));

    for (filter, want) in [
        (Include::many(r#"v.eq(v.field("invoiceId"), v.parentDocId())"#), vec!["line_a", "line_b"]),
        (Include::many(v::eq(v::parent_doc_id(), v::field("invoiceId"))), vec!["line_a", "line_b"]),
        (Include::many(v::and([of_invoice(), is("status", "open")])), vec!["line_a"]),
    ] {
        let r = s.invoices.query(&invoices().with("lines", filter)).unwrap();
        assert_eq!(ids(many(row(&r, "inv_1"), "lines")), want);
    }
}

// ts: MindooQueryInclude › joins a single related document from another database via localKey
// ts: MindooQueryInclude › joins on document ids through docId(), not a field path
// ts: MindooQueryInclude › joins on a field the root projection left out
// ts: MindooQueryInclude › embeds a shared related document once per parent
// ts: MindooQueryInclude › reports full coverage when every involved summary is current
#[test]
fn the_document_a_field_names() {
    let t = tenant();
    let s = shop(&t);
    let r = s.invoices.query(&invoices().fields(&["total"]).with("customer", customer(&s))).unwrap();
    let acme = one(row(&r, "inv_1"), "customer").unwrap();
    assert_eq!((acme.doc_id.as_str(), json!(acme.fields)), ("c_9", json!({ "name": "Acme" })));
    assert!(acme.last_modified > 0);
    assert_eq!(one(row(&r, "inv_3"), "customer"), None);
    assert_eq!(one(row(&r, "inv_2"), "customer"), Some(acme));
    assert_eq!(json!(row(&r, "inv_1").fields), json!({ "total": 120 }));
    assert_eq!(r.coverage, Coverage::Full);
    let explicit = Include { filter: Some(v::eq(v::doc_id(), v::parent("customerId")).into()), local_key: None, ..customer(&s) };
    assert_eq!(s.invoices.query(&invoices().fields(&["total"]).with("customer", explicit)).unwrap(), r);
    // An id is no field.
    assert_eq!(s.invoices.query(&Query::of(is("docId", "inv_1"))).unwrap().total, 0);
    assert_eq!(s.invoices.query(&Query::of(v::eq(v::doc_id(), "inv_1"))).unwrap().doc_ids(), ["inv_1"]);
}

// ts: MindooQueryInclude › sorts and filters related documents by their own id
// ts: MindooQueryInclude › applies sortBy and limit per parent, not across the result
// ts: MindooQueryInclude › hydrates only the paged rows and leaves total untouched
#[test]
fn order_and_limit_are_per_row() {
    let t = tenant();
    let s = shop(&t);
    let first = || Query::of(v::eq(v::doc_id(), "inv_1"));
    let by_id = Include { sort_by: vec![SortKey { by: SortBy::Expr(v::doc_id()), descending: true }], ..lines() };
    let r = s.invoices.query(&first().with("lines", by_id)).unwrap();
    assert_eq!(ids(many(&r.rows[0], "lines")), ["line_b", "line_a"]);
    let not_b = Include::many(v::and([of_invoice(), v::neq(v::doc_id(), "line_b")]));
    let r = s.invoices.query(&first().with("lines", not_b)).unwrap();
    assert_eq!(ids(many(&r.rows[0], "lines")), ["line_a"]);

    let cheapest = Include { sort_by: vec![SortKey::up("amount")], limit: Some(1), ..lines() };
    let r = s.invoices.query(&invoices().with("lines", cheapest)).unwrap();
    assert_eq!(column(many(row(&r, "inv_1"), "lines"), "amount"), [40]);
    assert_eq!(column(many(row(&r, "inv_2"), "lines"), "amount"), [50]);

    let r = s.invoices.query(&invoices().sorted([SortKey::down("total")]).limit(1).with("lines", lines())).unwrap();
    assert_eq!((r.total, r.doc_ids(), many(&r.rows[0], "lines").len()), (4, vec!["inv_1"], 2));
}

// ts: MindooQueryInclude › joins every element of an array localKey
// ts: MindooQueryInclude › narrows a localKey join with an additional filter
#[test]
fn lists_and_conditions() {
    let t = tenant();
    let s = shop(&t);
    let members = Include { many: true, local_key: Some("memberIds".into()), sort_by: vec![SortKey::up("name")], ..customer(&s) };
    let r = s.invoices.query(&Query::of(is("type", "order")).with("members", members)).unwrap();
    assert_eq!(column(many(&r.rows[0], "members"), "name"), ["Acme", "Beta"]);
    let active = Include { filter: Some(v::eq(v::field("active"), true).into()), ..customer(&s) };
    let r = s.invoices.query(&invoices().with("active", active)).unwrap();
    assert_eq!(one(row(&r, "inv_1"), "active").unwrap().fields["name"], "Acme");
    assert_eq!(one(row(&r, "inv_4"), "active"), None);
}

// ts: MindooQueryInclude › nests one-to-one lookups across databases
// ts: MindooQueryInclude › nests a one-lookup on another database below a many-lookup
// ts: MindooQueryInclude › accepts three nesting levels and rejects the fourth
#[test]
fn includes_in_includes() {
    let t = tenant();
    let s = shop(&t);
    let mut c = customer(&s);
    c.include.insert("address".into(), Include::one("addressId").fields(&["city"]));
    let r = s.invoices.query(&invoices().with("customer", c)).unwrap();
    let address = |id: &str| one(one(row(&r, id), "customer").unwrap(), "address").map(|a| a.fields["city"].clone());
    assert_eq!((address("inv_1"), address("inv_4")), (Some(json!("Berlin")), None));

    let product = |inner: Option<Include<'static>>| {
        let mut p = Include { db: Some(s.catalog.clone()), ..Include::one("productId") };
        p.include.extend(inner.map(|i| ("self".to_string(), i)));
        let mut l = Include { sort_by: vec![SortKey::down("amount")], ..lines() };
        l.include.insert("product".into(), p);
        invoices().with("lines", l)
    };
    let itself = || Include { many: false, ..Include::many(v::eq(v::doc_id(), v::parent_doc_id())).fields(&["title"]) };
    let r = s.invoices.query(&product(Some(itself()))).unwrap();
    let products: Vec<&Row> = many(row(&r, "inv_1"), "lines").iter().map(|l| one(l, "product").unwrap()).collect();
    assert_eq!([&products[0].fields["title"], &products[1].fields["title"]], ["Widget", "Gadget"]);
    assert_eq!(one(products[0], "self").unwrap().fields["title"], "Widget");
    let mut deeper = itself();
    deeper.include.insert("deeper".into(), itself());
    assert!(refused(s.invoices.query(&product(Some(deeper)))).contains("maximum of 3"));
}

// ts: MindooQueryInclude › leaves results of queries without include exactly as they were
// ts: MindooQueryInclude › allows slot names that collide with row properties
// ts: MindooQueryInclude › drops deleted children from the parent's list
// ts: MindooQueryInclude › joins a database of another tenant
#[test]
fn what_a_row_looks_like() {
    let t = tenant();
    let s = shop(&t);
    let r = json!(s.invoices.query(&invoices()).unwrap());
    let mut keys: Vec<&String> = r["rows"][0].as_object().unwrap().keys().collect();
    keys.sort();
    assert_eq!(keys, ["docId", "fields", "lastModified"]);
    let q = invoices().fields(&["total"]).with("fields", customer(&s)).with("docId", lines());
    let r = s.invoices.query(&q).unwrap();
    let first = row(&r, "inv_1");
    assert_eq!(json!(first.fields), json!({ "total": 120 }));
    assert_eq!((one(first, "fields").unwrap().fields["name"].as_str(), many(first, "docId").len()), (Some("Acme"), 2));
    let as_json = json!(first);
    assert_eq!((&as_json["includes"]["fields"]["docId"], &as_json["includes"]["docId"][0]["docId"]), (&json!("c_9"), &json!("line_a")));

    s.invoices.delete("line_b").unwrap();
    assert_eq!(ids(many(row(&s.invoices.query(&q).unwrap(), "inv_1"), "docId")), ["line_a"]);

    let other = tenant();
    let external = other.open_db("external-customers").unwrap();
    put(&external, "c_9", json!({ "type": "customer", "name": "External Acme" }));
    let r = s.invoices.query(&invoices().with("customer", Include { db: Some(external), ..customer(&s) })).unwrap();
    assert_eq!(one(row(&r, "inv_1"), "customer").unwrap().fields["name"], "External Acme");
}

// ts: MindooQueryInclude › propagates a rebuilding child summary to the root result
// ts: MindooQueryInclude › rejects a target database without a summary buffer
#[test]
fn a_database_that_is_not_ready() {
    let t = tenant();
    let s = shop(&t);
    s.invoices.summary().unwrap().update().unwrap();
    let q = invoices().with("customer", customer(&s));
    let stop = |p: mindoodb_core::summary::Progress| !p.origin.ends_with("customers-db");
    let o = QueryOptions { full_scan: false, update: UpdateOptions { batch: 1, progress: Some(&stop), until: None } };
    let r = s.invoices.query_with(&q, &o).unwrap();
    assert_eq!((r.coverage, one(row(&r, "inv_4"), "customer")), (Coverage::Rebuilding, None));
    assert_eq!(s.invoices.query(&q).unwrap().coverage, Coverage::Full);
    // Every database has a summary here. One that cannot be opened is an error, too: nothing
    // pretends that there is no customer.
    let named = json!({ "include": { "customer": { "db": "customers-db", "cardinality": "one", "localKey": "customerId" } } });
    assert!(Query::from_json(&named, &|name| anyhow::bail!("{name} is not here")).is_err());
}

// ts: MindooQueryInclude › rejects an include without a cardinality
// ts: MindooQueryInclude › rejects an include that relates to nothing
// ts: MindooQueryInclude › rejects an empty slot name
// ts: MindooQueryInclude › fails a "one" include that matches several documents
// ts: MindooQueryInclude › rejects sortBy and limit on a "one" include
// ts: MindooQueryInclude › rejects textScore sorting on an include
// ts: MindooQueryInclude › rejects sorting an include by a parent expression
// ts: MindooQueryInclude › rejects v.parent() outside an include filter
// ts: MindooQueryInclude › rejects an unknown expression node in an include filter
// ts: MindooQueryInclude › rejects combining allowFullScan with includes
#[test]
fn includes_that_make_no_sense() {
    let t = tenant();
    let s = shop(&t);
    let open = |name: &str| t.open_db(name);
    let from_json = |v: Value| Query::from_json(&json!({ "include": { "customer": v } }), &open);
    assert!(refused(from_json(json!({ "localKey": "customerId" }))).contains("cardinality"));
    let typo = json!({ "cardinality": "many", "filter": { "kind": "feild", "path": "invoiceId" } });
    assert!(refused(from_json(typo)).contains("feild"));
    let read = from_json(json!({ "db": "customers-db", "cardinality": "one", "localKey": "customerId", "fields": ["name"] })).unwrap();
    let r = s.invoices.query(&Query { filter: Some("v.docId() == 1".into()), ..read.clone() });
    assert!(refused(r).contains("formula source"));
    assert_eq!(one(row(&s.invoices.query(&read).unwrap(), "inv_1"), "customer").unwrap().fields["name"], "Acme");

    let why = |slot: &str, i: Include<'_>| {
        let i = Include { db: None, ..i };
        refused(s.invoices.query(&invoices().with(slot, i)))
    };
    let sorted = |k: SortKey, many: bool| Include { sort_by: vec![k], many, ..Include::one("customerId") };
    assert!(why("customer", Include::default()).contains("localKey or a filter"));
    assert!(why("  ", Include::one("customerId")).contains("must not be empty"));
    assert!(why("c", sorted(SortKey::up("name"), false)).contains("sortBy is meaningless"));
    assert!(why("c", Include { limit: Some(5), ..Include::one("customerId") }).contains("limit is meaningless"));
    assert!(why("c", sorted(SortKey { by: SortBy::TextScore, descending: true }, true)).contains("textScore"));
    assert!(why("c", sorted(SortKey::by(v::parent("total")), true)).contains("related documents only"));
    let several = why("line", Include { many: false, ..lines() });
    assert!(several.contains("\"line\"") && several.contains("inv_1"), "{several}");
    for q in [Query::of(v::eq(v::field("customerId"), v::parent_doc_id())), Query::default().sorted([SortKey::by(v::parent("total"))])] {
        assert!(refused(s.invoices.query(&q)).contains("v.parent()"));
    }
    let scan = QueryOptions { full_scan: true, ..Default::default() };
    assert!(refused(s.invoices.query_with(&invoices().with("c", customer(&s)), &scan)).contains("allowFullScan"));
}

// ts: MindooQueryInclude › rejects include filters that are not reducible to a join key
// ts: MindooQueryInclude › rejects combining localKey with a second parent condition
// ts: MindooQueryInclude › rejects include fields outside the child summary coverage
// ts: MindooQueryInclude › rejects parent fields outside the parent summary coverage
#[test]
fn includes_that_cannot_be_looked_up() {
    let t = tenant();
    let s = shop(&t);
    let same_customer = || v::eq(v::field("customerId"), v::parent("customerId"));
    for f in [
        v::gt(v::field("amount"), v::parent("total")),
        v::or([of_invoice(), same_customer()]),
        v::and([of_invoice(), same_customer()]),
        is("type", "line"),
    ] {
        assert!(refused(s.invoices.query(&invoices().with("lines", Include::many(f)))).contains("\"lines\""));
    }
    let two = Include { filter: Some(v::eq(v::field("name"), v::parent("customerName")).into()), ..customer(&s) };
    assert!(refused(s.invoices.query(&invoices().with("customer", two))).contains("localKey"));

    s.customers.summary_with(config(json!({ "exclude": ["active"] }))).unwrap();
    let active = Include { filter: Some(v::eq(v::field("active"), true).into()), ..customer(&s) };
    assert!(refused(s.invoices.query(&invoices().with("customer", active))).contains("\"active\""));
    s.invoices.summary_with(config(json!({ "exclude": ["secret"] }))).unwrap();
    let by_secret = Include::many(v::eq(v::field("invoiceId"), v::parent("secret")));
    assert!(refused(s.invoices.query(&invoices().with("lines", by_secret))).contains("parent field \"secret\""));
}

// ts: MindooQueryInclude › extracts the join key in both operand orders
// ts: MindooQueryInclude › extracts an id-to-id join from docId() and parentDocId()
// ts: MindooQueryInclude › keeps parent-free conditions as a residual predicate
// ts: MindooQueryInclude › flattens nested and nodes before looking for the join key
// ts: MindooQueryInclude › refuses everything that is not a single parent equality
#[test]
fn how_documents_are_related() {
    let field = |f: &str| Side::Field(f.into());
    let by_invoice = |filter| Ok(Join { child: field("invoiceId"), parent: Side::DocId, filter });
    assert_eq!(Join::of(&of_invoice()), by_invoice(None));
    assert_eq!(Join::of(&v::eq(v::parent_doc_id(), v::field("invoiceId"))), by_invoice(None));
    let by_id = Join { child: Side::DocId, parent: field("customerId"), filter: None };
    assert_eq!(Join::of(&v::eq(v::doc_id(), v::parent("customerId"))), Ok(by_id));
    let (open, line) = (|| is("status", "open"), || is("type", "line"));
    assert_eq!(Join::of(&v::and([open(), of_invoice(), line()])), by_invoice(Some(v::and([open(), line()]))));
    assert_eq!(Join::of(&v::and([v::and([of_invoice(), line()]), open()])), by_invoice(Some(v::and([line(), open()]))));

    let why = |e: Expr| Join::of(&e).unwrap_err();
    assert!(why(line()).contains("does not reference the parent"));
    assert!(why(v::and([of_invoice(), v::eq(v::field("c"), v::parent("c"))])).contains("2 separate conditions"));
    assert!(why(v::gt(v::field("amount"), v::parent("total"))).contains("not an equality"));
    assert!(why(v::or([of_invoice(), line()])).contains("not an equality"));
    assert!(why(v::eq(v::parent_doc_id(), v::parent("customerId"))).contains("One side must read the related document"));
}

// ---- live queries

const SOON: Duration = Duration::from_secs(5);
const NOT: Duration = Duration::from_millis(60);

// ts: MindooQueryInclude › re-fires for changes in every joined database
// ts: MindooQueryInclude › stays quiet for children outside the result and stops on unsubscribe
#[test]
fn live_queries_follow_every_database() {
    let t = tenant();
    let s = shop(&t);
    let mut live = s.invoices.query_live(invoices().with("customer", customer(&s)).with("lines", lines().fields(&["amount"])));
    let first = live.next(SOON).unwrap().unwrap();
    assert_eq!(one(row(first, "inv_1"), "customer").unwrap().fields["name"], "Acme");
    change(&s.invoices, "line_a", "amount", json!(95));
    let r = live.next(SOON).unwrap().unwrap();
    assert_eq!(column(many(row(r, "inv_1"), "lines"), "amount"), [95, 40]);
    change(&s.customers, "c_9", "name", json!("Acme Inc."));
    let r = live.next(SOON).unwrap().unwrap();
    assert_eq!(one(row(r, "inv_1"), "customer").unwrap().fields["name"], "Acme Inc.");

    let mut none = s.invoices.query_live(Query::of(is("type", "nothing")).with("lines", lines()));
    assert_eq!(none.next(SOON).unwrap().unwrap().total, 0);
    change(&s.invoices, "line_c", "amount", json!(55));
    assert!(none.next(NOT).unwrap().is_none());
}

// ts: ReactiveSupport › delivers the initial result and re-fires only on actual result changes
// ts: ReactiveSupport › stops after unsubscribe and supports forced refresh
// ts: ReactiveSupport › reports evaluation errors through onError
#[test]
fn live_queries_tell_only_what_changed() {
    let t = tenant();
    let db = t.open_db("live-db").unwrap();
    put(&db, "t_1", json!({ "type": "task", "name": "One" }));
    let mut live = db.query_live(Query::of(is("type", "task")).fields(&["name"]));
    assert_eq!(live.next(SOON).unwrap().unwrap().total, 1);
    assert!(live.next(NOT).unwrap().is_none());
    put(&db, "n_1", json!({ "type": "note", "name": "Other" }));
    assert!(live.next(NOT).unwrap().is_none(), "not in the result");
    put(&db, "t_2", json!({ "type": "task", "name": "Two" }));
    assert_eq!(live.next(SOON).unwrap().unwrap().total, 2);
    // Several changes in a row are one.
    (0..5).for_each(|i| change(&db, "t_1", "name", json!(format!("One {i}"))));
    assert_eq!(live.next(SOON).unwrap().unwrap().rows[0].fields["name"], "One 4");
    assert!(live.next(NOT).unwrap().is_none());
    let same = live.last().cloned();
    assert_eq!(live.refresh().unwrap(), same.as_ref().unwrap());

    // From another thread, while this one waits.
    let watch = Watch::new();
    watch.add(&db);
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(30));
            db.delete("t_2").unwrap();
        });
        assert_eq!(live.next(SOON).unwrap().unwrap().total, 1);
    });
    assert!(watch.take() && !watch.take());

    let mut wrong = db.query_live(Query::of(v::gt(v::child_count(), 0)));
    assert!(wrong.next(SOON).unwrap_err().is::<QueryError>());
    db.summary_with(config(json!({ "exclude": ["type"] }))).unwrap();
    change(&db, "t_1", "name", json!("x"));
    assert!(refused(live.next(SOON)).contains("\"type\""));
    db.summary_with(SummaryConfig::default()).unwrap();
    change(&db, "t_1", "name", json!("y"));
    assert_eq!(live.next(SOON).unwrap().unwrap().rows[0].fields["name"], "y");
}

// ts: ReactiveSupport › re-fires for a synced change that leaves lastModified as it was
#[test]
fn an_older_change_that_arrives_later_counts() {
    let t = tenant();
    let other = second_device(&t);
    let (db, theirs) = (t.open_db("live").unwrap(), other.open_db("live").unwrap());
    put(&db, "t_1", json!({ "type": "task", "a": 0, "b": 0 }));
    pull(&theirs, &db);
    let now = mindoodb_core::now_ms();
    mindoodb_core::clock::fix(Some(now + 1000));
    change(&theirs, "t_1", "a", json!(1));
    mindoodb_core::clock::fix(Some(now + 2000));
    change(&db, "t_1", "b", json!(1));
    let mut live = db.query_live(Query::default());
    let before = live.next(SOON).unwrap().unwrap().rows[0].clone();
    pull(&db, &theirs);
    let after = live.next(SOON).unwrap().unwrap().rows[0].clone();
    mindoodb_core::clock::fix(None);
    assert_eq!((before.last_modified, &before.fields["a"]), (after.last_modified, &json!(0)));
    assert_eq!((&after.fields["a"], &after.fields["b"]), (&json!(1), &json!(1)));
}

// ts: ReactiveSupport › notifies about local writes with docId, lastModified and cursor
// ts: ReactiveSupport › tags local writes with origin: "local"
// ts: ReactiveSupport › reports deletions with isDeleted: true
// ts: ReactiveSupport › coalesces changes made during a notification hold into one event
// ts: ReactiveSupport › stops notifying after unsubscribe
#[test]
fn changes_are_told() {
    let t = tenant();
    let db = t.open_db("reactive-db").unwrap();
    put(&db, "before", json!({}));
    let mut events = db.listen(Watch::new()).unwrap();
    assert_eq!(events.next(NOT).unwrap(), None);
    let doc = db.create(None, &[("name", json!("Alice"))]).unwrap();
    let e = events.next(SOON).unwrap().unwrap();
    let c = &e.changes[0];
    assert_eq!((e.changes.len(), &c.doc_id, c.deleted), (1, &doc.id, false));
    assert!(c.last_modified > 0 && e.cursor == db.latest_change() && e.own.contains(&doc.id));
    db.delete(&doc.id).unwrap();
    assert!(events.next(SOON).unwrap().unwrap().changes[0].deleted);

    // Nobody looked meanwhile.
    for id in ["d_1", "d_2", "d_3"] {
        put(&db, id, json!({}));
        change(&db, id, "n", json!(1));
    }
    let all = events.next(SOON).unwrap().unwrap();
    assert_eq!(all.changes.iter().map(|c| c.doc_id.as_str()).collect::<Vec<_>>(), ["d_1", "d_2", "d_3"]);
    assert_eq!(events.next(NOT).unwrap(), None);

    // Nobody is called any more after the listener is gone.
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let c = calls.clone();
    let counting = db
        .listen(Watch::with_waker(move || {
            c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }))
        .unwrap();
    put(&db, "d_4", json!({}));
    let before = calls.load(std::sync::atomic::Ordering::SeqCst);
    drop(counting);
    put(&db, "d_5", json!({}));
    assert_eq!((before, calls.load(std::sync::atomic::Ordering::SeqCst)), (1, 1));
}

// ts: ReactiveSupport › emits a single event for a whole sync ingest
// ts: ReactiveSupport › keeps origin: "local" for a change on a warm doc followed immediately by syncStoreChanges
#[test]
fn what_arrives_is_not_our_own() {
    let t = tenant();
    let other = second_device(&t);
    let (db, theirs) = (t.open_db("sync-db").unwrap(), other.open_db("sync-db").unwrap());
    let mut events = db.listen(Watch::new()).unwrap();
    (0..5).for_each(|i| put(&theirs, &format!("d_{i}"), json!({ "index": i })));
    pull(&db, &theirs);
    let e = events.next(SOON).unwrap().unwrap();
    assert_eq!((e.changes.len(), e.own.len()), (5, 0));
    assert_eq!(events.next(NOT).unwrap(), None);
    // Also if something arrives right after a change.
    change(&db, "d_0", "step", json!(2));
    put(&theirs, "d_9", json!({}));
    pull(&db, &theirs);
    let e = events.next(SOON).unwrap().unwrap();
    assert_eq!((e.changes.len(), e.own.into_iter().collect::<Vec<_>>()), (2, vec!["d_0".to_string()]));
}

// ts: ReactiveSupport › isolates listener exceptions from the write path and other listeners
#[test]
fn a_listener_cannot_break_writing() {
    let t = tenant();
    let db = t.open_db("reactive-db").unwrap();
    let _bad = db.listen(Watch::with_waker(|| panic!("listener boom"))).unwrap();
    let mut good = db.listen(Watch::new()).unwrap();
    put(&db, "d_1", json!({ "name": "still works" }));
    assert_eq!(good.next(SOON).unwrap().unwrap().changes.len(), 1);
    assert_eq!(db.get("d_1").unwrap().to_json().unwrap()["name"], "still works");
}

// ---- figures about related documents

const CUSTOMERS: usize = 240;
struct Invoice {
    id: String,
    customer: Value,
    status: &'static str,
    amount: Value,
}
fn all_invoices() -> Vec<Invoice> {
    let amounts = json!([100, 25.5, 7, "12", null, 300, 0, 42]);
    let mut out: Vec<Invoice> = vec![];
    let mut add = |customer: Value, status, amount| out.push(Invoice { id: format!("inv_{:04}", out.len()), customer, status, amount });
    let mut n = 0;
    for c in 0..CUSTOMERS {
        for _ in 0..c % 5 {
            add(json!(format!("c_{c:04}")), if (n + c) % 3 == 0 { "paid" } else { "open" }, amounts[n % 8].clone());
            n += 1;
        }
    }
    // Of nobody, of someone unknown, and a number is not the id of a customer.
    for customer in [Value::Null, json!("c_9999"), json!(3)] {
        add(customer, "open", json!(5));
    }
    out
}
#[derive(Default)]
struct Expected {
    count: usize,
    sum: Option<f64>,
    max: Option<f64>,
}
fn expected() -> BTreeMap<String, Expected> {
    let mut out: BTreeMap<String, Expected> = BTreeMap::new();
    for i in all_invoices().iter().filter(|i| i.status == "open") {
        let Some(c) = i.customer.as_str() else { continue };
        let e = out.entry(c.into()).or_default();
        e.count += 1;
        if let Some(n) = i.amount.as_f64() {
            e.sum = Some(e.sum.unwrap_or(0.0) + n);
            e.max = Some(e.max.map_or(n, |m| m.max(n)));
        }
    }
    out
}
fn office(t: &Tenant) -> (Db<'_>, Db<'_>) {
    let (customers, invoices) = (t.open_db("customers").unwrap(), t.open_db("invoices").unwrap());
    customers.summary_with(config(json!({ "indexes": ["type", "region"] }))).unwrap();
    invoices.summary_with(config(json!({ "indexes": ["customerId", "status"] }))).unwrap();
    let customer = |i: usize| {
        let region = ["Nord", "Süd", "West"][i % 3];
        (format!("c_{i:04}"), json!({ "type": "customer", "name": format!("Customer {i}"), "region": region }))
    };
    create_all(&customers, &(0..CUSTOMERS).map(customer).collect::<Vec<_>>());
    let invoice = |i: Invoice| {
        let mut v = json!({ "type": "invoice", "status": i.status });
        for (k, x) in [("customerId", i.customer), ("amount", i.amount)] {
            if !x.is_null() {
                v[k] = x;
            }
        }
        (i.id, v)
    };
    create_all(&invoices, &all_invoices().into_iter().map(invoice).collect::<Vec<_>>());
    (customers, invoices)
}
fn customers<'a>() -> Query<'a> {
    Query::of(is("type", "customer"))
}
fn open_invoices<'a>(db: &Db<'a>) -> Related<'a> {
    Related {
        db: Some(db.clone()),
        filter: Some(v::and([v::eq(v::field("customerId"), v::parent_doc_id()), is("status", "open")]).into()),
        totals: totals(&[("open", TotalOp::Sum, "amount"), ("largest", TotalOp::Max, "amount")]),
        ..Default::default()
    }
}
fn totals(all: &[(&str, TotalOp, &str)]) -> Totals {
    all.iter().map(|(name, op, field)| (name.to_string(), Total::of(*op, field))).collect()
}
/// The same with and without SQL.
fn both<'a>(db: &Db<'a>, q: &Query<'a>) -> QueryResult {
    without_sql(true);
    let scan = db.query(q);
    without_sql(false);
    let sql = db.query(q).unwrap();
    assert_eq!(sql, scan.unwrap());
    sql
}
fn by_total(total: Option<&str>, descending: bool) -> [SortKey; 1] {
    [SortKey { by: SortBy::Related { name: "invoices".into(), total: total.map(Into::into) }, descending }]
}

// ts: MindooQueryRelated › reports count and totals per row without leaving rows out
// ts: MindooQueryRelated › keeps rows with (require: some) and without (require: none) related documents
#[test]
fn figures_for_each_row() {
    let t = tenant();
    let (db, invoices) = office(&t);
    let expected = expected();
    let r = both(&db, &customers().relating("invoices", open_invoices(&invoices)).fields(&["name"]));
    assert_eq!(r.total, CUSTOMERS);
    for row in &r.rows {
        let e = expected.get(&row.doc_id);
        let f = &row.related.as_ref().unwrap()["invoices"];
        let got = (f.count, f.totals["open"].as_f64(), f.totals["largest"].as_f64());
        assert_eq!(got, e.map_or((0, None, None), |e| (e.count, e.sum, e.max)), "{}", row.doc_id);
    }
    let some = Related { require: Some(Require::Some), ..open_invoices(&invoices) };
    let with: Vec<&String> = expected.keys().filter(|id| *id != "c_9999").collect();
    assert_eq!(both(&db, &customers().relating("invoices", some)).doc_ids(), with);
    let none = Related { require: Some(Require::None), totals: Totals::new(), ..open_invoices(&invoices) };
    let r = both(&db, &Query::of(is("region", "Nord")).relating("invoices", none));
    let without: Vec<String> = (0..CUSTOMERS).step_by(3).map(|i| format!("c_{i:04}")).filter(|id| !expected.contains_key(id)).collect();
    assert_eq!(r.doc_ids(), without);
    assert!(r.rows.iter().all(|r| r.related.as_ref().unwrap()["invoices"].count == 0));
}

// ts: MindooQueryRelated › filters by having and orders and pages by a total
#[test]
fn rows_by_their_figures() {
    let t = tenant();
    let (db, invoices) = office(&t);
    let having = Related { having: Some(r#"v.gte(v.field("open"), 100)"#.into()), ..open_invoices(&invoices) };
    let q = customers().relating("invoices", having).sorted(by_total(Some("open"), true)).fields(&["name"]).limit(7);
    let mut want: Vec<(f64, String)> = expected().into_iter().filter_map(|(id, e)| Some((e.sum.filter(|s| *s >= 100.0)?, id))).collect();
    want.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    assert!(want.len() > 20);
    let (mut seen, mut next) = (vec![], q.clone());
    loop {
        let page = both(&db, &next);
        assert_eq!(page.total, want.len());
        seen.extend(page.rows.into_iter().map(|r| r.doc_id));
        next.after = page.next_cursor;
        if next.after.is_none() {
            break;
        }
    }
    assert_eq!(seen, want.into_iter().map(|(_, id)| id).collect::<Vec<_>>());

    let figures = |r: &QueryResult, f: &dyn Fn(&mindoodb_core::query::Figures) -> Value| -> Vec<Value> {
        r.rows.iter().map(|r| f(&r.related.as_ref().unwrap()["invoices"])).collect()
    };
    let all = || customers().relating("invoices", open_invoices(&invoices));
    let fewest = both(&db, &all().sorted(by_total(None, false)).limit(3));
    assert_eq!(figures(&fewest, &|f| f.count.into()), [0, 0, 0]);
    // Rows without a total come last in both directions.
    for descending in [false, true] {
        let sums = figures(&both(&db, &all().sorted(by_total(Some("open"), descending))), &|f| f.totals["open"].clone());
        let first = sums.iter().position(Value::is_null).unwrap();
        assert!(first > 0 && sums[first..].iter().all(Value::is_null));
    }
}

// ts: MindooQueryRelated › joins by document id over a list (localKey) and counts each related document once
#[test]
fn figures_over_a_list_of_ids() {
    let t = tenant();
    let (db, _) = office(&t);
    let meetings = t.open_db("meetings").unwrap();
    for (id, people) in [
        ("m_1", json!({ "participantIds": ["c_0001", "c_0002", "c_0001", "nobody"] })),
        ("m_2", json!({ "participantIds": [] })),
        ("m_3", json!({ "participantIds": "c_0004" })),
        ("m_4", json!({})),
    ] {
        put(&meetings, id, people);
    }
    let people = |require| Related {
        db: Some(db.clone()),
        local_key: Some("participantIds".into()),
        filter: Some(is("region", "Süd").into()),
        totals: totals(&[("named", TotalOp::Count, "name")]),
        require,
        having: None,
    };
    let r = both(&meetings, &Query::default().relating("people", people(None)));
    let counts: Vec<(usize, &Value)> =
        r.rows.iter().map(|r| &r.related.as_ref().unwrap()["people"]).map(|f| (f.count, &f.totals["named"])).collect();
    // c_0002 lives in the west.
    assert_eq!(counts, [(1, &json!(1)), (0, &json!(0)), (1, &json!(1)), (0, &json!(0))]);
    assert_eq!(both(&meetings, &Query::default().relating("people", people(Some(Require::Some)))).doc_ids(), ["m_1", "m_3"]);
}

// ts: MindooQueryRelated › rejects what it cannot answer
#[test]
fn figures_that_make_no_sense() {
    let t = tenant();
    let (db, invoices) = office(&t);
    let good = || open_invoices(&invoices);
    let why = |q: Query<'_>| refused(t.open_db("customers").unwrap().query(&q));
    let of = |r| customers().relating("x", r);
    let open = |name: &str| t.open_db(name);
    let json = |entry: Value| refused(Query::from_json(&json!({ "related": { "x": entry } }), &open));
    assert!(json(json!({ "db": "invoices", "bogus": 1 })).contains("bogus"));
    assert!(json(json!({ "db": "invoices", "require": "all" })).contains("invalid require"));
    let having = Related { having: Some(r#"v.gt(v.field("name"), 1)"#.into()), ..good() };
    assert!(why(of(having)).contains("can only read \"count\", \"largest\", \"open\""));
    let unrelated = Related { filter: Some(is("status", "open").into()), ..good() };
    assert!(why(of(unrelated)).contains("does not reference the parent"));
    let by = |name: &str, total: Option<&str>| {
        [SortKey { by: SortBy::Related { name: name.into(), total: total.map(Into::into) }, descending: false }]
    };
    assert!(why(of(good()).sorted(by("y", None))).contains("does not define"));
    assert!(why(of(good()).sorted(by("x", Some("nope")))).contains("total \"nope\""));
    assert!(why(customers().sorted(by("x", None))).contains("no related entries"));
    let five = ["a", "b", "c", "d", "e"].iter().fold(customers(), |q, n| q.relating(n, good()));
    assert!(why(five).contains("at most 4"));
    let reserved = Related { totals: totals(&[("count", TotalOp::Sum, "amount")]), ..good() };
    assert!(why(of(reserved)).contains("reserved"));
    let uncovered = Related { totals: totals(&[("s", TotalOp::Sum, "notcovered.deep")]), ..good() };
    assert!(why(of(uncovered)).contains("Related \"x\": Field"));
    let scan = QueryOptions { full_scan: true, ..Default::default() };
    assert!(refused(db.query_with(&of(good()), &scan)).contains("allowFullScan"));
    assert!(refused(query_across(&[(&db).into()], &of(good()), &UpdateOptions::default())).contains("do not support related"));
    // Of a list it could count a document twice.
    let tags = t.open_db("tags").unwrap();
    put(&tags, "t_1", json!({ "codes": ["c_0001", "c_0002"] }));
    let codes = Related { filter: Some(v::eq(v::field("customerId"), v::parent("codes")).into()), ..good() };
    assert!(refused(tags.query(&Query::default().relating("inv", codes))).contains("holds a list"));
}

// ts: MindooQueryRelated › reuses the figures while the related summary is unchanged
// ts: MindooQueryRelated › pushes a live result when a related document changes
#[test]
fn figures_are_kept_until_something_changes() {
    let t = tenant();
    let (db, invoices) = office(&t);
    let some = Related { require: Some(Require::Some), ..open_invoices(&invoices) };
    let q = customers().relating("invoices", some).sorted(by_total(Some("open"), true)).limit(3);
    let made = || invoices.summary().unwrap().figures_made();
    let first = db.query(&q).unwrap();
    db.query(&q).unwrap();
    assert_eq!(made(), 1);
    change(&db, &first.rows[0].doc_id, "name", json!("Renamed"));
    assert_eq!((db.query(&q).unwrap().rows[0].fields["name"].as_str(), made()), (Some("Renamed"), 1));

    let mut live = db.query_live(q);
    let before = live.next(SOON).unwrap().unwrap().total;
    put(&invoices, "inv_big", json!({ "type": "invoice", "customerId": "c_0000", "status": "open", "amount": 1e7 }));
    let r = live.next(SOON).unwrap().unwrap();
    assert_eq!((r.total, r.rows[0].doc_id.as_str()), (before + 1, "c_0000"));
    assert_eq!(r.rows[0].related.as_ref().unwrap()["invoices"].totals["open"], 10_000_000);
    assert_eq!(made(), 2);
}

// ---- aggregation

fn group(by: &[&str], t: &[(&str, TotalOp, &str)]) -> Aggregate {
    Aggregate { group_by: by.iter().map(|f| f.to_string()).collect(), totals: totals(t), ..Default::default() }
}
fn both_groups(db: &Db, a: &Aggregate) -> AggregateResult {
    without_sql(true);
    let scan = db.aggregate(a);
    without_sql(false);
    let sql = db.aggregate(a).unwrap();
    assert_eq!(sql, scan.unwrap());
    sql
}

// ts: Aggregate › groups like JavaScript does, in one SQL query
#[test]
fn groups_with_totals() {
    use TotalOp::*;
    let t = tenant();
    let db = t.open_db("deals").unwrap();
    db.summary_with(config(json!({ "indexes": ["region", "type"] }))).unwrap();
    let (regions, tags) = (json!(["Nord", "Süd", "nord", "", null, "Ost"]), json!([["x", "y"], ["x"], [], "x", null, ["y", "y"]]));
    let amounts = json!([10, 2.5, -3, "7", null, 0, 100, true]);
    let doc = |i: usize| {
        let v = json!({
            "type": (["deal", "lead"][i % 2]), "region": regions[(i * 5) % 6], "tags": tags[(i * 3 + i / 7) % 6],
            "amount": amounts[(i * 7) % 8], "year": 2023 + i % 3
        });
        (format!("{}_{i:04}", ["a", "b"][i % 2]), v)
    };
    let docs: Vec<(String, Value)> = (0..500).map(doc).collect();
    create_all(&db, &docs);
    let every =
        [("sum", Sum, "amount"), ("avg", Avg, "amount"), ("min", Min, "amount"), ("max", Max, "amount"), ("count", Count, "amount")];
    let by_count = |a: Aggregate| Aggregate { by_count: true, descending: true, ..a };
    let deals = is("type", "deal");
    for a in [
        group(&["region"], &every),
        group(&["tags"], &every[..1]),
        by_count(group(&["region", "year"], &every)),
        Aggregate { filter: Some(deals.into()), ..group(&["tags", "type"], &[]) },
        Aggregate { id_prefixes: vec!["a".into()], ..group(&["year"], &every) },
        by_count(Aggregate { limit: Some(3), ..group(&["region"], &[]) }),
        group(&["nothere"], &[("n", Count, "nothere")]),
        Aggregate { filter: Some(v::gt(v::field("amount"), 1).into()), ..group(&["region"], &every) },
    ] {
        assert!(!both_groups(&db, &a).groups.is_empty());
    }
    // Compared with adding up here.
    let r = both_groups(&db, &group(&["region"], &every));
    assert_eq!(r.total, 500);
    for g in &r.groups {
        let all: Vec<&Value> = docs.iter().filter(|(_, v)| v["region"] == g.key[0]).map(|(_, v)| &v["amount"]).collect();
        let n: Vec<f64> = all.iter().filter_map(|v| v.as_f64()).collect();
        let sum: f64 = n.iter().sum();
        assert_eq!((g.count, g.totals["sum"].as_f64()), (all.len(), Some(sum)));
        assert_eq!(g.totals["avg"].as_f64(), Some(sum / n.len() as f64));
        assert_eq!(g.totals["max"].as_f64(), n.iter().copied().reduce(f64::max));
        assert_eq!(g.totals["count"], all.iter().filter(|v| !v.is_null()).count());
    }
    let sizes: Vec<usize> = both_groups(&db, &by_count(group(&["region", "year"], &[]))).groups.iter().map(|g| g.count).collect();
    assert!(sizes.is_sorted_by(|a, b| a >= b));

    assert!(refused(db.aggregate(&group(&[], &[]))).contains("at least one groupBy"));
    assert!(refused(db.aggregate(&group(&["a.b"], &[]))).contains("\"a.b\" is not covered"));
    let read = json!({ "groupBy": ["region"], "totals": { "n": { "op": "median", "field": "amount" } } });
    assert!(refused(Aggregate::from_json(&read)).contains("median"));
    let read = json!({ "groupBy": ["region"], "totals": { "sum": { "op": "sum", "field": "amount" } }, "orderBy": "count", "direction": "descending" });
    assert_eq!(Aggregate::from_json(&read).unwrap(), by_count(group(&["region"], &every[..1])));
}

// ts: Aggregate › counts list elements once per document and keeps 1, "1" and true apart
#[test]
fn values_that_are_not_the_same() {
    let t = tenant();
    let db = t.open_db("small").unwrap();
    for (id, v) in [
        ("x1", json!({ "k": ["a", "a", "b"], "n": 1 })),
        ("x2", json!({ "k": "a", "n": 2 })),
        ("x3", json!({ "k": 1, "n": "3" })),
        ("x4", json!({ "k": "1", "n": 4 })),
        ("x5", json!({ "k": true })),
        ("x6", json!({ "k": [] })),
        ("x7", json!({ "n": 5 })),
    ] {
        put(&db, id, v);
    }
    let r = both_groups(&db, &group(&["k"], &[("sum", TotalOp::Sum, "n"), ("avg", TotalOp::Avg, "n")]));
    assert_eq!(r.total, 7);
    let group =
        |k: Value, count: usize, sum: Value, avg: Value| json!({ "key": [k], "count": count, "totals": { "avg": avg, "sum": sum } });
    let none = Value::Null;
    let want = json!([
        group(json!(1), 1, none.clone(), none.clone()),
        group(json!("1"), 1, json!(4), json!(4)),
        group(json!("a"), 2, json!(3), json!(1.5)),
        group(json!("b"), 1, json!(1), json!(1)),
        group(json!(true), 1, none.clone(), none.clone()),
        group(none, 1, json!(5), json!(5)),
    ]);
    assert_eq!(json!(r.groups), want);
}

// ---- several databases

fn sales(t: &Tenant) -> Vec<Db<'_>> {
    let one = |(n, name): (usize, &str)| {
        let db = t.open_db(name).unwrap();
        db.summary_with(config(json!({ "indexes": ["amount", "region", "title", ["type", "amount"]] }))).unwrap();
        let doc = |i: usize| {
            let mut v = json!({
                "type": (["deal", "lead", "note"][(i + n) % 3]), "region": (["Nord", "Süd", "Ost", "West", ""][(i * 3 + n) % 5]),
                "title": format!("Deal {}", (i * 7919 + n) % 97), "year": 2023 + (i + n) % 3
            });
            if !i.is_multiple_of(13) {
                v["amount"] = ((i * 37 + n * 11) % 50).into();
            }
            (format!("{}_{i:04}", ["a", "b"][i % 2]), v)
        };
        // Some ids are in several databases.
        create_all(&db, &(0..150 + n * 40).map(doc).collect::<Vec<_>>());
        db
    };
    ["sales", "archive", "partners"].into_iter().enumerate().map(one).collect()
}

// ts: QueryAcross › answers like the merge of the single-database queries, paged and with cursors
#[test]
fn one_answer_from_several_databases() {
    let t = tenant();
    let dbs = sales(&t);
    let q = |f: Option<Expr>, by: &[SortKey]| Query { filter: f.map(Into::into), sort_by: by.to_vec(), ..Default::default() };
    let (up, down) = (SortKey::up, SortKey::down);
    let year = |y: i32| Some(v::eq(v::field("year"), y));
    let cases: Vec<(Query, Option<[Option<Expr>; 3]>)> = vec![
        (q(None, &[down("amount")]), None),
        (q(Some(is("type", "deal")), &[up("region"), up("amount")]), None),
        (q(None, &[up("title")]), Some([year(2024), year(2025), None])),
        (q(Some(is("region", "Nord")), &[down("_lastModified")]), None),
        (q(None, &[up("amount")]).fields(&["amount", "region"]), None),
        (Query { id_prefixes: vec!["a".into()], ..q(None, &[up("title")]) }, None),
        (q(Some(v::gte(v::field("amount"), 25)), &[up("amount")]), None),
        (q(Some(v::contains(v::field("title"), "1")), &[up("amount")]), None),
        (q(None, &[SortKey::by(v::field("amount"))]), None),
    ];
    let name = |r: &Row| format!("{}/{}", r.origin.as_ref().unwrap(), r.doc_id);
    for (q, filters) in &cases {
        let sources: Vec<Source> = dbs
            .iter()
            .enumerate()
            .map(|(n, db)| Source {
                origin: Some(["s", "a", "p"][n].into()),
                filter: filters.as_ref().and_then(|f| f[n].clone()).map(Into::into),
                ..db.into()
            })
            .collect();
        let run = |q: &Query| {
            without_sql(true);
            let scan = query_across(&sources, q, &UpdateOptions::default());
            without_sql(false);
            let sql = query_across(&sources, q, &UpdateOptions::default()).unwrap();
            assert_eq!(sql, scan.unwrap());
            sql
        };
        let all = run(q);
        assert!(all.total > 20 && all.total == all.rows.len());
        assert_eq!(all.rows.iter().map(name).collect::<BTreeSet<_>>().len(), all.total);
        for (limit, offset) in [(1, 0), (7, 0), (5, 3), (0, 0)] {
            let page = run(&Query { offset, ..q.clone().limit(limit) });
            assert_eq!((page.total, &page.rows[..]), (all.total, &all.rows[offset..offset + limit]));
        }
        let (mut seen, mut next) = (vec![], q.clone().limit(37));
        loop {
            let page = run(&next);
            seen.extend(page.rows.iter().map(name));
            next.after = page.next_cursor;
            if next.after.is_none() {
                break;
            }
        }
        assert_eq!(seen, all.rows.iter().map(name).collect::<Vec<_>>());
    }
}

// ts: QueryAcross › checks the sources and tags rows with their origin
#[test]
fn sources_have_names() {
    let t = tenant();
    let dbs = sales(&t);
    let none = UpdateOptions::default();
    let r =
        query_across(&[(&dbs[0]).into(), (&dbs[1]).into()], &Query::default().sorted([SortKey::up("amount")]).limit(500), &none).unwrap();
    let origins: BTreeSet<&str> = r.rows.iter().filter_map(|r| r.origin.as_deref()).collect();
    assert_eq!(origins.into_iter().collect::<Vec<_>>(), [format!("{T}/archive"), format!("{T}/sales")]);
    let twice = [(&dbs[0]).into(), (&dbs[0]).into()];
    assert!(refused(query_across(&twice, &Query::default(), &none)).contains("Duplicate source origin"));
    assert!(refused(query_across(&[], &Query::default(), &none)).contains("at least one source"));
    assert_eq!(query_across(&[(&dbs[0]).into()], &Query::of(v::eq(v::field("nope"), 1)), &none).unwrap().total, 0);
    let asked = Cell::new(0);
    let count = |_: mindoodb_core::summary::Progress| {
        asked.set(asked.get() + 1);
        true
    };
    query_across(&[(&dbs[2]).into()], &Query::default(), &UpdateOptions { batch: 100, progress: Some(&count), until: None }).unwrap();
    assert!(asked.get() >= 3, "it is told how far the summary is");
}

// ts: IncludeSqlLookup › answers includes like the scan, with lookups instead of reading every child
// ts: IncludeSqlLookup › does not read every child row after a restart
#[test]
fn includes_with_and_without_sql() {
    let dir = Dir::new("include-lookup");
    let open = || {
        let t = open_in(Some(dir.0.clone()));
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        t
    };
    let ask = |s: &Shop, scan: bool| {
        without_sql(scan);
        let sorted = Include { sort_by: vec![SortKey::down("amount")], limit: Some(1), ..lines() };
        let queries = [
            invoices().sorted([SortKey::up("total")]).with("lines", lines().fields(&["amount"])),
            invoices().sorted([SortKey::down("total")]).limit(2).with("lines", sorted).with("customer", customer(s)),
            Query::of(is("type", "order"))
                .with("members", Include { db: Some(s.customers.clone()), many: true, ..Include::one("memberIds") }),
        ];
        let found: Vec<QueryResult> = queries.iter().map(|q| s.invoices.query(q).unwrap()).collect();
        without_sql(false);
        found
    };
    let first = {
        let t = open();
        let s = shop(&t);
        let found = ask(&s, false);
        assert_eq!(found, ask(&s, true));
        assert_eq!(ids(many(row(&found[0], "inv_1"), "lines")).len(), 2);
        assert_eq!(one(row(&found[1], "inv_1"), "customer").unwrap().fields["name"], "Acme");
        t.save_caches().unwrap();
        found
    };
    let t = open();
    let [invoices, customers, catalog] = ["invoices-db", "customers-db", "catalog-db"].map(|n| t.open_db(n).unwrap());
    let s = Shop { invoices, customers, catalog };
    assert_eq!(ask(&s, false), first);
    // Everything came from the summaries.
    assert_eq!((s.invoices.store().payloads_read(), s.customers.store().payloads_read()), (0, 0));
}
