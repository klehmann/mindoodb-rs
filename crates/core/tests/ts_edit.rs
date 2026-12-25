//! Changing documents. Counterparts of the TypeScript suites about drafts, typed
//! values, counters and patches.
mod common;
use automerge::ReadDoc;
use common::*;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::Document;
use mindoodb_core::edit::{
    diff_text, At, DocumentUpdate, FieldType, JsonPatch, Move, RichSpan, RichTextPatch, RichTextSteps, TextPatch, TextSplice,
};
use mindoodb_core::value::{atomic, bytes, check, counter, iso, parse_iso, text, timestamp, LARGE_STRING};
use mindoodb_core::{path, Tenant};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

fn main_db(t: &Tenant) -> Db<'_> {
    t.open_db("main").unwrap()
}
fn new_doc(db: &Db, values: Value) -> Document {
    db.create_doc(NewDoc { values: values.as_object().unwrap().clone(), ..Default::default() }).unwrap()
}
/// A patch as a TypeScript caller writes it.
fn patch<P: DeserializeOwned>(v: Value) -> P {
    serde_json::from_value(v).unwrap()
}
fn json_patch(db: &Db, doc: &mut Document, v: Value) -> anyhow::Result<()> {
    db.update(doc, patch::<JsonPatch>(v))
}
fn update(db: &Db, doc: &mut Document, v: Value) -> anyhow::Result<()> {
    db.update(doc, patch::<DocumentUpdate>(v))
}
fn rich(db: &Db, doc: &mut Document, v: Value) -> anyhow::Result<()> {
    db.update(doc, patch::<RichTextPatch>(v))
}
fn steps(db: &Db, doc: &mut Document, v: Value) -> anyhow::Result<()> {
    db.update(doc, patch::<RichTextSteps>(v))
}
fn edits(db: &Db, doc: &mut Document, v: Value) -> anyhow::Result<()> {
    db.update(doc, patch::<TextPatch>(v))
}
/// The fields of the stored document, without the managed ones.
fn read(db: &Db, id: &str) -> Value {
    let mut v = db.get(id).unwrap().to_json().unwrap();
    v.as_object_mut().unwrap().retain(|k, _| !k.starts_with('_'));
    v
}
fn last_change(db: &Db, id: &str) -> automerge::Change {
    db.get(id).unwrap().am.get_changes(&[]).pop().unwrap()
}
fn entries(db: &Db, id: &str) -> usize {
    db.store().replay_ids(id).unwrap().len()
}

// ts: ChangeDocNestedEdits › list methods are stored
#[test]
fn lists() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(&db, json!({ "tags": ["a", "b", "c"] }));
    db.edit(&mut doc, |d| {
        d.push("tags", "d")?;
        assert_eq!(d.push("tags", "e")?, 5);
        assert_eq!(d.splice("tags", 0, 1, vec![])?, [json!("a")]);
        d.insert("tags", 0, "z")?;
        assert_eq!(d.pop("tags")?, Some(json!("e")));
        assert_eq!(d.splice("tags", 1, 1, vec!["B1".into(), "B2".into()])?, [json!("b")]);
        d.set(path!["tags", d.len("tags")?], "end")?;
        d.set(path!["tags", 0], "Z")?;
        assert_eq!(d.get("tags")?, Some(json!(["Z", "B1", "B2", "c", "d", "end"])));
        Ok(())
    })
    .unwrap();
    assert_eq!(read(&db, &doc.id)["tags"], json!(["Z", "B1", "B2", "c", "d", "end"]));
    db.edit(&mut doc, |d| {
        d.truncate("tags", 2)?;
        d.reverse("tags")
    })
    .unwrap();
    assert_eq!(read(&db, &doc.id)["tags"], json!(["B1", "Z"]));
    db.edit(&mut doc, |d| {
        d.push("tags", "a")?;
        d.reverse("tags")?;
        d.sort_by("tags", |a, b| a.as_str().cmp(&b.as_str()))
    })
    .unwrap();
    assert_eq!(read(&db, &doc.id)["tags"], json!(["B1", "Z", "a"]));
    // Sorting keeps what the values are.
    db.edit(&mut doc, |d| {
        d.set("mixed", json!([counter(3), atomic("x"), timestamp(0), text("t")]))?;
        d.reverse("mixed")?;
        let kinds = [FieldType::Text, FieldType::Timestamp, FieldType::Atomic, FieldType::Counter];
        kinds.iter().enumerate().for_each(|(i, k)| assert_eq!(d.field_type(path!["mixed", i]).unwrap(), Some(*k)));
        Ok(())
    })
    .unwrap();
}

// ts: ChangeDocNestedEdits › nested objects: set, delete, new objects edited further, lists of objects
#[test]
fn nested_objects() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(
        &db,
        json!({ "meta": { "owner": { "name": "Karsten", "city": "Köln" }, "size": 1 }, "rows": [{ "n": 1 }, { "n": 2 }, { "n": 3 }] }),
    );
    db.edit(&mut doc, |d| {
        d.set(path!["meta", "owner", "city"], "Bonn")?;
        d.remove(path!["meta", "size"])?;
        d.set(path!["meta", "extra"], json!({ "list": [] }))?;
        d.push(path!["meta", "extra", "list"], json!({ "x": 1 }))?;
        d.set(path!["meta", "extra", "list", 0, "y"], 2)?;
        // A node kept across a splice still is that element.
        let third = d.node(path!["rows", 2])?;
        d.splice("rows", 0, 1, vec![])?;
        d.at(&third)?.set("n", 30)?;
        d.push("rows", json!({ "n": 4 }))?;
        d.set(path!["rows", 2, "n"], 40)
    })
    .unwrap();
    let expected = json!({
        "meta": { "owner": { "name": "Karsten", "city": "Bonn" }, "extra": { "list": [{ "x": 1, "y": 2 }] } },
        "rows": [{ "n": 2 }, { "n": 30 }, { "n": 40 }]
    });
    assert_eq!(read(&db, &doc.id), expected);
}

// ts: ChangeDocNestedEdits › assigning a value read from the document copies it
// ts: ChangeDocNestedEdits › an edit to a removed element is refused instead of landing elsewhere
// ts: ChangeDocNestedEdits › lists refuse holes, named properties and delete
#[test]
fn copies_and_refusals() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(&db, json!({ "a": { "list": [1, 2] }, "rows": [{ "n": 1 }, { "n": 2 }], "tags": ["a"] }));
    db.edit(&mut doc, |d| {
        let a = d.get("a")?.unwrap();
        d.set("b", a)?;
        d.push(path!["b", "list"], 3).map(|_| ())
    })
    .unwrap();
    let v = read(&db, &doc.id);
    assert_eq!((&v["a"], &v["b"]), (&json!({ "list": [1, 2] }), &json!({ "list": [1, 2, 3] })));

    let gone = db.edit(&mut doc, |d| {
        let first = d.node(path!["rows", 0])?;
        d.splice("rows", 0, 1, vec![])?;
        d.at(&first)?.set("n", 10)
    });
    assert!(why(gone).contains("no longer part of the document"));
    assert_eq!(read(&db, &doc.id)["rows"], json!([{ "n": 1 }, { "n": 2 }]));

    assert!(why(db.edit(&mut doc, |d| d.set(path!["tags", 3], "x"))).contains("past the end"));
    assert!(why(db.edit(&mut doc, |d| d.set(path!["tags", "foo"], "x"))).contains("named property"));
    assert!(why(db.edit(&mut doc, |d| d.remove(path!["tags", 0]))).contains("splice"));
    assert!(db.edit(&mut doc, |d| d.set(path!["missing", "x"], 1)).is_err());
    assert_eq!(read(&db, &doc.id), v);
}

