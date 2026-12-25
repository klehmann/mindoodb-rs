//! Views without a database: categories, totals, places, and keeping them.
use mindoodb_core::sqlite::Key;
use mindoodb_core::view::{Change, Column, Entry, EntryId, Navigator, Order, Stats, TotalMode, View, Views, VIEW};
use serde_json::{json, Value};
use std::sync::Arc;

fn by_name() -> [Column; 2] {
    [Column::category("category"), Column::sorted("name", Order::Ascending)]
}
fn view(columns: impl Into<Vec<Column>>) -> View<'static> {
    View::of(columns).build().unwrap()
}
fn add(v: &mut View, docs: &[(&str, Value)]) -> Stats {
    v.apply(&docs.iter().fold(Change::of("test"), |c, (id, d)| c.add(id, d.clone()))).unwrap()
}
fn remove(v: &mut View, id: &str) -> Stats {
    v.apply(&Change::of("test").remove(id)).unwrap()
}
fn people() -> View<'static> {
    let mut v = view(by_name());
    let of = |c: &str, n: &str| json!({ "category": c, "name": n });
    add(&mut v, &[("doc1", of("A", "Alice")), ("doc2", of("A", "Bob")), ("doc3", of("B", "Charlie")), ("doc4", of("B", "David"))]);
    v
}
fn open(v: &View) -> Navigator {
    let mut n = v.nav();
    n.expand_all();
    n
}
fn names(l: &[Arc<Entry>]) -> Vec<String> {
    let name = |e: &Arc<Entry>| if e.is_category { e.value.as_str().unwrap_or("").into() } else { e.id.clone() };
    l.iter().map(name).collect()
}
fn all(n: &mut Navigator) -> Vec<String> {
    names(&n.forward().map(|e| e.unwrap()).collect::<Vec<_>>())
}
fn top(v: &View) -> Vec<Arc<Entry>> {
    v.nav().children(None).unwrap()
}
fn id(id: &str) -> EntryId {
    EntryId::new("test", id)
}

// ts: VirtualView › should create a category column
// ts: VirtualView › should throw error for category column without sorting
// ts: VirtualView › should create a sorted column
// ts: VirtualView › should create a total column
// ts: VirtualView › should create a view with columns
// ts: VirtualView › should build a view using the factory
#[test]
fn has_columns() {
    let c = Column::category("department").titled("Department");
    assert_eq!((c.name.as_str(), c.title.as_str(), c.is_category, c.order), ("department", "Department", true, Order::Ascending));
    let c = Column::sorted("lastName", Order::Ascending);
    assert_eq!((c.name.as_str(), c.is_category, c.order), ("lastName", false, Order::Ascending));
    let c = Column::total("salary", TotalMode::Sum);
    assert_eq!((c.name.as_str(), c.total, c.order), ("salary", TotalMode::Sum, Order::None));
    let why = |c: Vec<Column>| View::of(c).build().err().unwrap().to_string();
    assert_eq!(why(vec![Column::category("test").ordered(Order::None)]), "Category column 'test' must have a sorting direction");
    assert_eq!(why(vec![]), "At least one column is required");
    let v = View::of([by_name().to_vec(), vec![Column::total("amount", TotalMode::Sum)]].concat()).categories_first().build().unwrap();
    assert_eq!(v.columns().len(), 3);
}

// ts: VirtualView › should get root entry
// ts: VirtualView › should apply changes and add entries
// ts: VirtualView › should handle document removal
// ts: VirtualView › should remove empty categories
#[test]
fn follows_changes() {
    let mut v = view(by_name());
    let root = v.root().unwrap();
    assert!(root.is_category && root.position.is_empty() && root.children() == 0);
    let docs = [
        ("doc1", json!({ "category": "A", "name": "Alice" })),
        ("doc2", json!({ "category": "A", "name": "Bob" })),
        ("doc3", json!({ "category": "B", "name": "Charlie" })),
    ];
    assert_eq!(add(&mut v, &docs), Stats { added: 3, removed: 0 });
    assert_eq!(names(&top(&v)), ["A", "B"]);
    assert_eq!(top(&v).iter().map(|c| c.counts.child_documents).collect::<Vec<_>>(), [2, 1]);
    assert_eq!(remove(&mut v, "doc1"), Stats { added: 0, removed: 1 });
    assert_eq!(remove(&mut v, "doc1"), Stats::default());
    assert_eq!(v.root().unwrap().counts.descendant_documents, 2);
    remove(&mut v, "doc3");
    assert_eq!(names(&top(&v)), ["A"]);
    // The same again changes nothing.
    assert_eq!(add(&mut v, &docs[1..2]), Stats::default());
}

