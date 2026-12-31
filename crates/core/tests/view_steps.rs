//! Views that are filled in steps, each for a limited time: `App::update_view`.
mod common;
use common::*;
use mindoodb_core::app::App;
use mindoodb_core::db::NewDoc;
use mindoodb_core::expr::v;
use mindoodb_core::fulltext::{TextConfig, TextSearch};
use mindoodb_core::summary::{Progress, UpdateOptions};
use mindoodb_core::view::{Column, Order, View, ViewSource, Views};
use serde_json::{json, Value};
use std::cell::RefCell;

fn app(name: &str) -> (Dir, App) {
    let dir = Dir::new(name);
    let app = App::create(&dir.0, "Team", "cn=ada/o=test", PW).unwrap();
    (dir, app)
}
fn add(app: &App, from: usize, to: usize) -> Vec<String> {
    (from..to).map(|n| app.create_doc("notes", &json!({ "n": n, "kind": (["a", "b"][n % 2]) }).to_string()).unwrap()).collect()
}
fn step(app: &App, design: &Value, ms: u32) -> Value {
    serde_json::from_str(&app.update_view("notes", &design.to_string(), ms).unwrap()).unwrap()
}
fn rows(app: &App, design: &Value, as_is: bool) -> Vec<i64> {
    let page = json!({ "count": 1000, "asIs": as_is }).to_string();
    let page: Value = serde_json::from_str(&app.view("notes", &design.to_string(), &page).unwrap()).unwrap();
    page["rows"].as_array().unwrap().iter().map(|r| r["values"]["n"].as_i64().unwrap()).collect()
}
/// All steps with no time, so that each does as little as it can. The last one is done.
fn all_steps(app: &App, design: &Value) -> Vec<Value> {
    let mut all = vec![];
    while all.last().is_none_or(|s: &Value| s["done"] == false) {
        all.push(step(app, design, 0));
        assert!(all.len() < 1000, "it does not get further: {:?}", all.last());
    }
    all
}
/// Within a phase the numbers only grow, and what is left gets less.
fn grows(steps: &[Value]) {
    let of = |s: &Value| (s["processed"].as_u64().unwrap(), s["total"].as_u64().unwrap());
    for two in steps.windows(2).filter(|two| two[0]["phase"] == two[1]["phase"]) {
        let ((p, t), (q, u)) = (of(&two[0]), of(&two[1]));
        assert!(q > p && u >= t && u - q < t - p + (u - t).max(1), "{two:?}");
    }
    assert!(steps.iter().all(|s| s["processed"].as_u64() <= s["total"].as_u64()));
}