// ts: ChangeDocNestedEdits › typed values and counters inside nested containers
// ts: ChangeDocNestedEdits › counters: call order with other edits, list elements, reads
#[test]
fn counters_in_lists() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(&db, json!({ "stats": { "views": counter(1) }, "labels": [] }));
    db.edit(&mut doc, |d| {
        d.push("labels", atomic("open"))?;
        assert_eq!(d.get(path!["stats", "views"])?, Some(json!(1)));
        d.increment(path!["stats", "views"], 2)
    })
    .unwrap();
    assert_eq!(read(&db, &doc.id), json!({ "stats": { "views": 3 }, "labels": ["open"] }));

    let mut doc = new_doc(&db, json!({ "rows": [{ "votes": counter(0) }, { "votes": counter(10) }], "total": counter(0) }));
    db.edit(&mut doc, |d| {
        d.increment(path!["rows", 1, "votes"], 1)?;
        d.splice("rows", 0, 1, vec![])?;
        d.increment(path!["rows", 0, "votes"], 1)?;
        d.increment("total", 5)?;
        assert_eq!(d.get("total")?, Some(json!(5)));
        assert_eq!(d.get(path!["rows", 0, "votes"])?, Some(json!(12)));
        d.push("rows", json!({ "votes": counter(100) }))?;
        d.increment(path!["rows", 1, "votes"], 1)
    })
    .unwrap();
    assert_eq!(read(&db, &doc.id), json!({ "rows": [{ "votes": 12 }, { "votes": 101 }], "total": 5 }));
    db.edit(&mut doc, |d| {
        d.increment("total", 1)?;
        d.set("total", counter(50))?;
        d.increment("total", 2)
    })
    .unwrap();
    assert_eq!(read(&db, &doc.id)["total"], 52);
}

// ts: ChangeDocNestedEdits › updateText stores a splice; a plain assignment replaces
// ts: ChangeDocNestedEdits › updateText refuses rich text, plain text next to it is fine
// ts: ChangeDocNestedEdits › diffTextSplice
#[test]
fn update_text() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(&db, json!({ "meta": { "title": "Projektplan" }, "status": "open", "plain": "Hallo" }));
    db.edit(&mut doc, |d| {
        d.update_text(path!["meta", "title"], "Neuer Projektplan")?;
        assert_eq!(d.get(path!["meta", "title"])?, Some(json!("Neuer Projektplan")));
        d.update_text("summary", "neu")
    })
    .unwrap();
    // Six new letters, not a new text: "Neuer ", then "neu" with its own text.
    assert_eq!(last_change(&db, &doc.id).len(), 6 + 1 + 3 + 1);
    let v = json!({ "meta": { "title": "Neuer Projektplan" }, "status": "open", "summary": "neu", "plain": "Hallo" });
    assert_eq!(read(&db, &doc.id), v);
    assert!(why(db.edit(&mut doc, |d| d.update_text("meta", "x"))).contains("not text"));

    let fat = json!([{ "type": "block", "value": { "type": "p" } }, { "type": "text", "value": "fett", "marks": { "bold": true } }]);
    rich(&db, &mut doc, json!({ "path": ["content"], "spans": fat })).unwrap();
    assert!(why(db.edit(&mut doc, |d| d.update_text("content", "x"))).contains("rich text"));
    let marked = json!([{ "type": "text", "value": "kursiv", "marks": { "italic": true } }]);
    rich(&db, &mut doc, json!({ "path": ["marked"], "spans": marked })).unwrap();
    assert!(why(db.edit(&mut doc, |d| d.update_text("marked", "x"))).contains("rich text"));
    db.edit(&mut doc, |d| d.update_text("plain", "Hallo Welt")).unwrap();
    assert_eq!(read(&db, &doc.id)["plain"], "Hallo Welt");

    let splice = |index, delete_count, insert: &str| Some(TextSplice { index, delete_count, insert: insert.into() });
    assert_eq!(diff_text("Projektplan", "Neuer Projektplan"), splice(0, 0, "Neuer "));
    assert_eq!(diff_text("Projektplan", "Projektplan 2027"), splice(11, 0, " 2027"));
    assert_eq!(diff_text("abcdef", "abXef"), splice(2, 2, "X"));
    assert_eq!(diff_text("aaa", "aa"), splice(2, 1, ""));
    assert_eq!(diff_text("same", "same"), None);
    assert_eq!(diff_text("x😀", "x😁"), splice(1, 2, "😁"));
}

// ts: ChangeDocNestedEdits › getFieldType tells the stored types apart, also inside changeDoc
#[test]
fn field_types() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(
        &db,
        json!({ "title": "Plan", "status": atomic("open"), "votes": counter(1), "due": timestamp(parse_iso("2027-01-15T00:00:00Z").unwrap()),
            "amount": 12.5, "done": false, "none": null, "blob": bytes(&[1, 2]), "tags": ["a"], "meta": { "owner": "Jane" } }),
    );
    let spans = json!([{ "type": "block", "value": { "type": "p" } }, { "type": "text", "value": "Hallo" }]);
    rich(&db, &mut doc, json!({ "path": ["meta", "content"], "spans": spans })).unwrap();
    let doc2 = db.get(&doc.id).unwrap();
    for (field, kind) in [
        ("title", FieldType::Text),
        ("status", FieldType::Atomic),
        ("votes", FieldType::Counter),
        ("due", FieldType::Timestamp),
        ("amount", FieldType::Number),
        ("done", FieldType::Boolean),
        ("none", FieldType::Null),
        ("blob", FieldType::Bytes),
        ("tags", FieldType::List),
        ("meta", FieldType::Map),
    ] {
        assert_eq!(doc2.field_type(field).unwrap(), Some(kind), "{field}");
    }
    assert_eq!(doc2.field_type(path!["meta", "content"]).unwrap(), Some(FieldType::RichText));
    assert_eq!(doc2.field_type(path!["tags", 0]).unwrap(), Some(FieldType::Text));
    assert_eq!(doc2.field_type("missing").unwrap(), None);
    assert_eq!(doc2.field_type(path!["title", "x"]).unwrap(), None);
    db.edit(&mut doc, |d| {
        assert_eq!(d.field_type(path!["meta", "content"])?, Some(FieldType::RichText));
        d.increment("votes", 1)?;
        assert_eq!(d.field_type("votes")?, Some(FieldType::Counter));
        d.set("status", "closed")?;
        assert_eq!(d.field_type("status")?, Some(FieldType::Text));
        d.set("kind", atomic("task"))?;
        assert_eq!(d.field_type("kind")?, Some(FieldType::Atomic));
        d.set(path!["meta", "content"], "plain now")?;
        assert_eq!(d.field_type(path!["meta", "content"])?, Some(FieldType::Text));
        d.push("tags", json!({ "n": 1 }))?;
        assert_eq!(d.field_type(path!["tags", 1])?, Some(FieldType::Map));
        d.remove("amount")?;
        assert_eq!(d.field_type("amount")?, None);
        Ok(())
    })
    .unwrap();
    let after = db.get(&doc.id).unwrap();
    let kinds = ["status", "kind", "votes"].map(|f| after.field_type(f).unwrap().unwrap());
    assert_eq!(kinds, [FieldType::Text, FieldType::Atomic, FieldType::Counter]);
    assert_eq!(read(&db, &doc.id)["votes"], 2);
}

// ts: ChangeDocNestedEdits › concurrent push, nested edits and updateText merge
#[test]
fn two_devices() {
    let (t, a);
    t = tenant();
    let b = second_device(&t);
    a = main_db(&t);
    let b = main_db(&b);
    let mut one = new_doc(&a, json!({ "title": "Projektplan", "tags": ["start"], "meta": { "owner": "?" }, "state": "neu" }));
    pull(&b, &a);
    let mut two = b.get(&one.id).unwrap();
    a.edit(&mut one, |d| {
        d.push("tags", "karsten")?;
        d.update_text("title", "Projektplan 2027")?;
        d.set(path!["meta", "status"], "in Arbeit")?;
        d.set("state", "Karsten")
    })
    .unwrap();
    b.edit(&mut two, |d| {
        d.push("tags", "jane")?;
        d.update_text("title", "Neuer Projektplan")?;
        d.set(path!["meta", "owner"], "Jane")?;
        d.set("state", "Jane")
    })
    .unwrap();
    pull(&b, &a);
    pull(&a, &b);
    let v = read(&a, &one.id);
    assert_eq!(read(&b, &one.id), v);
    assert_eq!(v["title"], "Neuer Projektplan 2027");
    let mut tags: Vec<&str> = v["tags"].as_array().unwrap().iter().map(|t| t.as_str().unwrap()).collect();
    assert_eq!(tags[0], "start");
    tags.sort();
    assert_eq!(tags, ["jane", "karsten", "start"]);
    assert_eq!(v["meta"], json!({ "owner": "Jane", "status": "in Arbeit" }));
    assert!(["Karsten", "Jane"].contains(&v["state"].as_str().unwrap()));
}

