//! What an app answers another device that it is connected to itself, see `App::ask_store`.
mod common;
use common::*;
use mindoodb_core::app::App;
use serde_json::{json, Value};

#[test]
fn an_app_answers_for_its_stores() {
    let dir = Dir::new("asked");
    let app = App::create(&dir.0, "Team", "cn=ada/o=test", PW).unwrap();
    let doc = app.create_doc("notes", r#"{ "title": "One" }"#).unwrap();
    let ask = |method: &str, args: Value| app.ask_store("notes", false, method, &args.to_string());
    let get = |method: &str, args: Value| serde_json::from_str::<Value>(&ask(method, args).unwrap()).unwrap();

    let ids = app.entry_ids("notes", false).unwrap();
    let page = get("scanEntriesSince", json!([null, 10, null]));
    assert_eq!(page["entries"].as_array().unwrap().len(), ids.len());
    assert!(page["entries"][0]["signature"].is_string(), "bytes are base64");
    assert_eq!((&page["epoch"], page["hasMore"].as_bool()), (&get("getStoreHead", json!([]))["epoch"], Some(false)));
    assert_eq!(get("hasEntries", json!([[ids[0], "other"]])), json!([ids[0]]));
    assert_eq!(get("findNewEntriesForDoc", json!([[ids[0]], doc])).as_array().unwrap().len(), ids.len() - 1);
    assert_eq!(get("getIdBloomSummary", json!([]))["totalIds"], ids.len());
    // Those have calls of their own, and nothing deletes.
    for method in ["getEntries", "putEntries", "applyWitnessReceipts", "purgeDocHistory"] {
        assert!(why(ask(method, json!([[]]))).contains("is not allowed"), "{method}");
    }

    let entry = app.entries("notes", false, &ids[..1]).unwrap();
    assert!(app.is_genuine(None, &entry).unwrap() && app.is_genuine(Some("notes"), &entry).unwrap());
    let mut changed = entry.clone();
    *changed.last_mut().unwrap() ^= 1;
    assert!(!app.is_genuine(Some("notes"), &changed).unwrap());
    // From a tenant where nobody knows this device.
    let elsewhere = Dir::new("asked-elsewhere");
    let other = App::create(&elsewhere.0, "Others", "cn=eve/o=test", PW).unwrap();
    assert!(!other.is_genuine(Some("notes"), &entry).unwrap());

    assert_eq!(app.refuses_from_device("notes", &entry).unwrap(), None);
    // In the directory only an administrator may write.
    assert!(app.refuses_from_device("directory", &entry).unwrap().is_some());
}

/// Somebody kept entries and drafts of this device before, such as another client in the same browser.
#[test]
fn a_draft_from_elsewhere() {
    let dir = Dir::new("asked-draft");
    let app = App::create(&dir.0, "Team", "cn=ada/o=test", PW).unwrap();
    let doc = app.create_doc("notes", r#"{ "title": "One" }"#).unwrap();
    // One draft makes the entries, and another one takes them.
    let from = app.create_draft(None).unwrap();
    let (from, info) = (
        format!("draft:{from}/notes"),
        json!({ "id": "0123456789abcdef01234567", "createdAt": 7, "label": "Mine", "databases": ["notes"] }),
    );
    app.update_doc(&from, &doc, r#"{ "title": "Two" }"#).unwrap();
    let live = app.entry_ids("notes", false).unwrap();
    let new: Vec<String> = app.entry_ids(&from, false).unwrap().into_iter().filter(|id| !live.contains(id)).collect();
    assert_eq!(new.len(), 1);
    let entry = app.entries(&from, false, &new).unwrap();

    assert!(app.take_draft("{}").is_err());
    app.take_draft(&info.to_string()).unwrap();
    // It is known already, and stays as it is here.
    app.take_draft(&json!({ "id": info["id"], "createdAt": 8, "label": null, "databases": [] }).to_string()).unwrap();
    let to = "draft:0123456789abcdef01234567/notes";
    let title = |db: &str| serde_json::from_str::<Value>(&app.doc(db, &doc).unwrap().unwrap()).unwrap()["title"].clone();
    assert_eq!(title(to), "One");
    let mut damaged = entry.clone();
    *damaged.last_mut().unwrap() ^= 1;
    assert_eq!(app.take_entries(to, false, &damaged).unwrap(), 1);
    assert_eq!((title(to), app.take_entries(to, false, &entry).unwrap()), (json!("One"), 0));
    assert_eq!((title(to), title("notes")), (json!("Two"), json!("One")));
    // What it has can be asked for by the app itself. The past has the entries of today.
    let has = app.ask_store(to, false, "hasEntries", &json!([[new[0], live[0]]]).to_string()).unwrap();
    assert_eq!(serde_json::from_str::<Vec<String>>(&has).unwrap().len(), 2);
    assert_eq!(app.entry_ids("past:5/notes", false).unwrap(), live);
    let drafts: Vec<Value> = serde_json::from_str(&app.drafts().unwrap()).unwrap();
    assert_eq!((&drafts[0]["label"], &drafts[0]["createdAt"]), (&json!("Mine"), &json!(7)));

    // How far it got.
    assert_eq!(app.taken("docs:notes", None).unwrap(), None);
    assert_eq!(app.taken("docs:notes", Some("3")).unwrap().as_deref(), Some("3"));
    assert_eq!((app.taken("docs:notes", None).unwrap().as_deref(), app.taken("docs:other", None).unwrap()), (Some("3"), None));
    // Afterwards it is one like any other.
    app.commit_draft("0123456789abcdef01234567", None, None::<&[String]>).unwrap();
    assert_eq!((title("notes"), app.entry_ids("notes", false).unwrap().len()), (json!("Two"), live.len() + 1));
    assert!(app.entry_ids(to, false).is_err(), "it has ended");
}

/// A server has chunks of a file that are not here and shall not stay.
#[test]
fn chunks_from_elsewhere() {
    let dir = Dir::new("asked-chunks");
    let app = App::create(&dir.0, "Team", "cn=ada/o=test", PW).unwrap();
    let doc = app.create_doc("notes", "{}").unwrap();
    let data: Vec<u8> = (0..600_000u32).map(|n| (n % 251) as u8).collect();
    app.add_file("notes", &doc, "f.bin", "x/y", &data[..]).unwrap();
    let files: Vec<Value> = serde_json::from_str(&app.files("notes", &doc).unwrap()).unwrap();
    let file = files[0]["attachmentId"].as_str().unwrap();
    // From the first to the last.
    let mut ids = vec![files[0]["lastChunkId"].as_str().unwrap().to_string()];
    loop {
        let meta = app.ask_store("notes", true, "getEntryMetadata", &json!([ids[0]]).to_string()).unwrap();
        let Some(before) = serde_json::from_str::<Value>(&meta).unwrap()["dependencyIds"][0].as_str().map(String::from) else { break };
        ids.insert(0, before);
    }
    assert_eq!(ids.len(), 3);
    let read = |ids: &[String]| app.read_chunks("notes", &doc, file, &app.entries("notes", true, ids).unwrap());
    assert!(read(&ids).unwrap() == data && read(&ids[1..2]).unwrap() == data[262_144..524_288]);
    assert!(why(read(&[ids[0].clone(), ids[2].clone()])).contains("does not follow"));
    let mut damaged = app.entries("notes", true, &ids).unwrap();
    *damaged.last_mut().unwrap() ^= 1;
    assert!(app.read_chunks("notes", &doc, file, &damaged).is_err());
    let other = app.entries("notes", false, &app.entry_ids("notes", false).unwrap()[..1]).unwrap();
    assert!(why(app.read_chunks("notes", &doc, file, &other)).contains("is not an attachment chunk"));
}
