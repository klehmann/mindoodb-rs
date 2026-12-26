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