// ts: StringWrites › assigning a string to a text field stores only the change, and it stays text
// ts: StringWrites › applyJsonPatch set and applyDocumentUpdate set edit existing long text the same way
// ts: StringWrites › a short string assigned to a text field still replaces it as a whole
#[test]
fn long_text_stores_the_difference() {
    let t = tenant();
    let db = main_db(&t);
    let body = "Lorem ipsum dolor sit amet. ".repeat(1000);
    let (title, note) = ("Projektplan 2026 ".repeat(100), "Notiz ".repeat(300));
    let mut doc = new_doc(&db, json!({ "body": body, "title": title, "note": note, "state": "open" }));
    let new = format!("{body}Ende.");
    db.edit(&mut doc, |d| d.set("body", new.as_str())).unwrap();
    assert!(last_change(&db, &doc.id).raw_bytes().len() < 500);
    let mut after = db.get(&doc.id).unwrap();
    assert_eq!(after.get("body").unwrap().unwrap(), new.as_str());
    assert_eq!(after.field_type("body").unwrap(), Some(FieldType::Text));
    json_patch(&db, &mut after, json!({ "textSplice": [{ "path": ["body"], "index": 0, "deleteCount": 5, "insert": "Hallo" }] })).unwrap();
    assert_eq!(read(&db, &doc.id)["body"], format!("Hallo{}", &new[5..]));

    json_patch(&db, &mut doc, json!({ "set": [{ "path": ["title"], "value": format!("{title}2027") }] })).unwrap();
    assert!(last_change(&db, &doc.id).raw_bytes().len() < 300);
    update(&db, &mut doc, json!({ "set": { "note": format!("{note}mehr") } })).unwrap();
    assert!(last_change(&db, &doc.id).raw_bytes().len() < 300);
    let v = read(&db, &doc.id);
    assert_eq!((v["title"].as_str().unwrap(), v["note"].as_str().unwrap()), (&*format!("{title}2027"), &*format!("{note}mehr")));
    assert_eq!(doc.field_type("title").unwrap(), Some(FieldType::Text));
    assert_eq!(doc.field_type("note").unwrap(), Some(FieldType::Text));

    let id = |d: &Document| d.am.get(automerge::ROOT, "state").unwrap().unwrap().1;
    let before = id(&doc);
    db.edit(&mut doc, |d| d.set("state", "in progress")).unwrap();
    assert_ne!(id(&doc), before);
    assert_eq!(read(&db, &doc.id)["state"], "in progress");
}

// ts: StringWrites › a large plain string is stored atomic, MindooValue.text keeps it collaborative
// ts: StringWrites › MindooValue.text writes over an atomic field as new text
#[test]
fn large_strings() {
    let t = tenant();
    let db = main_db(&t);
    let big = |c: &str| c.repeat(LARGE_STRING + 10);
    let mut doc = new_doc(&db, json!({ "blob": big("a"), "essay": text(big("b")), "small": "klein", "status": atomic("open") }));
    let kinds = |d: &Document, f: [&str; 3]| f.map(|f| d.field_type(f).unwrap().unwrap());
    assert_eq!(kinds(&doc, ["blob", "essay", "small"]), [FieldType::Atomic, FieldType::Text, FieldType::Text]);
    assert_eq!(read(&db, &doc.id)["blob"], big("a"));
    db.edit(&mut doc, |d| d.set("essay", big("b") + "!")).unwrap();
    assert!(last_change(&db, &doc.id).raw_bytes().len() < 500);
    db.edit(&mut doc, |d| {
        d.set("blob", big("c"))?;
        d.set("fresh", big("d"))?;
        d.set("nested", json!({ "inner": big("e") }))?;
        // Copied with its type.
        let essay = d.typed("essay")?.unwrap();
        d.set("copy", essay)
    })
    .unwrap();
    let after = db.get(&doc.id).unwrap();
    assert_eq!(kinds(&after, ["essay", "copy", "blob"]), [FieldType::Text, FieldType::Text, FieldType::Atomic]);
    assert_eq!(after.field_type("fresh").unwrap(), Some(FieldType::Atomic));
    assert_eq!(after.field_type(path!["nested", "inner"]).unwrap(), Some(FieldType::Atomic));
    assert_eq!(read(&db, &doc.id)["fresh"], big("d"));

    db.edit(&mut doc, |d| d.set("status", text("now text"))).unwrap();
    assert_eq!(doc.field_type("status").unwrap(), Some(FieldType::Text));
    assert!(check(&json!({ "$mindoo": "text", "value": 1 })).is_err());
}

// ts: Counter › creates a counter from a typed value and reads it as a plain number
// ts: Counter › sums increments authored against the same stale heads
// ts: Counter › creates counters through JSON patch set values
// ts: Counter › initializes a missing counter from counterIncrement
// ts: Counter › rejects incrementing a plain number
// ts: Counter › rejects non-integer counter amounts
// ts: Counter › assigns and increments counters inside changeDoc
// ts: Counter › reads top-level counters as numbers inside changeDoc
#[test]
fn counters() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(&db, json!({ "title": "Stats", "stats": { "views": counter(5) }, "votes": counter(10), "plain": 4 }));
    assert_eq!(read(&db, &doc.id)["stats"], json!({ "views": 5 }));

    let base = doc.heads();
    json_patch(&db, &mut doc, json!({ "baseHeads": base, "counterIncrement": [{ "path": ["votes"], "delta": 3 }] })).unwrap();
    json_patch(&db, &mut doc, json!({ "baseHeads": base, "counterIncrement": [{ "path": ["votes"], "delta": -1 }] })).unwrap();
    assert_eq!(doc.get("votes").unwrap(), Some(json!(12)));
    assert_eq!(read(&db, &doc.id)["votes"], 12);

    json_patch(&db, &mut doc, json!({ "set": [{ "path": ["likes"], "value": counter(0) }] })).unwrap();
    json_patch(&db, &mut doc, json!({ "counterIncrement": [{ "path": ["likes"], "delta": 4 }, { "path": ["fresh"], "delta": 2 }] }))
        .unwrap();
    assert_eq!((doc.get("likes").unwrap(), doc.get("fresh").unwrap()), (Some(json!(4)), Some(json!(2))));

    let inc = |path: &str, delta: Value| json!({ "counterIncrement": [{ "path": [path], "delta": delta }] });
    assert!(why(json_patch(&db, &mut doc, inc("plain", json!(1)))).contains("non-counter"));
    assert!(why(json_patch(&db, &mut doc, inc("n", json!(0.5)))).contains("safe integer"));
    assert!(why(check(&json!({ "$mindoo": "counter", "value": null }))).contains("safe integer"));
    let half = json!({ "set": [{ "path": ["n"], "value": { "$mindoo": "counter", "value": 1.5 } }] });
    assert!(why(json_patch(&db, &mut doc, half)).contains("safe integer"));

    db.edit(&mut doc, |d| d.set("inventory", json!({ "name": "Widget", "stock": counter(100) }))).unwrap();
    db.edit(&mut doc, |d| {
        d.increment(path!["inventory", "stock"], -3)?;
        d.increment(path!["inventory", "stock"], -2)?;
        assert_eq!(d.get("votes")?, Some(json!(12)));
        d.increment("orders", 1)
    })
    .unwrap();
    let v = read(&db, &doc.id);
    assert_eq!((&v["inventory"], &v["orders"]), (&json!({ "name": "Widget", "stock": 95 }), &json!(1)));
}

