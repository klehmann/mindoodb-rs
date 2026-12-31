//! What a client with its own idea of a database asks: `App::database`, `App::write_doc` and archives.
mod common;
use common::*;
use mindoodb_core::app::App;
use serde_json::{json, Value};

fn app(name: &str) -> (Dir, App) {
    let dir = Dir::new(name);
    let app = App::create(&dir.0, "Team", "cn=ada/o=test", PW).unwrap();
    (dir, app)
}
fn ask(app: &App, call: &str, args: Value) -> anyhow::Result<Value> {
    let answer = app.database("notes", &json!({ "call": call, "args": args }).to_string())?;
    Ok(serde_json::from_str(&answer.expect("the call exists")).unwrap())
}

#[test]
fn fields_and_files_are_one_change() {
    let (_dir, app) = app("as-database-change");
    let id = app.create_doc("notes", r#"{ "title": "One" }"#).unwrap();
    let entries = || ask(&app, "getDocumentHistoryPage", json!([id])).unwrap()["entries"].as_array().unwrap().len();
    let write = |change: Value, data: &[u8]| app.write_doc("notes", &id, &change.to_string(), "{}", data);
    let file = |id: &str, size: u64| json!({ "do": "add", "id": id, "name": "a.txt", "mimeType": "text/plain", "size": size });
    let first = "0123456789abcdef01234567";

    let before = entries();
    let both = json!({ "steps": [{ "do": "set", "field": "title", "value": "Two" }], "files": [file(first, 3), file("0123456789abcdef01234568", 2)] });
    write(both, b"abcde").unwrap();
    assert_eq!(entries(), before + 1);
    let read = || {
        let db = app.tenant().open_db("notes").unwrap();
        let doc = db.get(&id).unwrap();
        let files: Vec<Vec<u8>> = doc.attachments().unwrap().iter().map(|a| db.read_attachment(&doc, &a.attachment_id).unwrap()).collect();
        (doc.get("title").unwrap().unwrap(), files)
    };
    assert_eq!(read(), (json!("Two"), vec![b"abc".to_vec(), b"de".to_vec()]));
    write(json!({ "files": [{ "do": "append", "id": first, "size": 1 }, { "do": "remove", "id": "0123456789abcdef01234568" }] }), b"!")
        .unwrap();
    assert_eq!(read().1, [b"abc!".to_vec()]);

    // The file is not all there: nothing of the change stays.
    let short = json!({ "steps": [{ "do": "set", "field": "title", "value": "Three" }], "files": [file("0123456789abcdef01234569", 9)] });
    assert!(why(write(short, b"abc")).contains("not complete"));
    assert_eq!(read(), (json!("Two"), vec![b"abc!".to_vec()]));
}

#[test]
fn history_and_editors() {
    let (_dir, app) = app("as-database-history");
    let id = app.create_doc("notes", r#"{ "title": "One" }"#).unwrap();
    app.edit_doc("notes", &id, r#"[{ "do": "set", "field": "title", "value": "Two" }]"#, None).unwrap();
    let page = ask(&app, "getDocumentHistoryPage", json!([id, { "limit": 1 }])).unwrap();
    assert_eq!(page["entries"].as_array().unwrap().len(), 1);
    let all = ask(&app, "getDocumentHistoryPage", json!([id])).unwrap()["entries"].clone();
    let ids: Vec<&str> = all.as_array().unwrap().iter().map(|e| e["entryId"].as_str().unwrap()).collect();
    let title = || app.tenant().open_db("notes").unwrap().get(&id).unwrap().get("title").unwrap();
    let old = ids.iter().find(|e| ask(&app, "restoreDocumentToEntry", json!([id, e])).is_ok() && title() == Some(json!("One")));
    assert!(old.is_some(), "one of {ids:?} is the first state");

    assert!(why(ask(&app, "applyAutomergeChanges", json!([id, { "changes": [] }]))).contains("at least one change"));
    assert!(ask(&app, "exportAutomergeSnapshot", json!([id])).unwrap()["binary"].is_string());
    assert_eq!(app.database("notes", r#"{ "call": "somethingElse", "args": [] }"#).unwrap(), None);
}

#[test]
fn readers_and_copies() {
    let (_dir, app) = app("as-database-copies");
    let id = app.create_doc_with("notes", r#"{ "recipients": [], "initialValues": { "title": "Mine" } }"#).unwrap();
    let copy = |o: Value| ask(&app, "copyDocumentTo", json!([id, null, "others", o]));
    let others = app.tenant().open_db("others").unwrap();
    let made = copy(json!({})).unwrap()["targetDocId"].as_str().unwrap().to_string();
    let made = others.get(&made).unwrap();
    assert!(made.is_sealed() && made.get("title").unwrap() == Some(json!("Mine")));
    let open = copy(json!({ "decryptionKeyId": "default" })).unwrap()["targetDocId"].as_str().unwrap().to_string();
    assert!(!others.get(&open).unwrap().is_sealed());
    let can = ask(&app, "canCopyDocumentTo", json!([id, null, "others", {}])).unwrap();
    assert_eq!((&can["allowed"], &can["requiresReEncryption"]), (&json!(true), &json!(true)));
    assert!(why(copy(json!({ "recipients": ["cn=nobody/o=test"], "recipientOptions": { "strict": true } }))).contains("nobody"));
}

#[test]
fn archives() {
    let (_dir, app) = app("as-database-archives");
    let id = app.create_doc("notes", r#"{ "title": "Kept" }"#).unwrap();
    let files = app.export_archive("notes", std::slice::from_ref(&id), "{}").unwrap();
    let there = |only_check| app.import_archive("again", &files, "{}", only_check).unwrap();
    let db = app.tenant().open_db("again").unwrap();
    there(true);
    assert!(db.find(&id).unwrap().is_none(), "only checked");
    there(false);
    assert_eq!(db.get(&id).unwrap().get("title").unwrap(), Some(json!("Kept")));
    assert!(app.import_archive("again", &files[..files.len() - 5], "{}", true).is_err());
}

/// `past:TIME/NAME` is a database as it was, for everything that takes a name.
#[test]
fn as_it_was() {
    let (_dir, app) = app("as-database-past");
    let now = || mindoodb_core::now_ms();
    let pause = || std::thread::sleep(std::time::Duration::from_millis(5));
    let before = now();
    pause();
    let id = app.create_doc("notes", r#"{ "title": "One" }"#).unwrap();
    pause();
    let at = now();
    pause();
    app.edit_doc("notes", &id, r#"[{ "do": "set", "field": "title", "value": "Two" }]"#, None).unwrap();

    let title = |db: &str| app.doc_state(db, &id).unwrap().map(|d| d["data"]["title"].clone());
    assert_eq!(title("notes"), Some(json!("Two")));
    for kind in ["past", "past.trusted", "past.kept"] {
        let name = format!("{kind}:{at}/notes");
        // No server has seen the document, so by their clocks it is not there yet.
        assert_eq!(title(&name), (kind != "past.trusted").then(|| json!("One")), "{kind}");
        assert_eq!(title(&format!("{kind}:{before}/notes")), None, "{kind}");
        assert!(app.create_doc(&name, "{}").is_err(), "{kind} is read-only");
    }
    assert!(why(app.doc_state("past:soon/notes", &id)).contains("no time"));
    app.forget_past("notes", at).unwrap();
    assert_eq!(title(&format!("past.kept:{at}/notes")), Some(json!("One")));
}

#[test]
fn payloads_and_deleting_with_a_change() {
    let (_dir, app) = app("as-database-payloads");
    let id = app.create_doc("notes", r#"{ "title": "One" }"#).unwrap();
    let all = ask(&app, "getDocumentPayloads", json!([id])).unwrap();
    assert_eq!((&all["docId"], &all["decryptionKeyId"]), (&json!(id), &json!("default")));
    assert!(!all["changes"].as_array().unwrap().is_empty() && !all["heads"].as_array().unwrap().is_empty());
    assert_eq!(ask(&app, "getDocumentPayloads", json!(["none"])).unwrap(), Value::Null);

    assert_eq!(ask(&app, "getPurgeRequestedDocIds", json!([])).unwrap(), json!([]));
    assert!(ask(&app, "deleteDocumentWithChange", json!([id, "AAAA"])).is_err());
    assert!(app.doc_state("notes", &id).unwrap().is_some_and(|d| d["isDeleted"] != json!(true)));
}

#[test]
fn changing_many() {
    let (_dir, app) = app("as-database-many");
    let ids: Vec<String> = (0..3).map(|n| app.create_doc("notes", &json!({ "n": n }).to_string()).unwrap()).collect();
    let field = |i: usize, name: &str| app.doc_state("notes", &ids[i]).unwrap().unwrap()["data"][name].clone();

    let updates = json!([{ "id": ids[0], "update": { "set": { "a": 1 } } }, { "id": "none", "update": { "set": { "a": 1 } } }]);
    let done: Value = serde_json::from_str(&app.change_docs("notes", &updates.to_string()).unwrap()).unwrap();
    assert_eq!((done, field(0, "a")), (json!({ "changed": [ids[0]], "skipped": ["none"] }), json!(1)));
    assert!(app.change_docs("notes", r#"[{ "id": "x" }]"#).is_err());

    let agent = json!({ "attribution": { "kind": "agent", "via": "test" } });
    let done = ask(&app, "applyDocumentUpdates", json!([[[ids[1], { "set": { "a": 2 } }]], agent])).unwrap();
    assert_eq!((done, field(1, "a")), (json!({ "changed": [ids[1]], "skipped": [] }), json!(2)));
    let steps = |v: Value| json!([{ "do": "set", "field": "b", "value": v }]);
    let done = ask(&app, "changeDocuments", json!([[[ids[0], steps(json!(1))], [ids[2], steps(json!(3))]], agent])).unwrap();
    assert_eq!((done, field(0, "b"), field(2, "b")), (json!({ "changed": [ids[0], ids[2]], "skipped": [] }), json!(1), json!(3)));

    app.delete_doc("notes", &ids[1]).unwrap();
    app.delete_doc("notes", &ids[2]).unwrap();
    let done: Value = serde_json::from_str(&app.undelete_docs("notes", &json!([ids[0], ids[1]]).to_string()).unwrap()).unwrap();
    assert_eq!((done, field(1, "a")), (json!({ "changed": [ids[1]], "skipped": [ids[0]] }), json!(2)));
    let done = ask(&app, "undeleteDocuments", json!([[ids[2]], 200, agent])).unwrap();
    assert_eq!((done, field(2, "b")), (json!({ "changed": [ids[2]], "skipped": [] }), json!(3)));

    // One part, so nothing of it is written.
    let bad = json!([{ "do": "remove", "field": ["nope", "deeper", 3] }, { "do": "add", "field": "b", "amount": "x" }]);
    assert!(ask(&app, "changeDocuments", json!([[[ids[0], steps(json!(9))], [ids[2], bad]]])).is_err());
    assert_eq!(field(0, "b"), 1);
}