// ts: VirtualView › should handle backslash-separated categories
// ts: VirtualView › should fan out array category values and preserve backslash hierarchy
// ts: VirtualView › should find nested categories by path
#[test]
fn has_categories_in_categories() {
    let mut v = view(by_name());
    add(&mut v, &[("doc1", json!({ "category": "2024\\Q1", "name": "Report 1" })), ("doc2", json!({ "category": "2024\\Q2" }))]);
    let l = top(&v);
    assert_eq!((names(&l), l[0].children()), (vec!["2024".to_string()], 2));
    assert_eq!(open(&v).find_category("2024").unwrap().unwrap().value, "2024");
    assert_eq!(open(&v).find_category("2024\\Q1").unwrap().unwrap().value, "Q1");

    let mut v = view(by_name());
    add(&mut v, &[("doc1", json!({ "category": ["a\\b", "c"], "name": "Fanout document" }))]);
    let l = top(&v);
    assert_eq!(names(&l), ["a", "c"]);
    assert_eq!((l[0].counts.child_documents, l[0].counts.descendant_documents, l[1].counts.child_documents), (0, 1, 1));
    let below = v.nav().children(Some(&l[0])).unwrap();
    assert_eq!((names(&below), below[0].counts.child_documents), (vec!["b".to_string()], 1));
    // One document, in two places.
    assert_eq!(v.root().unwrap().counts.descendant_documents, 2);
    assert_eq!(v.entries_of(&id("doc1")).unwrap().iter().map(|e| e.place()).collect::<Vec<_>>(), ["1.1.1", "2.1"]);
}

// ts: VirtualView › should compute SUM totals for categories
// ts: VirtualView › should compute AVERAGE totals for categories
#[test]
fn adds_up() {
    let of = |mode| [Column::category("department"), Column::sorted("name", Order::Ascending), Column::total("salary", mode)];
    let docs = [
        ("doc1", json!({ "department": "Sales", "name": "Alice", "salary": 40000 })),
        ("doc2", json!({ "department": "Sales", "name": "Bob", "salary": 60000 })),
        ("doc3", json!({ "department": "Engineering", "name": "Charlie", "salary": 80000 })),
    ];
    for (mode, expected) in [(TotalMode::Sum, 100000.0), (TotalMode::Average, 50000.0)] {
        let mut v = view(of(mode));
        add(&mut v, &docs);
        let l = top(&v);
        assert_eq!((l[0].number("salary"), l[1].number("salary")), (Some(80000.0), Some(expected)));
        assert_eq!(l[1].total("salary"), Some(100000.0));
    }
}

// ts: VirtualView › should navigate forward through entries
// ts: VirtualView › should navigate categories only
// ts: VirtualView › should navigate documents only
// ts: VirtualView › should handle expand/collapse
// ts: VirtualView › should create a navigator using the factory
#[test]
fn shows_what_is_open() {
    let v = people();
    let mut n = open(&v);
    assert_eq!(all(&mut n), ["A", "doc1", "doc2", "B", "doc3", "doc4"]);
    n.collapse_all();
    assert_eq!(all(&mut n), ["A", "B"]);
    let mut n = v.nav().categories_only();
    n.expand_all();
    assert_eq!(all(&mut n), ["A", "B"]);
    let mut n = v.nav().documents_only();
    n.expand_all();
    assert_eq!(all(&mut n), ["doc1", "doc2", "doc3", "doc4"]);
    // There are no empty categories, only such whose documents someone may not see.
    let mut n = v.nav().with_check(|e| e.is_category || e.id != "doc3");
    n.expand_all();
    assert_eq!(all(&mut n), ["A", "doc1", "doc2", "B", "doc4"]);
}