// ts: TypedValues › stores atomic strings from createDocument, set and listInsert and reads them as strings
// ts: TypedValues › replaces atomic strings as a whole on concurrent writes
// ts: TypedValues › merges concurrent writes to plain text character by character (contrast)
// ts: TypedValues › assigns typed values inside changeDoc
#[test]
fn atomic_strings() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc =
        new_doc(&db, json!({ "status": atomic("open"), "task": { "title": "Write docs", "id": atomic("task-42") }, "text": "open" }));
    let p = json!({ "set": [{ "path": ["owner"], "value": atomic("u-1") }],
        "listInsert": [{ "path": ["tags"], "index": 0, "values": [atomic("docs"), "free text"] }] });
    json_patch(&db, &mut doc, p).unwrap();
    let v = read(&db, &doc.id);
    assert_eq!(v["task"], json!({ "title": "Write docs", "id": "task-42" }));
    assert_eq!((&v["status"], &v["owner"], &v["tags"]), (&json!("open"), &json!("u-1"), &json!(["docs", "free text"])));
    assert_eq!(doc.field_type(path!["tags", 0]).unwrap(), Some(FieldType::Atomic));

    let base = doc.heads();
    for new in ["closed", "blocked"] {
        let p = json!({ "baseHeads": base, "set": [{ "path": ["status"], "value": atomic(new) }],
            "textSplice": [{ "path": ["text"], "index": 0, "deleteCount": 4, "insert": new }] });
        json_patch(&db, &mut doc, p).unwrap();
    }
    let v = read(&db, &doc.id);
    assert!(["closed", "blocked"].contains(&v["status"].as_str().unwrap()));
    assert!(!["closed", "blocked"].contains(&v["text"].as_str().unwrap()));

    let order = json!({ "note": "urgent", "sku": atomic("SKU-1"), "placedAt": timestamp(1700000000000) });
    db.edit(&mut doc, |d| d.set("order", order.clone())).unwrap();
    let v = read(&db, &doc.id);
    assert_eq!(v["order"], json!({ "note": "urgent", "sku": "SKU-1", "placedAt": "2023-11-14T22:13:20.000Z" }));
}

// ts: TypedValues › stores timestamps from Dates, epoch millis and ISO strings and reads them as Dates
// ts: TypedValues › returns Dates from getData whose methods work
// ts: TypedValues › rejects malformed typed values and unknown tags
#[test]
fn timestamps() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(&db, json!({ "createdAt": timestamp(1700000000000), "at": timestamp(0) }));
    let typed = |v: Value| json!({ "$mindoo": "timestamp", "value": v });
    let p = json!({ "set": [{ "path": ["meta", "dueAt"], "value": typed(json!("2026-10-01T12:00:00.000Z")) },
        { "path": ["meta", "doneAt"], "value": typed(json!(1767225600000i64)) }] });
    json_patch(&db, &mut doc, p).unwrap();
    let v = read(&db, &doc.id);
    assert_eq!(v["createdAt"], "2023-11-14T22:13:20.000Z");
    assert_eq!(v["at"], "1970-01-01T00:00:00.000Z");
    assert_eq!(v["meta"], json!({ "dueAt": "2026-10-01T12:00:00.000Z", "doneAt": "2026-01-01T00:00:00.000Z" }));

    let set = |v: Value| json!({ "set": [{ "path": ["x"], "value": v }] });
    assert!(why(json_patch(&db, &mut doc, set(typed(json!("nope"))))).contains("ISO 8601"));
    assert!(why(json_patch(&db, &mut doc, set(json!({ "nested": { "$mindoo": "whatever" } })))).contains("reserved"));
    let bad = json!({ "id": { "$mindoo": "atomic", "value": 1 } });
    let created = db.create_doc(NewDoc { values: bad.as_object().unwrap().clone(), ..Default::default() });
    assert!(why(created).contains("string value"));
    let deep = (0..200).fold(json!(1), |v, _| json!([v]));
    assert!(why(db.edit(&mut doc, |d| d.set("x", deep))).contains("nested too deeply"));
}

#[test]
fn dates() {
    for (s, ms) in [
        ("1970-01-01T00:00:00.000Z", 0),
        ("1969-12-31T23:59:59.999Z", -1),
        ("2024-02-29T12:30:45.120Z", 1709209845120),
        ("0001-01-01T00:00:00.000Z", -62135596800000),
        ("+275760-09-13T00:00:00.000Z", 8640000000000000),
        ("-271821-04-20T00:00:00.000Z", -8640000000000000),
    ] {
        assert_eq!(iso(ms), s);
        assert_eq!(parse_iso(s), Some(ms), "{s}");
    }
    assert_eq!(parse_iso("2024-02-29"), parse_iso("2024-02-29T00:00Z"));
    assert_eq!(parse_iso("2024-01-01T01:00:00+01:00"), parse_iso("2023-12-31T19:00:00.0-0500"));
    assert_eq!(parse_iso("2024-01-01T24:00Z"), parse_iso("2024-01-02"));
    for bad in ["", "2023-02-29", "2024-13-01", "2024-01-01T25:00Z", "2024-01-01T10:60Z", "2024-01-01Tnoon", "2024-01-01T10:00Zx", "über"]
    {
        assert_eq!(parse_iso(bad), None, "{bad}");
    }
}

// ts: TypedValues › keeps text cursors attached to their character while text is inserted before them
// ts: TypedValues › resolves a cursor whose character was deleted to where it used to be
// ts: TypedValues › resolves move: "before" cursors towards the start when their character is deleted
// ts: TypedValues › creates and resolves cursors at historical heads
// ts: TypedValues › rejects cursors on non-text fields
#[test]
fn text_cursors() {
    let t = tenant();
    let db = main_db(&t);
    let splice = |i: usize, n: usize, s: &str| json!({ "textSplice": [{ "path": ["body"], "index": i, "deleteCount": n, "insert": s }] });
    let mut doc = new_doc(&db, json!({ "body": "hello world", "id": atomic("abc"), "count": 3 }));
    let c = doc.cursors("body", &[At::Index(6), At::Start, At::End], Move::After, None).unwrap();
    json_patch(&db, &mut doc, splice(0, 0, ">> ")).unwrap();
    json_patch(&db, &mut doc, splice(14, 0, "!")).unwrap();
    assert_eq!(doc.get("body").unwrap(), Some(json!(">> hello world!")));
    assert_eq!(doc.resolve_cursors("body", &c, None).unwrap(), [9, 0, 15]);

    let mut doc = new_doc(&db, json!({ "body": "hello world" }));
    let c = doc.cursors("body", &[At::Index(8)], Move::After, None).unwrap();
    json_patch(&db, &mut doc, splice(5, 6, "")).unwrap();
    assert_eq!(doc.resolve_cursors("body", &c, None).unwrap(), [5]);

    let mut doc = new_doc(&db, json!({ "body": "abcdef" }));
    let after = doc.cursors("body", &[At::Index(2)], Move::After, None).unwrap();
    let before = doc.cursors("body", &[At::Index(2)], Move::Before, None).unwrap();
    json_patch(&db, &mut doc, splice(1, 3, "")).unwrap();
    assert_eq!(doc.get("body").unwrap(), Some(json!("aef")));
    assert_eq!(doc.resolve_cursors("body", &after, None).unwrap(), [1]);
    assert_eq!(doc.resolve_cursors("body", &before, None).unwrap(), [0]);
    assert!(serde_json::from_value::<Move>(json!("sideways")).is_err());

    let mut doc = new_doc(&db, json!({ "body": "abc", "id": atomic("abc"), "count": 3 }));
    let old = doc.heads();
    json_patch(&db, &mut doc, splice(0, 0, "xyz")).unwrap();
    let c = doc.cursors("body", &[At::Index(1)], Move::After, Some(&old)).unwrap();
    assert_eq!(doc.resolve_cursors("body", &c, Some(&old)).unwrap(), [1]);
    assert_eq!(doc.resolve_cursors("body", &c, None).unwrap(), [4]);
    for field in ["id", "count", "missing"] {
        assert!(why(doc.cursors(field, &[At::Index(0)], Move::After, None)).contains("text field"), "{field}");
    }
}

// ts: TypedValues › keeps cursors stable across replicas that edit concurrently and sync
#[test]
fn cursors_on_two_devices() {
    let t = tenant();
    let b = second_device(&t);
    let (a, b) = (main_db(&t), main_db(&b));
    let mut one = new_doc(&a, json!({ "body": "The quick fox" }));
    let c = one.cursors("body", &[At::Index(4), At::Index(9), At::Index(8)], Move::After, None).unwrap();
    pull(&b, &a);
    let mut two = b.get(&one.id).unwrap();
    let splice = |i: usize, s: &str| json!({ "textSplice": [{ "path": ["body"], "index": i, "deleteCount": 0, "insert": s }] });
    json_patch(&a, &mut one, splice(0, "Look: ")).unwrap();
    json_patch(&b, &mut two, splice(9, " brown")).unwrap();
    pull(&a, &b);
    pull(&b, &a);
    let (one, two) = (a.get(&one.id).unwrap(), b.get(&one.id).unwrap());
    let body = "Look: The quick brown fox";
    assert_eq!((one.get("body").unwrap().unwrap(), two.get("body").unwrap().unwrap()), (json!(body), json!(body)));
    let at = one.resolve_cursors("body", &c, None).unwrap();
    assert_eq!(two.resolve_cursors("body", &c, None).unwrap(), at);
    assert_eq!(&body[at[0]..at[1]], "quick brown");
    assert_eq!(&body[at[0]..=at[2]], "quick");
}

