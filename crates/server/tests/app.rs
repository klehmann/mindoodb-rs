//! The interface for native apps, `core::app`, on two devices and a real server.
use mdb_server::{http, hub::Hub};
use mindoodb_core::app::App;
use mindoodb_core::invitations::{LinkKind, NewInvitation};
use mindoodb_core::server_admin::ServerAdmin;
use mindoodb_core::store::Storage;
use mindoodb_core::user::PrivateUserId;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

#[path = "../../core/tests/common/mod.rs"]
mod common;
use common::*;

fn found(app: &App, query: Value) -> Vec<Value> {
    let r: Value = serde_json::from_str(&app.query("notes", &query.to_string()).unwrap()).unwrap();
    r["rows"].as_array().unwrap().iter().map(|r| r["fields"].clone()).collect()
}
fn titles(app: &App) -> Vec<String> {
    let q = json!({ "sortBy": [{ "field": "title" }], "fields": ["title"] });
    found(app, q).iter().map(|f| f["title"].as_str().unwrap().to_string()).collect()
}

#[test]
fn two_devices() {
    let dir = Dir::new("app");
    let [srv, one, two] = ["server", "one", "two"].map(|n| dir.0.join(n));
    std::fs::create_dir_all(&srv).unwrap();
    let id = PrivateUserId::create("cn=server", "server-pass").unwrap();
    std::fs::write(srv.join("server.identity.json"), serde_json::to_vec(&id).unwrap()).unwrap();
    let options = http::Options { config_file: Some(srv.join("config.json")), ..Default::default() };
    let boss = PrivateUserId::create("cn=boss", "boss-pass").unwrap();
    let who = json!({ "username": boss.username, "publicsignkey": boss.user_signing_key_pair.public_key });
    std::fs::write(srv.join("config.json"), json!({ "capabilities": { "ALL:/system/*": [who] } }).to_string()).unwrap();
    let server = Arc::new(http::Server::new(Hub::open(&srv, "server-pass").unwrap(), options).unwrap());
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = http::router(server);
    rt.spawn(async move { axum::serve(listener, app).await.unwrap() });

    // Alone, without a server.
    let anna = App::create(&one, "team", "cn=anna/o=team", "anna-pass").unwrap();
    assert!(App::create(&one, "team", "cn=anna/o=team", "anna-pass").is_err());
    let changes = Arc::new(AtomicUsize::new(0));
    let count = changes.clone();
    let watch = anna.watch("notes", move || _ = count.fetch_add(1, Ordering::Relaxed)).unwrap();
    let note = anna.create_doc("notes", &json!({ "title": "Milk", "done": false, "n": 2 }).to_string()).unwrap();
    assert!(changes.load(Ordering::Relaxed) > 0);
    anna.update_doc("notes", &note, &json!({ "done": true, "n": null }).to_string()).unwrap();
    let seen: Value = serde_json::from_str(&anna.doc("notes", &note).unwrap().unwrap()).unwrap();
    assert_eq!((&seen["title"], &seen["done"], seen.get("n")), (&json!("Milk"), &json!(true), None));
    assert!(anna.update_doc("notes", &note, "[1]").is_err());
    assert_eq!(anna.doc("notes", "nothing").unwrap(), None);
    let file = anna.add_file("notes", &note, "a.txt", "text/plain", b"what is in it").unwrap();
    assert!(anna.sync(&[]).is_err());
    drop(watch);
    anna.pause().unwrap();
    drop(anna);

    // After a restart.
    assert!(App::open(&one, "wrong").is_err());
    let anna = App::open(&one, "anna-pass").unwrap();
    assert_eq!(titles(&anna), ["Milk"]);
    anna.set_server(Some(&url)).unwrap();
    let as_boss = ServerAdmin::new(&url, &boss.unlock("boss-pass").unwrap());
    let admin = PrivateUserId { username: "cn=admin/o=team".into(), ..anna.admin_user().unwrap() }.to_public();
    anna.tenant().publish_to_server(&as_boss, &admin, anna.admin()).unwrap();
    let invitation = anna.tenant().create_invitation(anna.admin().unwrap(), &NewInvitation::new(LinkKind::Open, &url)).unwrap();
    let first = anna.sync(&[]).unwrap();
    assert!(first.sent > 0 && first.refused == 0, "{first:?}");

    // Another device gets in with a link.
    let link = invitation.link("team", None, None).unwrap().fragment();
    let code = App::ask_to_join(&two, &link, "cn=ben/o=team", "ben-pass", "Phone").unwrap();
    assert_eq!(App::waiting(&two).unwrap(), Some(code));
    assert!(App::enter(&two, "ben-pass").unwrap().is_none());
    assert_eq!(anna.admit_everyone().unwrap(), ["cn=ben/o=team"]);
    let ben = App::enter(&two, "ben-pass").unwrap().unwrap();
    assert!(App::waiting(&two).unwrap().is_none() && ben.admin().is_none());
    ben.sync(&["notes"]).unwrap();
    assert_eq!(titles(&ben), ["Milk"]);
    assert_eq!(ben.file("notes", &note, &file).unwrap(), b"what is in it");
    let mine = ben.create_doc("notes", &json!({ "title": "Bread" }).to_string()).unwrap();
    ben.update_doc("notes", &note, &json!({ "title": "Oat milk" }).to_string()).unwrap();
    let sent = ben.sync(&[]).unwrap();
    assert!(sent.sent >= 2 && sent.refused == 0, "{sent:?}");
    drop(ben);
    anna.sync(&[]).unwrap();
    assert_eq!(titles(&anna), ["Bread", "Oat milk"]);
    // One sign-in lasts for many times, or a server would soon refuse them.
    for _ in 0..40 {
        anna.sync(&[]).unwrap();
        assert!(anna.admit_everyone().unwrap().is_empty());
    }
    anna.delete_doc("notes", &mine).unwrap();
    anna.sync(&[]).unwrap();
    // The server is known on the second device from the start.
    let ben = App::open(&two, "ben-pass").unwrap();
    ben.sync(&[]).unwrap();
    assert_eq!(titles(&ben), ["Oat milk"]);

    // A second device of Ben. The administrator lets it in, but only the first one can give
    // it the keys.
    let three = dir.0.join("three");
    App::ask_to_join(&three, &link, "cn=ben/o=team", "tablet-pass", "Tablet").unwrap();
    assert_eq!(anna.admit_everyone().unwrap(), ["cn=ben/o=team"]);
    let tablet = App::enter(&three, "tablet-pass").unwrap().unwrap();
    tablet.sync(&["notes"]).unwrap();
    assert_eq!(tablet.device_code().split('-').map(str::len).collect::<Vec<_>>(), [4, 4, 4]);
    assert!(!tablet.is_approved().unwrap() && tablet.waiting_devices().unwrap().is_empty());
    assert!(titles(&tablet).is_empty() && tablet.create_doc("notes", "{}").is_err());
    assert!(ben.is_approved().unwrap() && ben.waiting_devices().unwrap().is_empty());
    ben.sync(&[]).unwrap();
    let waiting = ben.waiting_devices().unwrap();
    assert_eq!(waiting.iter().map(|d| (d.label.as_str(), d.code.clone())).collect::<Vec<_>>(), [("Tablet", tablet.device_code())]);
    ben.decide_device(&waiting[0].id, false).unwrap();
    ben.sync(&[]).unwrap();
    tablet.sync(&[]).unwrap();
    assert!(ben.waiting_devices().unwrap().is_empty() && !tablet.is_approved().unwrap());
    ben.decide_device(&waiting[0].id, true).unwrap();
    ben.sync(&[]).unwrap();
    tablet.sync(&[]).unwrap();
    assert!(tablet.is_approved().unwrap());
    assert_eq!(titles(&tablet), ["Oat milk"]);
    tablet.create_doc("notes", &json!({ "title": "From the tablet" }).to_string()).unwrap();
    tablet.sync(&[]).unwrap();
    ben.sync(&[]).unwrap();
    assert_eq!(titles(&ben), ["From the tablet", "Oat milk"]);
}