// ts: VirtualView › should handle position navigation
// ts: VirtualView › should get entry at position without moving cursor
// ts: VirtualView › should return null for non-existent position
// ts: VirtualView › should work with getPosArray
// ts: VirtualView › should find category by path string
// ts: VirtualView › should return null for non-existent category
// ts: VirtualView › should iterate from a specific position
// ts: VirtualView › should return nothing for invalid position
#[test]
fn goes_to_places() {
    let mut n = open(&people());
    assert!(n.go_to("1").unwrap());
    let at = n.current().unwrap().unwrap();
    assert_eq!((at.is_category, &at.value), (true, &json!("A")));
    assert_eq!(n.at("2").unwrap().unwrap().value, "B");
    assert_eq!(n.current().unwrap(), Some(at));
    assert_eq!(n.at("99").unwrap(), None);
    assert_eq!(n.find_category("A").unwrap().unwrap().value, "A");
    assert_eq!(n.find_category("NonExistent").unwrap(), None);
    // From a place on.
    assert!(n.go_to("2").unwrap());
    let rest = n.read(mindoodb_core::view::Read { count: 10, with_current: true, ..Default::default() }).unwrap();
    assert_eq!(names(&rest), ["B", "doc3", "doc4"]);
    assert!(!n.go_to("99").unwrap());
}

// ts: VirtualView › should handle selection
// ts: VirtualView › should handle selectAll/deselectAll
// ts: VirtualView › should return true by default
// ts: VirtualView › should return false after selectAll
// ts: VirtualView › should return true after deselectAll
// ts: VirtualView › should expand by position array
// ts: VirtualView › should collapse by position array
// ts: VirtualView › should check expansion state by docId
#[test]
fn marks_entries() {
    let mut n = open(&people());
    assert!(!n.selection().unwrap().all && !n.is_selected(&id("doc1")));
    n.select(&id("doc1"));
    assert!(n.is_selected(&id("doc1")));
    n.deselect(&id("doc1"));
    assert!(!n.is_selected(&id("doc1")));
    n.select_all();
    assert!(n.selection().unwrap().all);
    n.deselect(&id("doc1"));
    assert!(!n.is_selected(&id("doc1")) && n.is_selected(&id("doc2")));
    n.deselect_all();
    assert!(!n.selection().unwrap().all && !n.is_selected(&id("doc2")));

    let a = n.at("1").unwrap().unwrap();
    assert_eq!(a.origin, VIEW);
    n.collapse_all();
    assert!(!n.is_expanded(&a));
    n.expand(&a.entry_id());
    assert!(n.is_expanded(&a));
    n.expand_all();
    n.collapse(&a.entry_id());
    assert!(!n.is_expanded(&a));
}

// ts: VirtualView › should sort categories in ascending order
// ts: VirtualView › should sort categories in descending order
// ts: VirtualView › should sort documents by multiple columns
#[test]
fn sorts() {
    let fruit = [("doc1", "Zebra"), ("doc2", "Apple"), ("doc3", "Mango")].map(|(i, c)| (i, json!({ "category": c, "name": i })));
    for (order, expected) in [(Order::Ascending, ["Apple", "Mango", "Zebra"]), (Order::Descending, ["Zebra", "Mango", "Apple"])] {
        let mut v = view([Column::category("category").ordered(order), Column::sorted("name", Order::Ascending)]);
        add(&mut v, &fruit);
        assert_eq!(names(&top(&v)), expected);
    }
    let mut v = view([Column::sorted("lastName", Order::Ascending), Column::sorted("firstName", Order::Ascending)]);
    let people = [("doc1", "Smith", "John"), ("doc2", "Smith", "Alice"), ("doc3", "Jones", "Bob")];
    add(&mut v, &people.map(|(i, l, f)| (i, json!({ "lastName": l, "firstName": f }))));
    assert_eq!(names(&top(&v)), ["doc3", "doc2", "doc1"]);
}