// ts: JsonPatch › applies stale-head list inserts without dropping concurrent document fields
// ts: JsonPatch › creates the target array when listInsert points at a missing field
// ts: JsonPatch › treats unset of a missing nested path as a no-op
// ts: JsonPatch › rejects listInsert when the target path resolves to a non-array value
// ts: JsonPatch › merges two stale-head list inserts into the same order array
// ts: JsonPatch › merges stale-head text splices inside nested JSON values
#[test]
fn json_patches() {
    let t = tenant();
    let db = main_db(&t);
    let sheet = json!({ "teamgrid": { "workbook": { "worksheetsById": { "sheet_1": { "rowOrder": ["row_1"] } } } } });
    let mut doc = new_doc(&db, sheet);
    let base = doc.heads();
    db.change(&mut doc, &[("subject", json!("Concurrent rename"))]).unwrap();
    let at = |list: &str| json!(["teamgrid", "workbook", "worksheetsById", "sheet_1", list]);
    for (list, index, id) in [("rowOrder", 1, "row_2"), ("chartOrder", 0, "chart_1")] {
        json_patch(&db, &mut doc, json!({ "baseHeads": base, "listInsert": [{ "path": at(list), "index": index, "values": [id] }] }))
            .unwrap();
    }
    let v = read(&db, &doc.id);
    assert_eq!(v["subject"], "Concurrent rename");
    let sheet = &v["teamgrid"]["workbook"]["worksheetsById"]["sheet_1"];
    assert_eq!(*sheet, json!({ "rowOrder": ["row_1", "row_2"], "chartOrder": ["chart_1"] }));

    json_patch(
        &db,
        &mut doc,
        json!({ "unset": [{ "path": ["bodySketch", "masks", "img", "stroke"] }, { "path": ["subject", "x", "y"] }] }),
    )
    .unwrap();
    assert_eq!(read(&db, &doc.id), v);
    let wrong = json!({ "listInsert": [{ "path": ["subject"], "index": 0, "values": ["nope"] }] });
    assert!(why(json_patch(&db, &mut doc, wrong)).contains("non-array value"));
    let through = json!({ "set": [{ "path": ["subject", "x"], "value": 1 }] });
    assert!(why(json_patch(&db, &mut doc, through)).contains("non-object path segment 'subject'"));
    assert!(why(json_patch(&db, &mut doc, json!({}))).contains("at least one operation"));

    let mut doc = new_doc(&db, json!({ "rowOrder": ["row_1"], "bodyDoc": { "version": 2, "blocks": [{ "id": "p1", "text": "Hello" }] } }));
    let base = doc.heads();
    for (row, index, insert) in [("row_2", 5, " A"), ("row_3", 0, "B ")] {
        let p = json!({ "baseHeads": base, "listInsert": [{ "path": ["rowOrder"], "index": 1, "values": [row] }],
            "textSplice": [{ "path": ["bodyDoc", "blocks", 0, "text"], "index": index, "deleteCount": 0, "insert": insert }] });
        json_patch(&db, &mut doc, p).unwrap();
    }
    let v = read(&db, &doc.id);
    assert_eq!(v["bodyDoc"]["blocks"][0]["text"], "B Hello A");
    let rows = v["rowOrder"].as_array().unwrap();
    assert!(rows[0] == "row_1" && rows.contains(&json!("row_2")) && rows.contains(&json!("row_3")));
}

// ts: LargeNumbers › keeps them as numbers through applyDocumentUpdate (set and JSON patch)
// ts: LargeNumbers › keeps them as numbers in new documents and list inserts
// ts: LargeNumbers › keeps them as numbers through changeDoc
#[test]
fn large_numbers() {
    let t = tenant();
    let db = main_db(&t);
    let big = json!({ "huge": 1e20, "negative": -1e20, "max": f64::MAX, "safe": 9007199254740991i64, "whole": 2 });
    let mut doc = new_doc(&db, json!({ "nested": { "list": [1e21] } }));
    update(
        &db,
        &mut doc,
        json!({ "set": big, "json": { "set": [{ "path": ["patched"], "value": 2e25 }],
        "listInsert": [{ "path": ["nested", "list"], "index": 1, "values": [3e22, { "deep": -4e23 }] }] } }),
    )
    .unwrap();
    let mut all = big.clone();
    all["patched"] = json!(2e25);
    all["nested"] = json!({ "list": [1e21, 3e22, { "deep": -4e23 }] });
    assert_eq!(read(&db, &doc.id), all);

    let mut doc = new_doc(&db, json!({}));
    let fields: Vec<(&str, Value)> = big.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    db.change(&mut doc, &fields).unwrap();
    assert_eq!(read(&db, &doc.id), big);
    // JavaScript has one kind of number.
    db.change(&mut doc, &[("whole", json!(2.0))]).unwrap();
    assert_eq!(read(&db, &doc.id)["whole"], json!(2));
}

// ts: TextPatch › applies stale-head text edits without overwriting newer document fields
// ts: TextPatch › merges two stale-head text edits into one visible body
#[test]
fn text_patches() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(&db, json!({ "body": "Hello world" }));
    let base = doc.heads();
    db.change(&mut doc, &[("title", json!("Concurrent title"))]).unwrap();
    let edit = |i: usize, s: &str| json!({ "path": ["body"], "baseHeads": base, "edits": [{ "index": i, "deleteCount": 0, "insert": s }] });
    edits(&db, &mut doc, edit(6, "collaborative ")).unwrap();
    assert_eq!(read(&db, &doc.id), json!({ "body": "Hello collaborative world", "title": "Concurrent title" }));
    edits(&db, &mut doc, edit(11, " from one")).unwrap();
    edits(&db, &mut doc, edit(11, " from two")).unwrap();
    let body = read(&db, &doc.id)["body"].as_str().unwrap().to_string();
    assert!(body.contains("from one") && body.contains("from two"), "{body}");
    // Positions count UTF-16 units.
    let mut doc = new_doc(&db, json!({ "body": "a😀b" }));
    edits(&db, &mut doc, json!({ "path": ["body"], "edits": [{ "index": 3, "deleteCount": 1, "insert": "ü" }] })).unwrap();
    assert_eq!(read(&db, &doc.id)["body"], "a😀ü");
}

fn block() -> Value {
    json!({ "type": "block", "value": { "type": "p" } })
}
fn run(s: &str) -> Value {
    json!({ "type": "text", "value": s })
}

// ts: RichTextPatch › applies ordered span snapshots at the supplied base heads
// ts: RichTextPatch › rejects patches that include both spans and spansSequence
// ts: RichTextPatch › applies positional rich-text steps at the supplied base heads
// ts: RichTextPatch › merges concurrent rich-text splices from the same base heads
// ts: RichTextPatch › applies a snapshot sequence at older base heads on top of a concurrent edit
// ts: RichTextPatch › rejects empty positional rich-text steps
#[test]
fn rich_text() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(&db, json!({ "body": "Hello" }));
    let base = doc.heads();
    db.change(&mut doc, &[("subject", json!("Concurrent metadata"))]).unwrap();
    let sequence = json!([[run("XHello")], [run("XYHello")]]);
    rich(&db, &mut doc, json!({ "path": ["body"], "baseHeads": base, "spansSequence": sequence })).unwrap();
    assert_eq!(read(&db, &doc.id), json!({ "body": "XYHello", "subject": "Concurrent metadata" }));
    let both = json!({ "path": ["body"], "spans": [run("Hi")], "spansSequence": [[run("Hi")]] });
    assert!(why(rich(&db, &mut doc, both)).contains("exactly one of spans or spansSequence"));

    let step = |i: usize, s: &str, base: &[String]| json!({ "path": ["body"], "baseHeads": base, "steps": [{ "type": "splice", "index": i, "deleteCount": 0, "insert": s }] });
    let mut doc = new_doc(&db, json!({ "body": "Hello" }));
    let base = doc.heads();
    db.change(&mut doc, &[("subject", json!("Concurrent metadata"))]).unwrap();
    for (i, s) in [(0, "X"), (5, " from A"), (5, " from B")] {
        steps(&db, &mut doc, step(i, s, &base)).unwrap();
    }
    let v = read(&db, &doc.id);
    let body = v["body"].as_str().unwrap();
    assert!(body.starts_with("XHello") && body.contains(" from A") && body.contains(" from B"), "{body}");
    assert_eq!(v["subject"], "Concurrent metadata");
    assert!(why(steps(&db, &mut doc, json!({ "path": ["body"], "steps": [] }))).contains("steps must be a non-empty array"));

    let mut doc = new_doc(&db, json!({ "body": "Hello" }));
    let base = doc.heads();
    steps(&db, &mut doc, step(5, " there", &base)).unwrap();
    rich(&db, &mut doc, json!({ "path": ["body"], "baseHeads": base, "spansSequence": sequence })).unwrap();
    assert_eq!(read(&db, &doc.id)["body"], "XYHello there");
}

