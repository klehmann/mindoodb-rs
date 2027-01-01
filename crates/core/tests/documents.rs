//! What the SDKs offer for documents beyond reading and writing: `App::documents` and archives.
mod common;
use common::*;
use mindoodb_core::app::App;
use serde_json::{json, Value};

fn app(name: &str) -> (Dir, App) {
    let dir = Dir::new(name);
    let app = App::create(&dir.0, "Team", "Ada/Test", PW).unwrap();
    (dir, app)
}
fn ask(app: &App, db: &str, request: Value) -> anyhow::Result<Value> {
    Ok(serde_json::from_str(&app.documents(db, &request.to_string())?).unwrap())
}

#[test]
fn readers() {
    let (_dir, app) = app("documents-readers");
    let id = ask(&app, "notes", json!({ "do": "create", "fields": { "title": "Mine" }, "readers": [] })).unwrap();
    let who = ask(&app, "notes", json!({ "do": "readers", "id": id })).unwrap();
    assert_eq!(who.as_array().unwrap().len(), 1, "only the author: {who}");
    let open = app.create_doc("notes", r#"{ "title": "Ours" }"#).unwrap();
    assert_eq!(ask(&app, "notes", json!({ "do": "readers", "id": open })).unwrap(), Value::Null);
    // Nobody is left out silently.
    for what in ["addReaders", "removeReaders"] {
        let nobody = ask(&app, "notes", json!({ "do": what, "id": id, "readers": ["Nobody/Test"] }));
        assert!(what == "removeReaders" || nobody.is_err(), "{what}");
    }
    assert!(ask(&app, "notes", json!({ "do": "create", "fields": {}, "readers": ["Nobody/Test"] })).is_err());
}

#[test]
fn for_the_readers_of_another() {
    let (_dir, app) = app("documents-group");
    let create = |more: Value| {
        let mut request = json!({ "do": "create", "fields": { "title": "One" } });
        request.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        ask(&app, "notes", request)
    };
    let group = create(json!({ "readers": [] })).unwrap();
    let id = create(json!({ "group": group, "idPrefix": "note" })).unwrap();
    assert!(id.as_str().unwrap().starts_with("note_") && app.doc("notes", id.as_str().unwrap()).unwrap().is_some());
    // The list is the one of the group.
    let wrong = ask(&app, "notes", json!({ "do": "addReaders", "id": id, "readers": ["Ada/Test"] })).unwrap_err();
    assert!(wrong.to_string().contains(group.as_str().unwrap()), "{wrong}");
    let open = create(json!({})).unwrap();
    assert!(create(json!({ "group": open })).is_err() && create(json!({ "group": "nothing" })).is_err());
    for more in
        [json!({ "group": group, "readers": [] }), json!({ "group": group, "key": "default" }), json!({ "readers": [], "key": "default" })]
    {
        assert!(create(more.clone()).unwrap_err().to_string().contains("only one"), "{more}");
    }
}

#[test]
fn copies() {
    let (_dir, app) = app("documents-copies");
    let id = app.create_doc("notes", r#"{ "title": "One" }"#).unwrap();
    app.update_doc("notes", &id, r#"{ "title": "Two" }"#).unwrap();
    let copy = |more: Value| {
        let mut request = json!({ "do": "copy", "id": id, "to": "others" });
        request.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        ask(&app, "notes", request).unwrap().as_str().unwrap().to_string()
    };
    let title = |id: &str| serde_json::from_str::<Value>(&app.doc("others", id).unwrap().unwrap()).unwrap()["title"].clone();
    let changes =
        |id: &str| serde_json::from_str::<Value>(&app.history("others", id, 0, 50).unwrap()).unwrap()["changes"].as_array().unwrap().len();
    let flat = copy(json!({}));
    assert!(flat != id && title(&flat) == "Two");
    assert_eq!(copy(json!({ "sameId": true, "history": true })), id);
    assert!(title(&id) == "Two" && changes(&id) > changes(&flat));
    let sealed = copy(json!({ "readers": [] }));
    assert!(ask(&app, "others", json!({ "do": "readers", "id": sealed })).unwrap().is_array());
}

#[test]
fn what_two_wrote_at_once() {
    let (_dir, app) = app("documents-conflicts");
    let id = app.create_doc("notes", r#"{ "note": "", "state": { "$mindoo": "atomic", "value": "new" } }"#).unwrap();
    let conflicts = || ask(&app, "notes", json!({ "do": "conflicts", "id": id })).unwrap();
    assert_eq!(conflicts(), json!([]));
    // Two devices that did not know of each other.
    let text: Value = serde_json::from_str(&app.text("notes", &id, r#""note""#).unwrap().unwrap()).unwrap();
    for state in ["done", "late"] {
        let steps = json!([{ "do": "set", "field": "state", "value": { "$mindoo": "atomic", "value": state } }]);
        app.edit_doc("notes", &id, &steps.to_string(), text["version"].as_str()).unwrap();
    }
    let found = conflicts();
    assert_eq!((found.as_array().unwrap().len(), &found[0]["field"]), (1, &json!("state")), "{found}");
    let mut values: Vec<_> = found[0]["values"].as_array().unwrap().iter().map(|v| v.as_str().unwrap()).collect();
    values.sort_unstable();
    assert_eq!(values, ["done", "late"]);
    app.update_doc("notes", &id, r#"{ "state": "done" }"#).unwrap();
    assert_eq!(conflicts(), json!([]), "somebody decided");
}

#[test]
fn kept_elsewhere() {
    let (_dir, app) = app("documents-archives");
    let id = app.create_doc("notes", r#"{ "title": "Kept" }"#).unwrap();
    app.add_file("notes", &id, "a.txt", "text/plain", b"hello").unwrap();
    let archive = app.export_docs("notes", std::slice::from_ref(&id)).unwrap();
    assert_eq!(app.import_docs("again", &archive).unwrap(), std::slice::from_ref(&id));
    let files: Value = serde_json::from_str(&app.files("again", &id).unwrap()).unwrap();
    assert_eq!(app.file("again", &id, files[0]["attachmentId"].as_str().unwrap()).unwrap(), b"hello");
    assert!(app.export_docs("notes", &[]).is_err() && app.import_docs("again", &archive[..9]).is_err());
}

#[test]
fn words_that_the_app_reads() {
    let (_dir, app) = app("documents-words");
    let id = app.create_doc("notes", "{}").unwrap();
    let file = app.add_file("notes", &id, "a.pdf", "application/pdf", b"%PDF").unwrap();
    app.set_search("notes", r#"{ "attachments": true }"#).unwrap();
    let unread = || ask(&app, "notes", json!({ "do": "unreadFiles", "after": "", "limit": 10 })).unwrap();
    assert_eq!((&unread()[0]["attachmentId"], &unread()[0]["mimeType"]), (&json!(file), &json!("application/pdf")));
    ask(&app, "notes", json!({ "do": "takeFileText", "file": file, "text": "cucumber" })).unwrap();
    assert_eq!(unread(), json!([]));
    assert!(app.search("notes", "cucumber", 10).unwrap().contains(&id));
}

#[test]
fn deleted_without_a_password() {
    let (dir, app) = app("documents-delete");
    let id = app.create_doc("notes", "{}").unwrap();
    drop(app);
    assert!(App::is_in(&dir.0));
    App::delete_at(&dir.0).unwrap();
    assert!(!App::is_in(&dir.0) && App::open(&dir.0, PW).is_err());
    let again = App::create(&dir.0, "Team", "Ada/Test", PW).unwrap();
    assert!(again.doc("notes", &id).unwrap().is_none());
    App::delete_at(&dir.0.join("nothing")).unwrap();
}