// ts: VirtualView › should handle documents from multiple origins
#[test]
fn has_the_same_id_from_two_origins() {
    let mut v = view(by_name());
    for origin in ["db1", "db2"] {
        v.apply(&Change::of(origin).add("doc1", json!({ "category": "A", "name": origin }))).unwrap();
    }
    assert_eq!(top(&v)[0].counts.child_documents, 2);
    for origin in ["db1", "db2"] {
        let l = v.entries_of(&EntryId::new(origin, "doc1")).unwrap();
        assert_eq!((l.len(), l[0].text("name").unwrap().as_str()), (1, origin));
        assert_eq!(v.doc_ids(origin).unwrap(), ["doc1"]);
    }
}

// ts: VirtualView › should filter child documents by key range
// ts: VirtualView › should filter child documents by exact key
// ts: VirtualView › should filter child documents by prefix
// ts: VirtualView › should filter child categories by key range
// ts: VirtualView › should filter child categories by exact key
// ts: VirtualView › should get sorted entries for a document
// ts: VirtualView › should get sorted entries for multiple documents
// ts: VirtualView › should return doc IDs sorted by position
// ts: VirtualView › should return scoped doc IDs sorted by position
#[test]
fn finds_children_and_documents() {
    let mut n = open(&people());
    let a = n.at("1").unwrap().unwrap();
    let mut docs = |x: &str, y: &str| names(&n.children_between(Some(&a), false, &json!(x), &json!(y)).unwrap());
    assert_eq!(docs("Alice", "Bob"), ["doc1", "doc2"]);
    assert_eq!(docs("Alice", "Alice"), ["doc1"]);
    assert_eq!(names(&n.children_starting(Some(&a), false, "A").unwrap()), ["doc1"]);
    let mut categories = |x: &str, y: &str| names(&n.children_between(None, true, &json!(x), &json!(y)).unwrap());
    assert_eq!(categories("A", "B"), ["A", "B"]);
    assert_eq!(categories("A", "A"), ["A"]);
    assert_eq!(n.sorted(&["doc3", "doc1", "doc2"].map(id)).unwrap(), ["doc1", "doc2", "doc3"].map(id));
}

fn amounts() -> View<'static> {
    let mut v = view([Column::category("folder"), Column::sorted("name", Order::Ascending), Column::total("amount", TotalMode::Sum)]);
    let docs = [("d1", "A", "b", 2), ("d2", "A", "c", 3), ("d3", "B", "a", 5)];
    add(&mut v, &docs.map(|(i, f, n, a)| (i, json!({ "folder": f, "name": n, "amount": a }))));
    v
}
fn one(v: &View, doc: &str) -> Arc<Entry> {
    v.entries_of(&id(doc)).unwrap().remove(0)
}

// ts: VirtualViewEntryData › document entries have no children, counts or totals
// ts: VirtualViewEntryData › keeps counts and totals right when entries leave and come back
#[test]
fn counts() {
    let mut v = amounts();
    let d = one(&v, "d1");
    assert!(d.is_document() && d.children() == 0 && d.descendants() == 0 && d.totals.is_empty() && d.total("amount").is_none());
    let a = top(&v)[0].clone();
    assert_eq!(d.parent_place(), Some(a.place()));
    assert_eq!((a.children(), a.counts.descendant_documents, a.total("amount"), a.number("amount")), (2, 2, Some(5.0), Some(5.0)));
    assert_eq!(v.root().unwrap().counts.descendant_documents, 3);
    remove(&mut v, "d1");
    assert_eq!((top(&v)[0].children(), top(&v)[0].total("amount")), (1, Some(3.0)));
    remove(&mut v, "d2");
    assert_eq!((v.root().unwrap().children(), v.root().unwrap().counts.descendant_documents), (1, 1));
    add(&mut v, &[("d4", json!({ "folder": "A", "name": "z", "amount": 7 }))]);
    assert_eq!(top(&v)[0].total("amount"), Some(7.0));
    assert_eq!(v.root().unwrap().counts.descendant_documents, 2);
}