// ts: RichTextPatch › keeps a concurrent edit when a snapshot arrives at older base heads
#[test]
fn rich_text_keeps_edits_of_others() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(&db, json!({}));
    rich(&db, &mut doc, json!({ "path": ["body"], "spans": [block(), run("Hello world")] })).unwrap();
    let base = doc.heads();
    let brave =
        json!({ "path": ["body"], "baseHeads": base, "steps": [{ "type": "splice", "index": 7, "deleteCount": 0, "insert": "brave " }] });
    steps(&db, &mut doc, brave).unwrap();
    let bold = json!({ "type": "text", "value": "Hello world!", "marks": { "b": true } });
    rich(&db, &mut doc, json!({ "path": ["body"], "baseHeads": base, "spans": [block(), bold] })).unwrap();
    assert_eq!(read(&db, &doc.id)["body"], "\u{fffc}Hello brave world!");
    let joined: String = doc
        .spans("body")
        .unwrap()
        .iter()
        .filter_map(|s| if let RichSpan::Text { value, .. } = s { Some(value.as_str()) } else { None })
        .collect();
    assert_eq!(joined, "Hello brave world!");
}

/// What goes in comes out: blocks with every kind of value, and marks.
#[test]
fn spans_round_trip() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(&db, json!({}));
    let im = json!({ "type": "immutableString", "value": "im" });
    let spans = json!([
        { "type": "block", "value": { "type": "p", "n": 1, "f": 1.5, "l": ["a", im], "i": im, "z": null, "o": { "x": true } } },
        { "type": "text", "value": "Hé", "marks": { "bold": true, "size": 3, "font": "Arial" } },
        { "type": "text", "value": " plain" }
    ]);
    rich(&db, &mut doc, json!({ "path": ["b"], "spans": spans, "updateSpansConfig": { "defaultExpand": "none" } })).unwrap();
    assert_eq!(serde_json::to_value(db.get(&doc.id).unwrap().spans("b").unwrap()).unwrap(), spans);
    let bad = json!({ "path": ["b"], "spans": [{ "type": "text", "value": "x", "marks": { "q": { "a": 1 } } }] });
    assert!(why(rich(&db, &mut doc, bad)).contains("mark 'q'"));

    let marks = json!({ "textMark": [{ "path": ["b"], "index": 1, "length": 1, "marks": { "q": "x" } }],
        "textUnmark": [{ "path": ["b"], "index": 1, "length": 2, "names": ["bold"] }] });
    json_patch(&db, &mut doc, marks).unwrap();
    let RichSpan::Text { value, marks } = &doc.spans("b").unwrap()[1] else { panic!() };
    assert_eq!((value.as_str(), json!(marks)), ("H", json!({ "size": 3, "font": "Arial", "q": "x" })));
}

// ts: DocumentUpdate › applies a move and two text edits as one change
// ts: DocumentUpdate › merges with a concurrent edit when written at older heads
// ts: DocumentUpdate › applies nothing when one part fails
// ts: DocumentUpdate › rejects parts with different base heads
#[test]
fn document_updates() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(&db, json!({}));
    let first = json!({ "json": { "set": [{ "path": ["shape", "x"], "value": 1 }, { "path": ["shape", "y"], "value": 1 }] },
        "richText": [{ "path": ["a"], "spans": [block(), run("Alpha")] }, { "path": ["b"], "spans": [block(), run("Beta")] }] });
    update(&db, &mut doc, first).unwrap();
    let (heads, before) = (doc.heads(), doc.am.get_changes(&[]).len());
    let insert = |i: usize, s: &str| json!([{ "type": "splice", "index": i, "deleteCount": 0, "insert": s }]);
    let second = json!({ "json": { "baseHeads": heads, "set": [{ "path": ["shape", "x"], "value": 42 }] },
        "richTextSteps": [{ "path": ["a"], "baseHeads": heads, "steps": insert(6, "!") }, { "path": ["b"], "baseHeads": heads, "steps": insert(1, "The ") }] });
    update(&db, &mut doc, second).unwrap();
    assert_eq!(doc.am.get_changes(&[]).len(), before + 1);
    assert_eq!(read(&db, &doc.id), json!({ "shape": { "x": 42, "y": 1 }, "a": "\u{fffc}Alpha!", "b": "\u{fffc}The Beta" }));

    let mut doc = new_doc(&db, json!({ "count": 3 }));
    rich(&db, &mut doc, json!({ "path": ["body"], "spans": [block(), run("Hello world")] })).unwrap();
    let base = doc.heads();
    steps(&db, &mut doc, json!({ "path": ["body"], "baseHeads": base, "steps": insert(7, "brave ") })).unwrap();
    let before = doc.am.get_changes(&[]).len();
    let late = json!({ "set": { "title": "Greeting" }, "json": { "baseHeads": base, "set": [{ "path": ["meta", "edited"], "value": true }] },
        "richText": [{ "path": ["body"], "baseHeads": base, "spans": [block(), run("Hello world!")] }] });
    update(&db, &mut doc, late).unwrap();
    assert_eq!(doc.am.get_changes(&[]).len(), before + 1);
    let v = json!({ "body": "\u{fffc}Hello brave world!", "title": "Greeting", "meta": { "edited": true }, "count": 3 });
    assert_eq!(read(&db, &doc.id), v);

    let heads = doc.heads();
    let half =
        json!({ "json": { "set": [{ "path": ["moved"], "value": true }] }, "richText": [{ "path": ["count"], "spans": [run("x")] }] });
    assert!(why(update(&db, &mut doc, half)).contains("non-string value"));
    assert_eq!(doc.heads(), heads);
    assert_eq!(doc.get("moved").unwrap(), None);
    assert_eq!(read(&db, &doc.id), v);

    let mixed = json!({ "json": { "baseHeads": base, "set": [{ "path": ["a"], "value": 1 }] },
        "text": [{ "path": ["title"], "baseHeads": heads, "edits": [{ "index": 0, "deleteCount": 0, "insert": "y" }] }] });
    assert!(why(update(&db, &mut doc, mixed)).contains("share their baseHeads"));
}

/// One update as one entry; what the document says is what is read again.
fn as_one(db: &Db, start: Value, u: Value) -> Value {
    let mut doc = new_doc(db, start);
    let before = entries(db, &doc.id);
    update(db, &mut doc, u).unwrap();
    assert_eq!(entries(db, &doc.id), before + 1);
    assert_eq!(doc.to_json().unwrap(), db.get(&doc.id).unwrap().to_json().unwrap());
    read(db, &doc.id)
}

