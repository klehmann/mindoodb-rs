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

/// A server that `boss` administers.
fn serve(srv: &std::path::Path, boss: &PrivateUserId) -> (String, tokio::runtime::Runtime) {
    std::fs::create_dir_all(srv).unwrap();
    let id = PrivateUserId::create("cn=server", "server-pass").unwrap();
    std::fs::write(srv.join("server.identity.json"), serde_json::to_vec(&id).unwrap()).unwrap();
    let options = http::Options { config_file: Some(srv.join("config.json")), ..Default::default() };
    let who = json!({ "username": boss.username, "publicsignkey": boss.user_signing_key_pair.public_key });
    std::fs::write(srv.join("config.json"), json!({ "capabilities": { "ALL:/system/*": [who] } }).to_string()).unwrap();
    let server = Arc::new(http::Server::new(Hub::open(srv, "server-pass").unwrap(), options).unwrap());
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    rt.spawn(async move { axum::serve(listener, http::router(server)).await.unwrap() });
    (url, rt)
}

#[test]
fn two_devices() {
    let dir = Dir::new("app");
    let [srv, one, two] = ["server", "one", "two"].map(|n| dir.0.join(n));
    let boss = PrivateUserId::create("cn=boss", "boss-pass").unwrap();
    let (url, _running) = serve(&srv, &boss);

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

/// Views, search, history and files, as the packages for Swift, Kotlin and Dart have them.
#[test]
fn what_an_app_shows() {
    let dir = Dir::new("app-shows");
    let at = dir.0.join("one");
    let app = App::create(&at, "team", "cn=anna/o=team", "anna-pass").unwrap();
    let read = |s: String| -> Value { serde_json::from_str(&s).unwrap() };
    let people = [("Ada", "Spain", 3), ("Ben", "Spain", 4), ("Cleo", "France", 5)];
    let ids = people.map(|(name, country, n)| {
        app.create_doc("people", &json!({ "name": name, "country": country, "n": n, "note": format!("{name} likes tea") }).to_string())
            .unwrap()
    });
    let design = json!({ "columns": [{ "name": "country", "isCategory": true, "sorting": "ascending" },
        { "name": "name", "sorting": "ascending" }, { "name": "n", "totalMode": "sum" }] });
    let page = |design: &Value, page: Value| read(app.view("people", Some("by country"), &design.to_string(), &page.to_string()).unwrap());
    let shown = |v: &Value| -> Vec<String> {
        let one = |r: &Value| format!("{} {}", r["place"].as_str().unwrap(), r["value"].as_str().or(r["values"]["name"].as_str()).unwrap());
        v["rows"].as_array().unwrap().iter().map(one).collect()
    };
    let closed = page(&design, json!({}));
    assert_eq!(shown(&closed), ["1 France", "2 Spain"]);
    let spain = &closed["rows"][1];
    assert!(spain["isCategory"] == true && spain["isOpen"] == false && spain["totals"]["n"] == 7.0 && spain["children"] == 2);
    let open = json!([{ "origin": spain["origin"], "id": spain["id"] }]);
    assert_eq!(shown(&page(&design, json!({ "toggled": open }))), ["1 France", "2 Spain", "2.1 Ada", "2.2 Ben"]);
    assert_eq!(shown(&page(&design, json!({ "toggled": open, "allOpen": true }))), ["1 France", "1.1 Cleo", "2 Spain"]);
    let first = page(&design, json!({ "allOpen": true, "count": 2 }));
    assert_eq!((shown(&first), first["next"].as_str()), (vec!["1 France".into(), "1.1 Cleo".into()], Some("1.1")));
    let rest = page(&design, json!({ "allOpen": true, "count": 9, "after": "1.1" }));
    assert!(shown(&rest) == ["2 Spain", "2.1 Ada", "2.2 Ben"] && rest["next"].is_null());
    assert_eq!(shown(&page(&design, json!({ "category": "Spain" }))).len(), 2);
    app.update_doc("people", &ids[0], r#"{ "country": "Italy" }"#).unwrap();
    assert_eq!(shown(&page(&design, json!({}))), ["1 France", "2 Italy", "3 Spain"]);
    let mut wrong = design.clone();
    wrong["colums"] = json!([]);
    assert!(
        app.view("people", None, &wrong.to_string(), "{}").is_err() && app.view("people", None, &design.to_string(), r#"{"x":1}"#).is_err()
    );

    assert!(app.search("people", "tea", 10).is_err());
    app.set_search("people", r#"{ "include": ["note"] }"#).unwrap();
    let hits = |words: &str| read(app.search("people", words, 10).unwrap()).as_array().unwrap().len();
    assert_eq!((hits("tea"), hits("ada tea"), hits("spain")), (3, 1, 0));
    let mut found = design.clone();
    found["text"] = json!({ "query": "cleo" });
    assert_eq!(shown(&read(app.view("people", None, &found.to_string(), "{}").unwrap())), ["1 France"]);
    let sums = read(app.aggregate("people", r#"{ "groupBy": ["country"], "totals": { "n": { "op": "sum", "field": "n" } } }"#).unwrap());
    assert_eq!(sums["groups"].as_array().unwrap().len(), 3, "{sums}");

    let changes = read(app.history("people", &ids[0], 0, 10).unwrap());
    let list = changes["changes"].as_array().unwrap();
    assert!(changes["next"].is_null() && list.iter().all(|c| c["by"] == "cn=anna/o=team"), "{changes}");
    let before = list[list.len() - 2]["id"].as_str().unwrap();
    assert_eq!(read(app.doc_after("people", &ids[0], before).unwrap().unwrap())["country"], "Spain");
    app.restore_doc("people", &ids[0], before).unwrap();
    assert_eq!(read(app.doc("people", &ids[0]).unwrap().unwrap())["country"], "Spain");
    app.delete_doc("people", &ids[0]).unwrap();
    assert!(app.doc("people", &ids[0]).unwrap().is_none());
    app.undelete_doc("people", &ids[0]).unwrap();
    assert!(app.doc("people", &ids[0]).unwrap().is_some());

    let (big, copy) = (dir.0.join("big"), dir.0.join("copy"));
    let bytes: Vec<u8> = (0..900_000u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&big, &bytes).unwrap();
    let file = app.add_file_from("people", &ids[1], "big.bin", "application/octet-stream", &big).unwrap();
    assert_eq!(read(app.files("people", &ids[1]).unwrap())[0]["fileName"], "big.bin");
    app.save_file("people", &ids[1], &file, &copy).unwrap();
    assert!(std::fs::read(&copy).unwrap() == bytes);
    assert_eq!(app.file_range("people", &ids[1], &file, 500_000, 500_010).unwrap(), bytes[500_000..500_010]);
    app.remove_file("people", &ids[1], &file).unwrap();
    assert_eq!(app.files("people", &ids[1]).unwrap(), "[]");
}

/// A tenant goes to a server and others join, with nothing but what the packages have.
#[test]
fn a_team() {
    let dir = Dir::new("app-team");
    let (one, two) = (dir.0.join("one"), dir.0.join("two"));
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve(&dir.0.join("server"), &boss);
    let anna = App::create(&one, "team", "cn=anna/o=team", "anna-pass").unwrap();
    assert!(anna.invite(None, 7).is_err());
    let file = serde_json::to_string(&boss).unwrap();
    assert!(anna.publish(&url, Some((&file, "wrong"))).is_err() && anna.publish(&url, None).is_err() && anna.server().is_none());
    anna.publish(&url, Some((&file, "boss-pass"))).unwrap();
    let (tx, news) = std::sync::mpsc::channel();
    let following = anna.follow_server(move || _ = tx.send(())).unwrap();
    let wait = || news.recv_timeout(std::time::Duration::from_secs(20)).unwrap();
    wait();

    let link = anna.invite(Some("Everyone"), 7).unwrap();
    for (name, accept) in [("cn=eve/o=team", false), ("cn=ben/o=team", true)] {
        let at = if accept { two.clone() } else { dir.0.join("eve") };
        let code = App::ask_to_join(&at, &link, name, "pass", "Phone").unwrap();
        let waiting = anna.join_requests().unwrap();
        let [r] = &waiting[..] else { panic!("{waiting:?}") };
        assert_eq!((r.name.as_str(), r.device.as_str(), &r.code, r.is_proven, r.problems.len()), (name, "Phone", &code, false, 0));
        anna.decide_join_request(&r.id, accept).unwrap();
        assert!(anna.join_requests().unwrap().is_empty() && anna.decide_join_request(&r.id, true).is_err());
        assert_eq!(App::enter(&at, "pass").unwrap().is_some(), accept);
    }
    let ben = App::open(&two, "pass").unwrap();
    assert!(ben.invite(None, 1).is_err() && ben.join_requests().is_err());
    ben.sync(&[]).unwrap();
    while news.try_recv().is_ok() {}
    ben.create_doc("notes", r#"{ "title": "From Ben" }"#).unwrap();
    ben.sync(&[]).unwrap();
    wait();
    anna.sync(&["notes"]).unwrap();
    assert_eq!(titles(&anna), ["From Ben"]);
    drop(following);
}