// ts: VirtualViewEntryData › stores column values as a copy and skips undefined
// ts: VirtualViewEntryData › treats __proto__ as an ordinary column name
// ts: SqlViewIndex › keeps dates as dates in the column values
#[test]
fn has_values() {
    let mut v = amounts();
    let when = mindoodb_core::value::timestamp(1_796_428_800_000);
    let values = json!({ "folder": "A", "a": 1, "c": "x", "d": [1, 2], "__proto__": { "polluted": true }, "when": when });
    add(&mut v, &[("d1", values.clone())]);
    let d = one(&v, "d1");
    assert_eq!(Value::Object(d.values.clone()), values);
    assert_eq!((d.number("a"), d.text("c").as_deref(), d.texts("d")), (Some(1.0), Some("x"), Some(vec!["1".into(), "2".into()])));
    assert_eq!((d.number("no"), d.text("toString"), d.texts("no")), (None, None, None));
    assert_eq!(d.values["when"], when);
}

// ts: VirtualViewEntryData › computes positions from the current sibling indexes (no stale positions)
#[test]
fn places_follow_changes() {
    let mut v = amounts();
    assert_eq!((one(&v, "d3").place().as_str(), &one(&v, "d2").position[..]), ("2.1", &[1, 2][..]));
    add(&mut v, &[("d0", json!({ "folder": "0", "name": "a" })), ("d5", json!({ "folder": "A", "name": "a" }))]);
    assert_eq!((one(&v, "d3").place().as_str(), &one(&v, "d2").position[..]), ("3.1", &[2, 3][..]));
    assert_eq!(v.nav().sorted(&["d3", "d0", "d2"].map(id)).unwrap(), ["d0", "d2", "d3"].map(id));
}

type Mail<'a> = (&'a str, Value, f64);
fn mails(v: &mut View, l: &[Mail]) {
    add(v, &l.iter().map(|(i, f, at)| (*i, json!({ "folder": f, "receivedAt": at, "subject": i }))).collect::<Vec<_>>());
}
fn mail() -> View<'static> {
    let mut v = view([Column::category("folder"), Column::sorted("receivedAt", Order::Descending), Column::display("subject")]);
    let of = |id, folder: &str, at| (id, json!(folder), at);
    let l = [
        of("a1", "acc1/inbox", 10.0),
        of("a2", "acc1/inbox", 7.0),
        of("a3", "acc1/inbox", 3.0),
        of("b1", "acc2/INBOX", 9.0),
        of("b2", "acc2/INBOX", 4.0),
        ("l1", json!(["mindoomail/inbox", "acc1/inbox"]), 8.0),
        of("x1", "acc1/sent", 11.0),
    ];
    mails(&mut v, &l);
    v
}
fn paths(l: &[&str]) -> Vec<Vec<Value>> {
    l.iter().map(|p| vec![json!(p)]).collect()
}

// ts: VirtualViewMergedNavigator › merges several categories by the document sort columns and drops duplicates
// ts: VirtualViewMergedNavigator › pages forward and backward with key cursors
// ts: VirtualViewMergedNavigator › keeps paging stable when the view changes between pages
// ts: VirtualViewMergedNavigator › follows categories that appear after the navigator was created (live views)
// ts: VirtualViewMergedNavigator › returns nothing for no matching categories
#[test]
fn merges_folders() {
    let mut v = mail();
    let mut m = v.merged(paths(&["acc1/inbox", "acc2/INBOX", "mindoomail/inbox", "does-not-exist"]));
    assert_eq!(m.roots().unwrap().len(), 3);
    let expected = ["a1", "b1", "l1", "a2", "b2", "a3"];
    let list =
        |m: &mut mindoodb_core::view::Merged, forward| names(&m.iter(forward, None).unwrap().map(|e| e.unwrap()).collect::<Vec<_>>());
    assert_eq!(list(&mut m, true), expected);
    assert_eq!((m.count().unwrap(), m.count_at_most().unwrap()), (6, 7));
    let mut back = list(&mut m, false);
    back.reverse();
    assert_eq!(back, expected);

    let (mut pages, mut from) = (vec![], None);
    loop {
        let p = m.page(true, from.as_deref(), 2).unwrap();
        pages.push(names(&p.entries));
        from = p.next;
        if from.is_none() {
            break;
        }
    }
    assert_eq!(pages, [["a1", "b1"], ["l1", "a2"], ["b2", "a3"]]);
    let p = m.page(false, None, 4).unwrap();
    assert_eq!(names(&p.entries), ["a3", "b2", "a2", "l1"]);
    let p = m.page(false, p.next.as_deref(), 4).unwrap();
    assert_eq!((names(&p.entries), p.next), (vec!["b1".to_string(), "a1".into()], None));

    // A new one and an old one in between.
    let mut m = v.merged(paths(&["acc1/inbox", "acc2/INBOX", "acc3/inbox"]));
    let p = m.page(true, None, 2).unwrap();
    mails(&mut v, &[("new", json!("acc2/INBOX"), 12.0), ("old", json!("acc2/INBOX"), 1.0)]);
    let mut other = v.merged(paths(&["acc1/inbox", "acc2/INBOX"]));
    assert_eq!(names(&other.page(true, p.next.as_deref(), 10).unwrap().entries), ["l1", "a2", "b2", "a3", "old"]);
    // A folder that was not there.
    assert_eq!(m.roots().unwrap().len(), 2);
    mails(&mut v, &[("c1", json!("acc3/inbox"), 8.5)]);
    assert_eq!(names(&m.page(true, None, 5).unwrap().entries), ["new", "a1", "b1", "c1", "l1"]);

    let mut m = v.merged(paths(&["nope"]));
    assert!(m.page(true, None, 50).unwrap().entries.is_empty() && !m.first().unwrap());
}