// ts: DocumentUpdateMixedKinds › applies fields, every JSON operation, text and rich text as one store entry
// ts: DocumentUpdateMixedKinds › writes the change even when every part targets a different nested level of one object
#[test]
fn all_kinds_at_once() {
    let t = tenant();
    let db = main_db(&t);
    let start = json!({ "old": "remove me", "count": counter(1), "list": [1, 2, 3], "body": "Hello", "marked": "bold me", "steps": "x" });
    let all = json!({
        "set": { "title": "Title", "status": atomic("open") },
        "unset": ["old"],
        "json": {
            "set": [{ "path": ["meta", "edited"], "value": true }],
            "unset": [{ "path": ["meta", "missing"] }],
            "listDelete": [{ "path": ["list"], "index": 0, "deleteCount": 1 }],
            "listInsert": [{ "path": ["list"], "index": 2, "values": [4] }],
            "textSplice": [{ "path": ["body"], "index": 5, "deleteCount": 0, "insert": " world" }],
            "textMark": [{ "path": ["marked"], "index": 0, "length": 4, "marks": { "bold": true } }],
            "counterIncrement": [{ "path": ["count"], "delta": 2 }]
        },
        "text": [{ "path": ["notes"], "edits": [{ "index": 0, "deleteCount": 0, "insert": "note" }] }],
        "richText": [{ "path": ["rt"], "spans": [block(), run("Alpha!")] }],
        "richTextSteps": [{ "path": ["steps"], "steps": [{ "type": "splice", "index": 1, "deleteCount": 0, "insert": "y" }] }]
    });
    let expected = json!({ "title": "Title", "status": "open", "meta": { "edited": true }, "list": [2, 3, 4], "body": "Hello world",
        "marked": "bold me", "count": 3, "notes": "note", "rt": "\u{fffc}Alpha!", "steps": "xy" });
    assert_eq!(as_one(&db, start, all), expected);

    let nested = json!({
        "json": {
            "set": [{ "path": ["card"], "value": { "title": "", "counters": { "views": counter(0) }, "lines": [] } }],
            "listInsert": [{ "path": ["card", "lines"], "index": 0, "values": ["a", "b"] }],
            "counterIncrement": [{ "path": ["card", "counters", "views"], "delta": 5 }]
        },
        "text": [{ "path": ["card", "title"], "edits": [{ "index": 0, "deleteCount": 0, "insert": "Hi" }] }],
        "richText": [{ "path": ["card", "body"], "spans": [block(), run("Body")] }]
    });
    let card = json!({ "card": { "title": "Hi", "counters": { "views": 5 }, "lines": ["a", "b"], "body": "\u{fffc}Body" } });
    assert_eq!(as_one(&db, json!({}), nested), card);
}

// ts: DocumentUpdateMixedKinds › json set wins over a top-level set of the same field
// ts: DocumentUpdateMixedKinds › unset wins over a top-level set of the same field
// ts: DocumentUpdateMixedKinds › json set recreates a field removed by unset
// ts: DocumentUpdateMixedKinds › a text patch edits the value a set assigned in the same update
// ts: DocumentUpdateMixedKinds › a text patch on a field removed by unset starts from an empty text
// ts: DocumentUpdateMixedKinds › json textSplice and a text patch on the same field both apply, json first
// ts: DocumentUpdateMixedKinds › a rich-text snapshot replaces what a text patch wrote to the same field
// ts: DocumentUpdateMixedKinds › rich-text steps apply on top of a rich-text snapshot of the same field
// ts: DocumentUpdateMixedKinds › rich text goes into an object the json part creates
// ts: DocumentUpdateMixedKinds › json listDelete runs before listInsert regardless of how they are listed
// ts: DocumentUpdateMixedKinds › several increments of the same counter add up
// ts: DocumentUpdateMixedKinds › an increment counts on top of a counter the same update creates
// ts: DocumentUpdateMixedKinds › an increment of a field removed by unset starts a new counter at the delta
#[test]
fn one_field_in_several_kinds() {
    let t = tenant();
    let db = main_db(&t);
    let text = |path: &str, i: usize, s: &str| json!([{ "path": [path], "edits": [{ "index": i, "deleteCount": 0, "insert": s }] }]);
    let inc =
        |deltas: &[i64]| json!({ "counterIncrement": deltas.iter().map(|d| json!({ "path": ["count"], "delta": d })).collect::<Vec<_>>() });
    let set = |path: &str, v: Value| json!({ "set": [{ "path": [path], "value": v }] });
    let ten = || json!({ "count": counter(10) });
    let splice = json!({ "textSplice": [{ "path": ["body"], "index": 3, "deleteCount": 0, "insert": "d" }] });
    let step = json!([{ "path": ["body"], "steps": [{ "type": "splice", "index": 5, "deleteCount": 0, "insert": "er" }] }]);
    let body = |s: &str| json!([{ "path": ["body"], "spans": [block(), run(s)] }]);
    for (start, u, expected) in [
        (
            json!({ "title": "start" }),
            json!({ "set": { "title": "from set" }, "json": set("title", json!("from json")) }),
            json!({ "title": "from json" }),
        ),
        (json!({ "title": "start" }), json!({ "set": { "title": "from set" }, "unset": ["title"] }), json!({})),
        (json!({ "title": "start" }), json!({ "unset": ["title"], "json": set("title", json!("again")) }), json!({ "title": "again" })),
        (json!({ "title": "old" }), json!({ "set": { "title": "new" }, "text": text("title", 3, "er") }), json!({ "title": "newer" })),
        (json!({ "title": "old" }), json!({ "unset": ["title"], "text": text("title", 0, "fresh") }), json!({ "title": "fresh" })),
        (json!({ "body": "abc" }), json!({ "json": splice, "text": text("body", 4, "e") }), json!({ "body": "abcde" })),
        (
            json!({ "body": "plain" }),
            json!({ "text": text("body", 5, " text"), "richText": body("Rich") }),
            json!({ "body": "\u{fffc}Rich" }),
        ),
        (json!({}), json!({ "richText": body("Rich"), "richTextSteps": step }), json!({ "body": "\u{fffc}Richer" })),
        (
            json!({}),
            json!({ "json": set("sections", json!([{ "heading": "One" }])),
                "richText": [{ "path": ["sections", 0, "body"], "spans": [block(), run("First")] }] }),
            json!({ "sections": [{ "heading": "One", "body": "\u{fffc}First" }] }),
        ),
        (
            json!({ "list": ["a", "b", "c"] }),
            json!({ "json": { "listInsert": [{ "path": ["list"], "index": 0, "values": ["x"] }], "listDelete": [{ "path": ["list"], "index": 0, "deleteCount": 1 }] } }),
            json!({ "list": ["x", "b", "c"] }),
        ),
        (ten(), json!({ "json": inc(&[5, -2]) }), json!({ "count": 13 })),
        (json!({}), json!({ "set": ten(), "json": inc(&[1]) }), json!({ "count": 11 })),
        (ten(), json!({ "unset": ["count"], "json": inc(&[3]) }), json!({ "count": 3 })),
    ] {
        assert_eq!(as_one(&db, start, u.clone()), expected, "{u}");
    }
}

// ts: DocumentUpdateMixedKinds › rejects the whole update when an increment hits a plain number set in it
// ts: DocumentUpdateMixedKinds › rejects the whole update when a text patch hits a number set in it
// ts: DocumentUpdateMixedKinds › rejects the whole update when json textSplice hits a counter
// ts: DocumentUpdateMixedKinds › rejects the whole update when a text patch hits an atomic string
// ts: DocumentUpdateMixedKinds › rejects the whole update when rich text targets a field the json part made a list
#[test]
fn wrong_kinds_change_nothing() {
    let t = tenant();
    let db = main_db(&t);
    let insert = |path: &str| json!([{ "path": [path], "edits": [{ "index": 0, "deleteCount": 0, "insert": "x" }] }]);
    for (u, error) in [
        (
            json!({ "set": { "title": "changed", "count": 5 }, "json": { "counterIncrement": [{ "path": ["count"], "delta": 1 }] } }),
            "Cannot increment non-counter value at 'count'",
        ),
        (
            json!({ "set": { "other": "changed", "title": 42 }, "text": insert("title") }),
            "Cannot apply text patch to non-string value at 'title'",
        ),
        (
            json!({ "set": { "other": "changed" }, "json": { "textSplice": [{ "path": ["count"], "index": 0, "deleteCount": 0, "insert": "x" }] } }),
            "non-string value at 'count'",
        ),
        (json!({ "set": { "other": "changed" }, "text": insert("status") }), "non-string value at 'status'"),
        (
            json!({ "json": { "set": [{ "path": ["body"], "value": ["now", "a", "list"] }] }, "richText": [{ "path": ["body"], "spans": [block(), run("Rich")] }] }),
            "Cannot apply rich-text patch to non-string value at 'body'",
        ),
    ] {
        let mut doc = new_doc(&db, json!({ "title": "start", "count": counter(1), "status": atomic("open"), "body": "text" }));
        let before = (entries(&db, &doc.id), doc.to_json().unwrap());
        assert!(why(update(&db, &mut doc, u)).contains(error), "{error}");
        assert_eq!((entries(&db, &doc.id), doc.to_json().unwrap()), before);
        assert_eq!(db.get(&doc.id).unwrap().to_json().unwrap(), before.1);
    }
}