/// An app chooses how its entries are kept before it has a tenant.
#[test]
fn other_kinds_of_storage() {
    let dir = Dir::new("app-storage");
    for (kind, name) in [(Storage::Encrypted, "encrypted"), (Storage::Plain, "plain"), (Storage::Files, "files")] {
        let at = dir.0.join(name);
        App::set_storage(&at, kind).unwrap();
        let app = App::create(&at, "team", "cn=anna/o=team", "anna-pass").unwrap();
        let note = app.create_doc("notes", &json!({ "title": "Milk" }).to_string()).unwrap();
        let file = app.add_file("notes", &note, "a.txt", "text/plain", b"what is in it").unwrap();
        app.pause().unwrap();
        drop(app);
        let app = App::open(&at, "anna-pass").unwrap();
        assert_eq!((titles(&app), app.file("notes", &note, &file).unwrap()), (vec!["Milk".to_string()], b"what is in it".to_vec()));
        let store = |n: &str| at.join("data/notes/docs").join(n);
        let sqlite = std::fs::read(store("store.db")).ok().map(|b| b.starts_with(b"SQLite format 3"));
        let expected = match kind {
            Storage::Encrypted => (Some(false), false),
            Storage::Plain => (Some(true), false),
            Storage::Files => (None, true),
        };
        assert_eq!((sqlite, store("entries").exists()), expected);
        assert_eq!(App::storage(&at).unwrap(), kind);
        let other = if kind == Storage::Plain { Storage::Encrypted } else { Storage::Plain };
        assert!(App::set_storage(&at, other).is_err() && App::set_storage(&at, kind).is_ok());
    }
}