#[test]
fn a_little_at_a_time() {
    let (dir, app) = app("view-steps");
    let ids = add(&app, 0, 150);
    let design = json!({ "columns": [{ "name": "n", "sorting": "ascending" }], "filter": { "kind": "operation", "op": "eq",
        "args": [{ "kind": "field", "path": "kind" }, { "kind": "literal", "value": "a" }] } });
    let steps = all_steps(&app, &design);
    grows(&steps);
    assert!(steps.len() > 10 && steps.last().unwrap()["phase"] == "view", "{} steps", steps.len());
    let all: Vec<i64> = (0..150).step_by(2).collect();
    assert_eq!((steps.last().unwrap()["total"].clone(), rows(&app, &design, true)), (json!(75), all.clone()));
    // Nothing is left.
    assert_eq!(step(&app, &design, 0)["done"], true);

    // Some rows are there already, and only reading as usual waits for all of them.
    add(&app, 150, 250);
    app.delete_doc("notes", &ids[0]).unwrap();
    app.update_doc("notes", &ids[2], r#"{ "kind": "b" }"#).unwrap();
    assert_eq!(rows(&app, &design, true), all);
    let mut now = step(&app, &design, 0);
    while now["phase"] != "view" {
        now = step(&app, &design, 0);
    }
    assert_eq!(now["done"], false);
    let some = rows(&app, &design, true).len();
    assert!(some > 60 && some < 123, "{some} rows");

    // Another start goes on, and with enough time one call is enough.
    drop(app);
    let app = App::open(&dir.0, PW).unwrap();
    assert!(rows(&app, &design, true).len() == some);
    assert_eq!(step(&app, &design, 60_000)["done"], true);
    let all: Vec<i64> = (4..250).step_by(2).collect();
    assert_eq!((rows(&app, &design, true), rows(&app, &design, false)), (all.clone(), all));
}

#[test]
fn what_changes_in_between() {
    let (_dir, app) = app("view-steps-changes");
    let ids = add(&app, 0, 120);
    // Only what matches is read at first. What changed since must still leave the view.
    let design = json!({ "columns": [{ "name": "n", "sorting": "ascending" }], "filter": { "kind": "operation", "op": "eq",
        "args": [{ "kind": "field", "path": "kind" }, { "kind": "literal", "value": "a" }] } });
    while step(&app, &design, 0)["phase"] != "view" {}
    assert!(rows(&app, &design, true).contains(&0));
    app.update_doc("notes", &ids[0], r#"{ "kind": "b" }"#).unwrap();
    app.update_doc("notes", &ids[1], r#"{ "kind": "a" }"#).unwrap();
    app.delete_doc("notes", &ids[2]).unwrap();
    add(&app, 120, 122);
    grows(&all_steps(&app, &design));
    let all: Vec<i64> = [1].into_iter().chain((4..122).step_by(2)).collect();
    assert_eq!(rows(&app, &design, true), all);
}

/// A navigator that is open while the view fills.
#[test]
fn a_walk_in_steps() {
    let (_dir, app) = app("view-steps-walk");
    add(&app, 0, 100);
    let design = json!({ "columns": [{ "name": "n", "sorting": "ascending" }] }).to_string();
    let walk = app.walk("notes", &design, r#"{ "asIs": true }"#).unwrap();
    let ask = |request: Value| serde_json::from_str::<Value>(&walk.ask(&request.to_string()).unwrap()).unwrap();
    assert_eq!(ask(json!({ "op": "first" })), Value::Null);
    let (mut added, mut steps) = (0, 0);
    loop {
        let step = ask(json!({ "op": "update", "milliseconds": 0 }));
        added += step["added"].as_u64().unwrap();
        steps += 1;
        assert!(steps < 200 && step["processed"].as_u64() <= step["total"].as_u64(), "{step}");
        if step["done"] == true {
            break;
        }
    }
    assert!(added == 100 && steps > 10, "{added} in {steps}");
    assert_eq!(ask(json!({ "op": "last" }))["values"]["n"], 99);
    // Another one brings it up to date, and this one looks again.
    add(&app, 100, 101);
    app.view("notes", &design, "{}").unwrap();
    assert_eq!(ask(json!({ "op": "update", "asIs": true })), json!({ "added": 0, "removed": 0 }));
    assert_eq!(ask(json!({ "op": "last" }))["values"]["n"], 100);
}

// ts: FilingViews › a view of one folder, %s
/// Folders and words say which documents to look at, in no order that could say how far it is.
#[test]
fn folders_and_words_in_steps() {
    let t = tenant();
    let db = t.open_db("mail").unwrap();
    db.fulltext_with(TextConfig { enabled: true, ..Default::default() }).unwrap();
    let subject = |i: usize| if i.is_multiple_of(3) { "other" } else { "wanted words" };
    let new = |i: usize| NewDoc {
        values: json!({ "n": i, "subject": subject(i) }).as_object().unwrap().clone().into_iter().collect(),
        ..Default::default()
    };
    let ids: Vec<String> = db.create_docs(&(0..200).map(new).collect::<Vec<_>>()).unwrap().into_iter().map(|d| d.id).collect();
    let f = db.filing("mail").unwrap();
    ids[..150].iter().for_each(|id| f.add(id, &["inbox"]).unwrap());
    let views = Views::in_memory().unwrap();
    let source = |words: bool| match words {
        true => ViewSource::from(&db).text(TextSearch::of("wanted")),
        false => ViewSource::from(&db).filter(v::in_folder("mail", "inbox")),
    };
    let open = |words: bool, name: &str| {
        let v = View::of([Column::sorted("n", Order::Ascending)]).with_filing("mail", f.clone()).from(source(words));
        v.stored(&views, name, "").build().unwrap()
    };
    let shown = |v: &View| -> Vec<i64> {
        let mut nav = v.nav();
        nav.expand_all();
        nav.read(mindoodb_core::view::Read { with_current: true, ..mindoodb_core::view::Read::next(1000) })
            .map(|r| r.iter().map(|e| e.values["n"].as_i64().unwrap()).collect())
            .unwrap()
    };
    for words in [false, true] {
        let name = if words { "words" } else { "folder" };
        let totals = RefCell::new(vec![]);
        let note = |p: Progress| {
            totals.borrow_mut().push((p.what, p.total));
            true
        };
        let o = UpdateOptions { batch: 10, progress: Some(&note), until: Some(0) };
        let mut calls = 0;
        loop {
            // Each time from what is stored, as after another start.
            let (_, done) = open(words, name).update_with(&o).unwrap();
            calls += 1;
            assert!(calls < 200);
            if calls == 40 {
                // While it is on its way: one leaves, one comes, and one is gone.
                f.remove(&ids[1], Some(&["inbox"])).unwrap();
                f.add(&ids[199], &["inbox"]).unwrap();
                db.change(&mut db.get(&ids[1]).unwrap(), &[("subject", json!("nothing"))]).unwrap();
                db.change(&mut db.get(&ids[3]).unwrap(), &[("subject", json!("wanted"))]).unwrap();
                db.delete(&ids[4]).unwrap();
            }
            if done {
                break;
            }
        }
        assert!(calls > 40, "{name}: {calls}");
        let v = open(words, name);
        let mut fresh =
            View::of([Column::sorted("n", Order::Ascending)]).with_filing("mail", f.clone()).from(source(words)).build().unwrap();
        fresh.update().unwrap();
        assert_eq!(shown(&v), shown(&fresh), "{name}");
        assert!(shown(&v).len() > 100 && !shown(&v).contains(&4));
        assert!(totals.borrow().iter().any(|(what, n)| *what == "view" && *n > 100));
        db.undelete(&ids[4]).unwrap();
    }
}
