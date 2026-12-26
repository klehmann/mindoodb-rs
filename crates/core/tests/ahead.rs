//! Documents that other workers of a browser replay for a summary.
mod common;
use common::*;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::Snapshots;
use mindoodb_core::summary::{read_packet, Summary, SummaryConfig};
use mindoodb_core::Tenant;
use serde_json::{json, Map, Value};

fn all(s: &Summary) -> Vec<Value> {
    let rows = s.entries().unwrap().into_iter();
    rows.map(|e| json!([e.doc_id, e.fields, e.last_modified, e.created_at, e.key_id, e.place])).collect()
}
/// Documents of all kinds, enough for helpers.
fn filled(t: &Tenant) -> Db<'_> {
    let db = t.open_db("main").unwrap().with_snapshots(Snapshots { min_changes: 3, cooldown_ms: 0 });
    let doc = |i: usize| {
        let values =
            json!({ "n": i, "half": i as f64 / 7.0, "name": format!("Müller {i} 😀"), "nested": { "deep": [i, null] }, "yes": true });
        NewDoc { values: values.as_object().unwrap().clone(), ..Default::default() }
    };
    let docs = db.create_docs(&(0..700).map(doc).collect::<Vec<_>>()).unwrap();
    for (i, d) in docs.iter().enumerate().step_by(9) {
        for n in 0..i % 8 {
            db.change(&mut db.get(&d.id).unwrap(), &[("changed", json!(n)), ("name", json!(format!("new {n}")))]).unwrap();
        }
    }
    for d in docs.iter().step_by(50) {
        db.delete(&d.id).unwrap();
    }
    db
}
fn config() -> SummaryConfig {
    SummaryConfig::from_json(&json!({ "include": ["nested.deep"] })).unwrap()
}
/// What a browser does, with what `change` makes of the answers. How many packets there were.
fn with_helpers(s: &Summary, change: impl Fn(Vec<u8>) -> Vec<u8>) -> usize {
    let (mut waiting, mut after) = (vec![], None);
    while let Some(ahead) = s.ahead(after).unwrap() {
        after = ahead.next;
        let answer = read_packet(&ahead.packet).unwrap();
        waiting.push((ahead, change(answer)));
        if after.is_none() {
            break;
        }
    }
    let n = waiting.len();
    for (ahead, answer) in waiting {
        s.take_in(ahead, &answer).unwrap();
    }
    n
}
/// Another value for every `n`, to see whether the answer was used.
fn marked(answer: Vec<u8>) -> Vec<u8> {
    let mut found: Vec<Value> = serde_json::from_slice(&answer).unwrap();
    for f in &mut found {
        if let Some(fields) = f.pointer_mut("/Row/fields").and_then(Value::as_object_mut) {
            fields.insert("n".into(), json!("helper"));
        }
    }
    serde_json::to_vec(&found).unwrap()
}
fn count_marked(s: &Summary) -> usize {
    s.entries().unwrap().iter().filter(|e| e.fields.get("n") == Some(&json!("helper"))).count()
}

#[test]
fn the_same_as_without_helpers() {
    let t = tenant();
    let db = filled(&t);
    let alone = Summary::new(&db, Some(config())).unwrap();
    alone.update().unwrap();
    let helped = Summary::new(&db, Some(config())).unwrap();
    assert!(with_helpers(&helped, |a| a) > 2);
    // All of it is there before anybody asks.
    let before = all(&helped);
    helped.update().unwrap();
    assert_eq!(all(&helped), before);
    assert_eq!(before, all(&alone));
    // Every one of them could be read elsewhere, also those with snapshots.
    let marks = Summary::new(&db, Some(config())).unwrap();
    with_helpers(&marks, marked);
    assert_eq!(count_marked(&marks), before.len());
    // Now there is nothing to do.
    assert!(helped.ahead(None).unwrap().is_none());
}
fn all_ids(db: &Db) -> Vec<String> {
    db.doc_ids(&[]).unwrap()
}

#[test]
fn without_an_answer_it_reads_them_itself() {
    let t = tenant();
    let db = filled(&t);
    let alone = Summary::new(&db, Some(config())).unwrap();
    alone.update().unwrap();
    for nothing in [&b""[..], b"[]", b"[null]", b"no JSON"] {
        let s = Summary::new(&db, Some(config())).unwrap();
        with_helpers(&s, |_| nothing.to_vec());
        assert_eq!(all(&s), all(&alone));
    }
    let s = Summary::new(&db, Some(config())).unwrap();
    with_helpers(&s, |a| {
        let found: Vec<Value> = serde_json::from_slice(&a).unwrap();
        serde_json::to_vec(&vec![Value::Null; found.len()]).unwrap()
    });
    assert_eq!(all(&s), all(&alone));
}

#[test]
fn what_changed_meanwhile_is_read_again() {
    let t = tenant();
    let db = filled(&t);
    let s = Summary::new(&db, Some(config())).unwrap();
    let first = s.ahead(None).unwrap().unwrap();
    let answer = marked(read_packet(&first.packet).unwrap());
    let ids: Vec<String> = serde_json::from_slice::<Vec<Value>>(&answer).unwrap().iter().map(|_| String::new()).collect();
    // One document of it changes: only that one is read here.
    let changed = db.create_docs(&[NewDoc { values: Map::new(), ..Default::default() }]).unwrap().remove(0).id;
    let one = all_ids(&db).into_iter().find(|id| *id != changed && db.get(id).unwrap().get("n").unwrap() == Some(json!(1))).unwrap();
    db.change(&mut db.get(&one).unwrap(), &[("name", json!("later"))]).unwrap();
    s.take_in(first, &answer).unwrap();
    s.update().unwrap();
    let row = s.get(&one).unwrap().unwrap();
    assert_eq!((&row.fields["name"], &row.fields["n"]), (&json!("later"), &json!(1)));
    assert!(count_marked(&s) > ids.len() / 2);
}

#[test]
fn answers_under_other_conditions_do_not_count() {
    let t = tenant();
    let db = filled(&t);
    let alone = Summary::new(&db, Some(config())).unwrap();
    alone.update().unwrap();
    let conditions: [&dyn Fn(&Summary); 3] = [
        // Who is trusted may be another matter now.
        &|_| write_as_admin(&t, "somebody", &[("form", json!("note"))]),
        &|s| s.set_config(SummaryConfig::from_json(&json!({ "include": ["nested.deep"], "exclude": ["yes"] })).unwrap()).unwrap(),
        &|_| db.purge(&all_ids(&db)[0]).map(|_| ()).unwrap(),
    ];
    for change in conditions {
        let s = Summary::new(&db, Some(config())).unwrap();
        let first = s.ahead(None).unwrap().unwrap();
        let answer = marked(read_packet(&first.packet).unwrap());
        change(&s);
        s.take_in(first, &answer).unwrap();
        s.update().unwrap();
        assert_eq!(count_marked(&s), 0);
    }
}

#[test]
fn nothing_for_a_few() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    db.create_docs(&(0..20).map(|_| NewDoc::default()).collect::<Vec<_>>()).unwrap();
    assert!(db.summary().unwrap().ahead(None).unwrap().is_none());
    // Damaged packets are errors, not crashes.
    for bad in [&b""[..], b"\x05\0\0\0", b"\xff\xff\xff\xff{}", b"\x02\0\0\0{}"] {
        assert!(read_packet(bad).is_err());
    }
}