// ts: VirtualViewMergedNavigator › supports cursor-style navigation and access checks
#[test]
fn moves_through_merged_folders() {
    let v = mail();
    let mut m = v.merged(paths(&["acc1/inbox", "acc2/INBOX"])).with_check(|e| e.id != "b1");
    let at = |ok: bool, m: &mut mindoodb_core::view::Merged| ok.then(|| m.current().unwrap().id.clone());
    let moved = m.first().unwrap();
    assert_eq!(at(moved, &mut m).as_deref(), Some("a1"));
    let moved = m.next().unwrap();
    assert_eq!(at(moved, &mut m).as_deref(), Some("l1"));
    let moved = m.prev().unwrap();
    assert_eq!(at(moved, &mut m).as_deref(), Some("a1"));
    assert!(!m.prev().unwrap());
    let moved = m.last().unwrap();
    assert_eq!(at(moved, &mut m).as_deref(), Some("a3"));
    let a2 = one(&v, "a2");
    let moved = m.go_to_cursor(a2.cursor()).unwrap();
    assert_eq!(at(moved, &mut m).as_deref(), Some("a2"));
    m.first().unwrap();
    let moved = m.go_to(&a2.place()).unwrap();
    assert_eq!(at(moved, &mut m).as_deref(), Some("a2"));
    let moved = m.next().unwrap();
    assert_eq!(at(moved, &mut m).as_deref(), Some("b2"));
    // It is there, but in a folder that is not one of these.
    assert_eq!(m.at(&one(&v, "x1").place()).unwrap(), None);
}

// ts: VirtualViewMergedNavigator › merges categories that have sub-categories by the document sort key
#[test]
fn merges_what_is_in_categories_below() {
    let mut v = view([Column::category("folder"), Column::category("year"), Column::sorted("receivedAt", Order::Ascending)]);
    let docs = [("p1", "p", 2025, 5), ("p2", "p", 2024, 9), ("q1", "q", 2024, 7)];
    add(&mut v, &docs.map(|(i, f, y, at)| (i, json!({ "folder": f, "year": y, "receivedAt": at }))));
    let mut m = v.merged(paths(&["p", "q"]));
    assert_eq!(names(&m.page(true, None, 50).unwrap().entries), ["p1", "q1", "p2"]);
    assert_eq!(names(&m.page(true, Some(one(&v, "p1").cursor()), 5).unwrap().entries), ["q1", "p2"]);
}