// ts: DocumentUpdateMixedKinds › combines assignments, deletions and increments on different fields in one entry
// ts: DocumentUpdateMixedKinds › an increment after assigning a counter counts on top of it
// ts: DocumentUpdateMixedKinds › an assignment after an increment replaces the counter, dropping the earlier increment
// ts: DocumentUpdateMixedKinds › a deletion after an increment removes the field
// ts: DocumentUpdateMixedKinds › a deletion after an increment of a nested counter removes the parent field
// ts: DocumentUpdateMixedKinds › an increment after a deletion starts a new counter at the delta
// ts: DocumentUpdateMixedKinds › rejects the change when an increment follows a plain number assignment
#[test]
fn drafts_apply_in_call_order() {
    let t = tenant();
    let db = main_db(&t);
    type Step = fn(&mut mindoodb_core::edit::Draft) -> anyhow::Result<()>;
    let ten = json!({ "count": counter(10) });
    let cases: [(Value, Step, Value); 6] = [
        (
            json!({ "a": 1, "gone": true, "count": counter(1) }),
            |d| {
                d.set("a", 2)?;
                d.remove("gone")?;
                d.increment("count", 4)?;
                d.increment(path!["nested", "hits"], 1)
            },
            json!({ "a": 2, "count": 5, "nested": { "hits": 1 } }),
        ),
        (ten.clone(), |d| d.set("count", counter(10)).and_then(|()| d.increment("count", 2)), json!({ "count": 12 })),
        (ten.clone(), |d| d.increment("count", 2).and_then(|()| d.set("count", counter(10))), json!({ "count": 10 })),
        (ten.clone(), |d| d.increment("count", 2).and_then(|()| d.remove("count")), json!({})),
        (
            json!({ "stats": { "views": counter(1) } }),
            |d| d.increment(path!["stats", "views"], 2).and_then(|()| d.remove("stats")),
            json!({}),
        ),
        (ten.clone(), |d| d.remove("count").and_then(|()| d.increment("count", 3)), json!({ "count": 3 })),
    ];
    for (start, f, expected) in cases {
        let mut doc = new_doc(&db, start);
        db.edit(&mut doc, f).unwrap();
        assert_eq!(entries(&db, &doc.id), 2);
        assert_eq!(read(&db, &doc.id), expected);
    }
    let mut doc = new_doc(&db, json!({ "title": "start", "count": counter(1) }));
    let wrong = db.edit(&mut doc, |d| {
        d.set("title", "changed")?;
        d.set("count", 5)?;
        d.increment("count", 1)
    });
    assert!(why(wrong).contains("Cannot increment non-counter value at 'count'"));
    assert_eq!(entries(&db, &doc.id), 1);
    assert_eq!(read(&db, &doc.id), json!({ "title": "start", "count": 1 }));
}

// ---- changes of other Automerge programs

fn replica(bytes: &[u8]) -> automerge::AutoCommit {
    automerge::AutoCommit::load(bytes).unwrap()
}
fn heads_of(am: &mut automerge::AutoCommit) -> Vec<String> {
    am.get_heads().iter().map(ToString::to_string).collect()
}
fn set_text(am: &mut automerge::AutoCommit, key: &str, s: &str) {
    use automerge::transaction::Transactable;
    let id = am.get(automerge::ROOT, key).unwrap().unwrap().1;
    am.update_text(&id, s).unwrap();
}
fn raw(am: &mut automerge::AutoCommit, since: &[automerge::ChangeHash]) -> Vec<Vec<u8>> {
    am.get_changes(since).iter().map(|c| c.raw_bytes().to_vec()).collect()
}

// ts: AutomergeBinary › exports a binary snapshot and merges concurrent local changes
// ts: AutomergeBinary › returns empty changesSince when the replica is already up to date
#[test]
fn a_copy_in_another_program() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(&db, json!({ "body": "Hello" }));
    let mut theirs = replica(&doc.to_automerge());
    assert_eq!(heads_of(&mut theirs), doc.heads());
    let base = theirs.get_heads();
    set_text(&mut theirs, "body", "Hello world");
    let changes = raw(&mut theirs, &base);

    db.merge(&mut doc, &changes).unwrap();
    assert_eq!(doc.heads(), heads_of(&mut theirs));
    assert!(doc.changes_since(&heads_of(&mut theirs)).unwrap().is_empty());
    let n = db.store().doc_metas(&doc.id).unwrap().len();
    db.merge(&mut doc, &changes).unwrap();
    assert_eq!(db.store().doc_metas(&doc.id).unwrap().len(), n, "it is there already");

    // Both go on.
    let base = theirs.get_heads();
    set_text(&mut theirs, "body", "Hello wide world");
    db.edit(&mut doc, |d| d.set("subject", json!("Concurrent metadata"))).unwrap();
    db.merge(&mut doc, &raw(&mut theirs, &base)).unwrap();
    assert_eq!(read(&db, &doc.id)["body"], "Hello wide world");
    assert_eq!(read(&db, &doc.id)["subject"], "Concurrent metadata");
    let missing = doc.changes_since(&heads_of(&mut theirs)).unwrap();
    assert_eq!(missing.len(), 1);
    missing.iter().for_each(|c| _ = theirs.load_incremental(c).unwrap());
    assert_eq!(heads_of(&mut theirs), doc.heads());
}

#[test]
fn changes_that_cannot_be_merged() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = new_doc(&db, json!({ "body": "Hello" }));
    let (before, n) = (doc.heads(), db.store().count().unwrap());
    let mut theirs = replica(&doc.to_automerge());
    let base = theirs.get_heads();
    for s in ["Hello you", "Hello you two"] {
        set_text(&mut theirs, "body", s);
        theirs.commit();
    }
    let mut changes = raw(&mut theirs, &base);
    let none: [Vec<u8>; 0] = [];
    assert!(why(db.merge(&mut doc, &none)).contains("at least one change"));
    assert!(why(db.merge(&mut doc, &[vec![1, 2, 3]])).contains("not an Automerge change"));
    assert!(why(db.merge(&mut doc, &changes[1..])).contains("builds on changes that are not here"));
    changes.push(vec![0]);
    assert!(db.merge(&mut doc, &changes).is_err());
    assert_eq!((doc.heads(), db.store().count().unwrap()), (before, n), "nothing of it stays");
    assert_eq!(doc.get("body").unwrap(), Some(json!("Hello")));
    changes.pop();
    db.merge(&mut doc, &changes).unwrap();
    assert_eq!(read(&db, &doc.id)["body"], "Hello you two");
    assert_eq!(db.store().count().unwrap(), n + 2);
    assert!(why(doc.changes_since(&["00".repeat(32)])).contains("never been"));
    db.delete(&doc.id).unwrap();
    assert!(db.merge(&mut doc, &changes).is_err());
}

// ts: TypedValues › keeps atomic strings queryable as plain strings
// ts: TypedValues › filters and sorts by timestamps through the summary buffer
#[test]
fn queries_see_plain_values() {
    use mindoodb_core::expr::v;
    use mindoodb_core::query::{Query, SortKey};
    use mindoodb_core::summary::Coverage;
    let t = tenant();
    let db = main_db(&t);
    for (name, status, due) in [("late", "open", "2026-12-01T00:00:00Z"), ("early", "closed", "2026-02-01T00:00:00Z")] {
        new_doc(
            &db,
            json!({ "name": name, "status": atomic(status), "dueAt": iso(parse_iso(due).unwrap()), "at": timestamp(parse_iso(due).unwrap()) }),
        );
    }
    new_doc(&db, json!({ "name": "mid", "status": atomic("closed"), "at": timestamp(parse_iso("2026-06-01T00:00:00Z").unwrap()) }));
    let names = |q: &Query| {
        let r = db.query(q).unwrap();
        assert_eq!(r.coverage, Coverage::Full);
        r.rows.iter().map(|r| r.fields["name"].as_str().unwrap().to_string()).collect::<Vec<_>>()
    };
    assert_eq!(names(&Query::of(v::eq(v::field("status"), "open"))), ["late"]);
    let after = Query::of(v::gte(v::field("at"), "2026-03-01T00:00:00.000Z")).sorted([SortKey::up("at")]);
    assert_eq!(names(&after), ["mid", "late"]);
    assert_eq!(db.query(&after).unwrap().rows[0].fields["at"], "2026-06-01T00:00:00.000Z");
}