// ts: VirtualViewCache › should write cache data when view is populated and flushed
// ts: VirtualViewCache › should restore a VirtualView from cache via setCacheManager
// ts: VirtualViewCache › should restore correct counts and structure from tree cache
// ts: VirtualViewCache › should reject cache with mismatched version
// ts: VirtualViewCache › should accept incremental changes after cache restore
// ts: VirtualViewCache › should return false from setCacheManager when no cache exists
// ts: VirtualViewCache › should mark view dirty after applyChanges
#[test]
fn is_kept() {
    let dir = std::env::temp_dir().join(format!("mdbrs-views-{}", mindoodb_core::ids::uuid_v4()));
    let (path, key) = (dir.join("views"), Key::new([1; 32]));
    let views = Views::open(&path, &key).unwrap();
    let open_in = |views: &Views, version: &str| View::of(by_name()).stored(views, "by-dept", version).build().unwrap();
    let mut v = open_in(&views, "v1");
    assert_eq!(v.root().unwrap().children(), 0);
    let docs = [("doc1", "Engineering", "Alice"), ("doc2", "Engineering", "Bob"), ("doc3", "Sales", "Charlie")];
    add(&mut v, &docs.map(|(i, c, n)| (i, json!({ "category": c, "name": n }))));
    // Someone else has a copy, and changes only that.
    let copy = Views::open(&path, &key).unwrap();
    let mut other = open_in(&copy, "v1");
    add(&mut other, &[("doc5", json!({ "category": "Sales", "name": "Eve" }))]);
    assert_eq!((all(&mut open(&other)).len(), all(&mut open(&v)).len()), (6, 5));
    drop((other, copy));
    let (root, before) = (v.root().unwrap(), all(&mut open(&v)));
    drop((v, views));

    let views = Views::open(&path, &key).unwrap();
    let mut again = open_in(&views, "v1");
    assert_eq!(again.root().unwrap(), root);
    assert_eq!(all(&mut open(&again)), before);
    assert_eq!(all(&mut open(&again)), ["Engineering", "doc1", "doc2", "Sales", "doc3"]);
    add(&mut again, &[("doc4", json!({ "category": "Marketing", "name": "Diana" }))]);
    assert_eq!((again.root().unwrap().children(), again.root().unwrap().counts.descendant_documents), (3, 4));
    drop(again);
    assert_eq!(open_in(&views, "v2").root().unwrap().children(), 0);
    drop(views);
    std::fs::write(&path, b"no database").unwrap();
    assert!(Views::open(&path, &key).unwrap().ids().unwrap().is_empty());
    std::fs::remove_dir_all(&dir).unwrap();
}

// ts: VirtualViewMemoryBench › reports heap per entry
#[test]
fn needs_little_room() {
    let dir = std::env::temp_dir().join(format!("mdbrs-views-{}", mindoodb_core::ids::uuid_v4()));
    let path = dir.join("views");
    let views = Views::open(&path, &Key::new([1; 32])).unwrap();
    let columns = [
        Column::category("folder"),
        Column::sorted("receivedAt", Order::Descending),
        Column::display("subject"),
        Column::display("from"),
        Column::display("preview"),
        Column::total("unread", TotalMode::Sum),
    ];
    let mut v = View::of(columns).stored(&views, "mail", "1").build().unwrap();
    let (n, text) = (10_000usize, "abcdefghijklmnopqrstuvwxyz ".repeat(5));
    let change = (0..n).fold(Change::of("mail"), |c, i| {
        let at = mindoodb_core::value::iso(1_700_000_000_000 + i as i64 * 60_000);
        let doc = json!({ "folder": format!("acc{}/folder{}", i % 3, i % 40), "receivedAt": at, "subject": text[..45],
            "from": format!("{} <{}@example.com>", &text[..12], &text[3..11]), "preview": text[..120], "unread": i32::from(i % 5 == 0) });
        c.add(&format!("doc{i:04}{}", &text[..20]), doc)
    });
    v.apply(&change).unwrap();
    assert_eq!(v.root().unwrap().counts.descendant_documents, n as u64);
    // The last one to close it leaves everything in the file itself.
    drop((v, views));
    let size = std::fs::metadata(&path).unwrap().len() as usize / n;
    std::fs::remove_dir_all(&dir).unwrap();
    println!("{size} bytes for each document");
    assert!(size < 1500, "{size}");
}
