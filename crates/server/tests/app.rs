//! The interface for native apps, `core::app`, on two devices and a real server.
use mdb_server::{http, hub::Hub};
use mindoodb_core::app::{App, Walk};
use mindoodb_core::invitations::{key_fingerprint, InvitationLink, LinkKind, NewInvitation};
use mindoodb_core::rpc::loopback::Loopback;
use mindoodb_core::rpc::{Endpoint, PeerStore};
use mindoodb_core::server_admin::ServerAdmin;
use mindoodb_core::store::Storage;
use mindoodb_core::user::PrivateUserId;
use serde_json::{json, Value};
use std::collections::BTreeSet;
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
    serve_with(srv, boss, 1000)
}
fn serve_with(srv: &std::path::Path, boss: &PrivateUserId, device_requests: u64) -> (String, tokio::runtime::Runtime) {
    serve_limited(srv, boss, device_requests, None)
}
fn serve_limited(
    srv: &std::path::Path,
    boss: &PrivateUserId,
    device_requests: u64,
    max_bytes: Option<u64>,
) -> (String, tokio::runtime::Runtime) {
    std::fs::create_dir_all(srv).unwrap();
    let id = PrivateUserId::create("cn=server", "server-pass").unwrap();
    std::fs::write(srv.join("server.identity.json"), serde_json::to_vec(&id).unwrap()).unwrap();
    let options = http::Options { config_file: Some(srv.join("config.json")), device_requests, ..Default::default() };
    let who = json!({ "username": boss.username, "publicsignkey": boss.user_signing_key_pair.public_key });
    std::fs::write(srv.join("config.json"), json!({ "capabilities": { "ALL:/system/*": [who] } }).to_string()).unwrap();
    let mut hub = Hub::open(srv, "server-pass").unwrap();
    hub.max_tenant_bytes = max_bytes;
    let server = Arc::new(http::Server::new(hub, options).unwrap());
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    rt.spawn(async move { axum::serve(listener, http::router(server)).await.unwrap() });
    (url, rt)
}

/// It is no failure: the same again later goes on.
#[test]
fn recovering_too_often() {
    let dir = Dir::new("app-recover-often");
    let at = |n: &str| dir.0.join(n);
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve_with(&at("server"), &boss, 12);
    let anna = App::create(&at("anna"), "Our team", "Anna/Team", "pass").unwrap();
    anna.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    let text = anna.create_recovery_sheet("my first school").unwrap();
    App::request_to_join(&at("other"), "Ben/Team", "pass", "Phone").unwrap();
    for _ in 0..12 {
        assert!(App::enter(&at("other"), "pass", Some(&url)).unwrap().is_none());
    }
    assert!(App::seconds_to_wait(&at("other")).is_some());
    let help = [mindoodb_core::app::Help { text, password: "my first school".into() }];
    assert!(App::recover(&at("back"), "new-pass", "New phone", &help, None).unwrap().is_none());
    assert!(App::seconds_to_wait(&at("back")).is_some_and(|s| (1..=60).contains(&s)) && !App::is_in(&at("back")));
}
#[test]
fn asking_too_often() {
    let dir = Dir::new("app-often");
    let boss = PrivateUserId::create("cn=boss", "boss-pass").unwrap();
    // Asking takes two requests.
    let ((url, _running), one) = (serve_with(&dir.0.join("server"), &boss, 2), dir.0.join("one"));
    App::request_to_join(&one, "cn=ben/o=team", "ben-pass", "Phone").unwrap();
    assert!(App::enter(&one, "ben-pass", Some(&url)).unwrap().is_none());
    assert_eq!(App::seconds_to_wait(&one), None);
    assert!(App::enter(&one, "ben-pass", None).unwrap().is_none());
    assert!(App::seconds_to_wait(&one).is_some_and(|s| (1..=60).contains(&s)), "{:?}", App::seconds_to_wait(&one));
}

#[test]
fn two_devices() {
    let dir = Dir::new("app");
    let [srv, one, two] = ["server", "one", "two"].map(|n| dir.0.join(n));
    let boss = PrivateUserId::create("cn=boss", "boss-pass").unwrap();
    let (url, _running) = serve(&srv, &boss);

    // Alone, without a server.
    let anna = App::create(&one, "Our team", "cn=anna/o=team", "anna-pass").unwrap();
    assert!(App::create(&one, "Our team", "cn=anna/o=team", "anna-pass").is_err());
    assert_eq!((anna.label().unwrap().as_str(), anna.tenant().id().len()), ("Our team", 24));
    for (label, name) in [(" ", "Anna/Team"), ("Our team", "cn=anna"), ("Our team", "Anna")] {
        assert!(App::create(&two, label, name, "anna-pass").is_err(), "{label} {name}");
    }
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
    anna.tenant().publish_to_server(&as_boss, &admin, anna.admin().as_deref()).unwrap();
    let invitation = anna.tenant().create_invitation(&anna.admin().unwrap(), &NewInvitation::new(LinkKind::Open, &url)).unwrap();
    let first = anna.sync(&[]).unwrap();
    assert!(first.sent > 0 && first.refused == 0, "{first:?}");

    // Another device gets in with a link.
    let link = invitation.link(anna.tenant().id(), None, None).unwrap().fragment();
    let code = App::ask_to_join(&two, &link, "cn=ben/o=team", "ben-pass", "Phone").unwrap();
    assert_eq!(App::waiting(&two).unwrap(), Some(code));
    assert!(App::enter(&two, "ben-pass", None).unwrap().is_none());
    assert_eq!(anna.admit_everyone().unwrap(), ["cn=ben/o=team"]);
    let ben = App::enter(&two, "ben-pass", None).unwrap().unwrap();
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
    let tablet = App::enter(&three, "tablet-pass", None).unwrap().unwrap();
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
        let app = App::create(&at, "Our team", "cn=anna/o=team", "anna-pass").unwrap();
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
    let app = App::create(&at, "Our team", "cn=anna/o=team", "anna-pass").unwrap();
    let read = |s: String| -> Value { serde_json::from_str(&s).unwrap() };
    let people = [("Ada", "Spain", 3), ("Ben", "Spain", 4), ("Cleo", "France", 5)];
    let ids = people.map(|(name, country, n)| {
        app.create_doc("people", &json!({ "name": name, "country": country, "n": n, "note": format!("{name} likes tea") }).to_string())
            .unwrap()
    });
    let design = json!({ "columns": [{ "name": "country", "isCategory": true, "sorting": "ascending" },
        { "name": "name", "sorting": "ascending" }, { "name": "n", "totalMode": "sum" }] });
    let page = |design: &Value, page: Value| read(app.view("people", &design.to_string(), &page.to_string()).unwrap());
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
    look_up(&app);
    let mut wrong = design.clone();
    wrong["colums"] = json!([]);
    assert!(app.view("people", &wrong.to_string(), "{}").is_err() && app.view("people", &design.to_string(), r#"{"x":1}"#).is_err());

    assert!(app.search("people", "tea", 10).is_err());
    app.set_search("people", r#"{ "include": ["note"] }"#).unwrap();
    let hits = |words: &str| read(app.search("people", words, 10).unwrap()).as_array().unwrap().len();
    assert_eq!((hits("tea"), hits("ada tea"), hits("spain")), (3, 1, 0));
    let mut found = design.clone();
    found["text"] = json!({ "query": "cleo" });
    assert_eq!(shown(&read(app.view("people", &found.to_string(), "{}").unwrap())), ["1 France"]);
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

/// Parts of a view: below a category, by key, by a range and by ids, from several databases.
fn look_up(app: &App) {
    let read = |s: String| -> Value { serde_json::from_str(&s).unwrap() };
    let create = |db: &str, doc: Value| app.create_doc(db, &doc.to_string()).unwrap();
    let mut ids = vec![];
    for (db, city, customer, total, date) in [
        ("orders", "Spain\\Madrid", "Ada", 10, "2026-01-05T00:00:00.000Z"),
        ("orders", "Spain\\Madrid", "Álvaro", 20, "2026-02-05T00:00:00.000Z"),
        ("orders", "Spain\\Sevilla", "Ben", 30, "2026-03-05T00:00:00.000Z"),
        ("orders", "France\\Paris", "Cleo", 40, "2026-04-05T00:00:00.000Z"),
        ("offers", "Spain\\Madrid", "Abel", 50, "2026-05-05T00:00:00.000Z"),
        ("offers", "Finland\\Oulu", "Eino", 60, "2026-06-05T00:00:00.000Z"),
    ] {
        ids.push(create(db, json!({ "city": city, "customer": customer, "total": total, "date": date })));
    }
    let design = |city: &str, customer: &str| {
        json!({ "columns": [{ "name": "city", "isCategory": true, "sorting": city }, { "name": "customer", "sorting": customer },
            { "name": "total", "totalMode": "sum" }, { "name": "date" }], "sources": [{ "db": "orders" }, { "db": "offers" }] })
    };
    let view = |design: &Value, page: Value| read(app.view("orders", &design.to_string(), &page.to_string()).unwrap());
    let names = |v: &Value| -> Vec<String> {
        let name = |r: &Value| r["value"].as_str().or(r["values"]["customer"].as_str()).unwrap().to_string();
        v["rows"].as_array().unwrap().iter().map(name).collect()
    };
    let (up, down) = (design("ascending", "ascending"), design("descending", "descending"));
    let show = |page: Value| names(&view(&up, page));
    let back = |page: Value| names(&view(&down, page));

    assert_eq!(show(json!({})), ["Finland", "France", "Spain"]);
    assert_eq!(show(json!({ "openLevels": 1, "count": 3 })), ["Finland", "Oulu", "Eino"]);
    // The database is the origin unless the design says something else.
    let madrid = view(&up, json!({ "category": "Spain\\Madrid" }));
    assert_eq!(names(&madrid), ["Abel", "Ada", "Álvaro"]);
    let origins: Vec<_> = madrid["rows"].as_array().unwrap().iter().map(|r| r["origin"].as_str().unwrap()).collect();
    assert_eq!((origins, &madrid["rows"][0]["place"]), (vec!["offers", "orders", "orders"], &json!("3.1.1")));
    assert_eq!(madrid["rows"][0]["values"]["date"], "2026-05-05T00:00:00.000Z");

    // Pages below a category.
    let first = view(&up, json!({ "category": "Spain", "allOpen": true, "count": 2 }));
    assert_eq!((names(&first), &first["next"]), (vec!["Madrid".into(), "Abel".into()], &json!("3.1.1")));
    assert_eq!(show(json!({ "category": "Spain", "allOpen": true, "after": "3.1.1" })), ["Ada", "Álvaro", "Sevilla", "Ben"]);
    assert_eq!(show(json!({ "category": "Spain", "allOpen": true, "after": "1.1" })), [""; 0]);
    assert_eq!(show(json!({ "category": "Atlantis" })), [""; 0]);

    // A category itself, with its totals.
    let spain = view(&up, json!({ "key": "spain" }));
    assert_eq!((names(&spain), &spain["rows"][0]["totals"]["total"]), (vec!["Spain".into()], &json!(110.0)));
    assert_eq!(show(json!({ "category": "Spain", "key": "Sevilla", "allOpen": true })), ["Sevilla", "Ben"]);
    assert_eq!(show(json!({ "key": "Fin" })), [""; 0]);
    assert_eq!(show(json!({ "startsWith": "f" })), ["Finland", "France"]);
    assert_eq!(back(json!({ "startsWith": "f" })), ["France", "Finland"]);
    for (from, to, found) in [("G", "Z", vec!["Spain"]), ("Finland", "France", vec!["Finland", "France"]), ("Z", "A", vec![])] {
        assert_eq!(show(json!({ "from": from, "to": to })), found);
        assert_eq!(back(json!({ "from": from, "to": to })), found.into_iter().rev().collect::<Vec<_>>());
    }
    assert_eq!(
        (show(json!({ "from": "France" })), show(json!({ "to": "Franca" }))),
        (vec!["France".into(), "Spain".into()], vec!["Finland".into()])
    );

    // Documents.
    let of_madrid = |mut page: Value| {
        page["category"] = "Spain\\Madrid".into();
        (show(page.clone()), back(page))
    };
    assert_eq!(of_madrid(json!({ "key": "Ada" })), (vec!["Ada".into()], vec!["Ada".into()]));
    assert_eq!(of_madrid(json!({ "startsWith": "A" })).0, ["Abel", "Ada", "Álvaro"]);
    assert_eq!(of_madrid(json!({ "from": "Abf" })), (vec!["Ada".into(), "Álvaro".into()], vec!["Álvaro".into(), "Ada".into()]));
    let page = view(&up, json!({ "category": "Spain\\Madrid", "startsWith": "A", "count": 2 }));
    assert_eq!(page["next"], "3.1.2");
    assert_eq!(show(json!({ "category": "Spain\\Madrid", "startsWith": "A", "after": "3.1.2" })), ["Álvaro"]);
    assert!(app.view("orders", &up.to_string(), r#"{ "key": "a", "from": "b" }"#).is_err());

    // Only some documents.
    let some = json!([ids[5], ids[1], ids[0], "unknown"]);
    assert_eq!(show(json!({ "ids": some })), ["Finland", "Spain"]);
    let all = view(&up, json!({ "ids": some, "allOpen": true }));
    assert_eq!(names(&all), ["Finland", "Oulu", "Eino", "Spain", "Madrid", "Ada", "Álvaro"]);
    // Each is where it is without the list, whichever way the view is sorted.
    for (design, some) in [(&up, &some), (&down, &some)] {
        let whole = view(design, json!({ "allOpen": true }));
        let shown = view(design, json!({ "ids": some, "allOpen": true }));
        assert!(shown["rows"].as_array().unwrap().iter().all(|r| whole["rows"].as_array().unwrap().contains(r)));
    }
    let part = view(&up, json!({ "ids": some, "allOpen": true, "count": 3 }));
    assert_eq!((names(&part).len(), &part["next"]), (3, &json!("1.1.1")));
    assert_eq!(show(json!({ "ids": some, "allOpen": true, "after": "1.1.1" })), ["Spain", "Madrid", "Ada", "Álvaro"]);
    assert_eq!(show(json!({ "ids": some, "category": "Spain\\Madrid", "from": "Al" })), ["Álvaro"]);
    assert_eq!(show(json!({ "ids": [] })), [""; 0]);

    // By date.
    let mut dates = up.clone();
    dates["columns"][1] = json!({ "name": "date", "sorting": "ascending" });
    dates["columns"][3] = json!({ "name": "customer" });
    let page = json!({ "category": "Spain\\Madrid", "from": "2026-02-01T00:00:00.000Z", "to": "2026-12-31T00:00:00.000Z" });
    assert_eq!(names(&view(&dates, page)), ["Álvaro", "Abel"]);

    // Whatever changed in one of the databases is there the next time.
    app.update_doc("offers", &ids[4], r#"{ "city": "France\\Paris" }"#).unwrap();
    assert_eq!(show(json!({ "category": "France\\Paris" })), ["Abel", "Cleo"]);
}

/// The folders are in another database, and moving a document there changes the view.
#[test]
fn a_view_by_folders() {
    let dir = Dir::new("app-folders");
    let app = App::create(&dir.0.join("one"), "Our team", "anna/team", "anna-pass").unwrap();
    let ids = ["Ada", "Ben", "Cleo"].map(|n| app.create_doc("people", &json!({ "name": n }).to_string()).unwrap());
    let of = |id: &String| format!("mdbref:/people/{id}");
    let filing = app.tenant().open_db("folders").unwrap().filing("cabinet").unwrap();
    filing.add(&of(&ids[0]), &["friends"]).unwrap();
    filing.add(&of(&ids[1]), &["friends", "team"]).unwrap();
    let design = json!({ "columns": [{ "name": "in", "isCategory": true, "sorting": "ascending", "expression": mindoodb_core::expr::v::folders("cabinet") },
        { "name": "name", "sorting": "ascending" }], "filing": [{ "name": "cabinet", "store": "cabinet", "db": "folders" }] });
    let show = |design: &Value| -> Vec<String> {
        let page: Value = serde_json::from_str(&app.view("people", &design.to_string(), r#"{ "allOpen": true }"#).unwrap()).unwrap();
        let rows = page["rows"].as_array().unwrap().iter();
        rows.map(|r| r["value"].as_str().or(r["values"]["name"].as_str()).unwrap_or("-").to_string()).collect()
    };
    assert!(show(&design).join(" ").contains("friends Ada Ben team Ben"));
    filing.move_to(&of(&ids[0]), Some(&["friends"]), &["team"]).unwrap();
    assert!(show(&design).join(" ").contains("friends Ben team Ada Ben"));

    let mut without = design;
    without["filing"] = json!([]);
    assert!(app.view("people", &without.to_string(), "{}").unwrap_err().to_string().contains("no filing store"));
}

/// Step by step through a view, up and down, with all that a navigator can do.
#[test]
fn a_walk_through_a_view() {
    let dir = Dir::new("app-walk");
    let app = App::create(&dir.0.join("one"), "Our team", "anna/team", "anna-pass").unwrap();
    let create = |name: &str, city: Value, age: u32| {
        app.create_doc("people", &json!({ "name": name, "city": city, "age": age }).to_string()).unwrap()
    };
    let ada = create("Ada", json!(["Spain\\Madrid", "France\\Paris"]), 36);
    let ben = create("Ben", json!("Spain\\Madrid"), 40);
    let cleo = create("Cleo", json!("France\\Paris"), 39);
    create("Dan", json!("Spain\\Sevilla"), 20);
    let design =
        json!({ "columns": [{ "name": "city", "isCategory": true, "sorting": "ascending" }, { "name": "name", "sorting": "ascending" },
        { "name": "age", "totalMode": "sum" }] })
        .to_string();
    let ask = |walk: &Walk, op: Value| -> Value { serde_json::from_str(&walk.ask(&op.to_string()).unwrap()).unwrap() };
    let label = |r: &Value| {
        if r.is_null() {
            return "-".into();
        }
        r["value"].as_str().or(r["values"]["name"].as_str()).unwrap().to_string()
    };
    let labels = |v: &Value| -> Vec<String> { v.as_array().unwrap().iter().map(label).collect() };
    let entry = |r: &Value| json!({ "origin": r["origin"], "id": r["id"] });
    let of = |r: &Value| json!({ "origin": r["origin"], "path": r["path"] });

    let walk = app.walk("people", &design, "{}").unwrap();
    let go = |op: &str| label(&ask(&walk, json!({ "op": op })));
    assert_eq!(go("current"), "-");
    assert_eq!((go("next"), go("next"), go("next"), go("current")), ("France".into(), "Spain".into(), "-".into(), "Spain".into()));
    assert_eq!(
        (go("firstChild"), go("firstChild"), go("nextSibling"), go("nextSibling")),
        ("Madrid".into(), "Ada".into(), "Ben".into(), "-".into())
    );
    assert_eq!(
        (go("parent"), go("parent"), go("parent"), go("lastChild")),
        ("Madrid".into(), "Spain".into(), "-".into(), "Sevilla".into())
    );
    assert_eq!((go("prevSibling"), go("first"), go("prev"), go("last")), ("Madrid".into(), "France".into(), "-".into(), "Spain".into()));

    // Open and closed.
    let spain = ask(&walk, json!({ "op": "current" }));
    assert_eq!((&spain["path"], &spain["siblings"], &spain["isSelected"]), (&json!(["Spain"]), &json!(2), &json!(false)));
    ask(&walk, json!({ "op": "expand", "entries": [entry(&spain)], "on": true }));
    assert_eq!((go("next"), go("next"), go("prev")), ("Madrid".into(), "Sevilla".into(), "Madrid".into()));
    assert_eq!(ask(&walk, json!({ "op": "expansion" })), json!({ "all": false, "others": [entry(&spain)] }));
    ask(&walk, json!({ "op": "expandAll", "on": true }));
    assert_eq!(go("last"), "Dan");
    let back = ask(&walk, json!({ "op": "read", "count": 3, "backwards": true, "withCurrent": true }));
    assert_eq!(labels(&back), ["Dan", "Sevilla", "Ben"]);
    ask(&walk, json!({ "op": "setExpansion", "marks": { "all": false, "others": [] } }));
    ask(&walk, json!({ "op": "expandToLevel", "level": 1 }));
    ask(&walk, json!({ "op": "first" }));
    assert_eq!(labels(&ask(&walk, json!({ "op": "read", "count": 2 }))), ["Paris", "Ada"]);
    ask(&walk, json!({ "op": "expandToLevel", "level": 0 }));

    // To a place, and rows without going there.
    assert_eq!(label(&ask(&walk, json!({ "op": "goTo", "place": "2.1.2" }))), "Ben");
    assert_eq!(label(&ask(&walk, json!({ "op": "at", "place": "1.1.1" }))), "Ada");
    let madrid = ask(&walk, json!({ "op": "findCategory", "path": ["spain", "Madrid"] }));
    assert_eq!((madrid["place"].as_str(), madrid["children"].as_u64(), go("current")), (Some("2.1"), Some(2), "Ben".into()));
    assert_eq!(labels(&ask(&walk, json!({ "op": "children" }))), ["France", "Spain"]);
    assert_eq!(labels(&ask(&walk, json!({ "op": "children", "of": of(&madrid) }))), ["Ada", "Ben"]);
    let ben_row = ask(&walk, json!({ "op": "current" }));
    assert_eq!(ask(&walk, json!({ "op": "children", "of": of(&ben_row) })), json!([]));
    let part = |of: Value, categories: bool, from: &str, to: &str| {
        labels(&ask(&walk, json!({ "op": "childrenBetween", "of": of, "categories": categories, "from": from, "to": to })))
    };
    assert_eq!(part(of(&madrid), false, "B", "Z"), ["Ben"]);
    assert_eq!(part(Value::Null, true, "A", "France"), ["France"]);
    let starting = ask(&walk, json!({ "op": "childrenStarting", "of": of(&madrid), "categories": false, "text": "a" }));
    assert_eq!(labels(&starting), ["Ada"]);
    let root = ask(&walk, json!({ "op": "root" }));
    assert_eq!((root["descendants"].as_u64(), root["totals"]["age"].as_f64()), (Some(10), Some(171.)));

    // Documents and ids.
    let doc = |id: &str| json!({ "origin": "people", "id": id });
    let places = ask(&walk, json!({ "op": "places", "document": doc(&ada) }));
    assert_eq!(places.as_array().unwrap().iter().map(|r| r["place"].as_str().unwrap()).collect::<Vec<_>>(), ["1.1.1", "2.1.1"]);
    assert_eq!(ask(&walk, json!({ "op": "sorted", "documents": [doc(&ben), doc(&cleo), doc("no")] })), json!([doc(&cleo), doc(&ben)]));
    assert_eq!(ask(&walk, json!({ "op": "docIds", "origin": "people" })).as_array().unwrap().len(), 4);
    assert_eq!(ask(&walk, json!({ "op": "origins" })), json!(["people"]));

    // Selected.
    ask(&walk, json!({ "op": "select", "entries": [doc(&ben)], "on": true, "withCategories": true }));
    ask(&walk, json!({ "op": "expandAll", "on": true }));
    ask(&walk, json!({ "op": "first" }));
    assert_eq!(labels(&ask(&walk, json!({ "op": "read", "count": 9, "selectedOnly": true }))), ["Spain", "Madrid", "Ben"]);
    assert_eq!((go("prevSelected"), go("nextSelected"), go("nextSelected")), ("Madrid".into(), "Ben".into(), "-".into()));
    ask(&walk, json!({ "op": "select", "entries": [doc(&ben)], "on": false }));
    assert_eq!(ask(&walk, json!({ "op": "selection" }))["others"].as_array().unwrap().len(), 2);
    ask(&walk, json!({ "op": "selectAll", "on": true }));
    let all = ask(&walk, json!({ "op": "selection" }));
    assert_eq!(all, json!({ "all": true, "others": [] }));

    // It stays where it is when something comes before it, once it is told to look.
    ask(&walk, json!({ "op": "goTo", "place": "2.1.2" }));
    create("Abe", json!("Spain\\Madrid"), 1);
    assert_eq!(ask(&walk, json!({ "op": "update" })), json!({ "added": 1, "removed": 0 }));
    let now = ask(&walk, json!({ "op": "current" }));
    assert_eq!((label(&now), now["place"].as_str()), ("Ben".into(), Some("2.1.3")));

    // The row it is at is gone: the next one is in its place.
    let gone = app.walk("people", &design, r#"{ "category": "Spain\\Madrid" }"#).unwrap();
    let bea = create("Bea", json!("Spain\\Madrid"), 1);
    ask(&gone, json!({ "op": "update" }));
    assert_eq!(label(&ask(&gone, json!({ "op": "goTo", "place": "2.1.3" }))), "Bea");
    app.delete_doc("people", &bea).unwrap();
    assert_eq!(ask(&gone, json!({ "op": "update" })), json!({ "added": 0, "removed": 1 }));
    assert!(ask(&gone, json!({ "op": "current" })).is_null());
    assert_eq!(label(&ask(&gone, json!({ "op": "next" }))), "Ben");

    // Below a category, only some kinds, only some documents.
    let some = |options: Value| {
        let w = app.walk("people", &design, &options.to_string()).unwrap();
        ask(&w, json!({ "op": "expandAll", "on": true }));
        labels(&ask(&w, json!({ "op": "read", "count": 99 })))
    };
    assert_eq!(some(json!({ "category": "Spain\\Madrid" })), ["Abe", "Ada", "Ben"]);
    assert_eq!(some(json!({ "only": "categories" })), ["France", "Paris", "Spain", "Madrid", "Sevilla"]);
    assert_eq!(some(json!({ "only": "documents", "category": "France" })), ["Ada", "Cleo"]);
    assert_eq!(some(json!({ "ids": [ben] })), ["Spain", "Madrid", "Ben"]);
    let part = app.walk("people", &design, r#"{ "category": "Spain" }"#).unwrap();
    assert_eq!(label(&ask(&part, json!({ "op": "goTo", "place": "2.1.1" }))), "Abe");
    assert!(ask(&part, json!({ "op": "goTo", "place": "1.1" })).is_null() && ask(&part, json!({ "op": "at", "place": "2" })).is_null());
    assert_eq!(labels(&ask(&part, json!({ "op": "children", "of": of(&madrid) }))), ["Abe", "Ada", "Ben"]);
    assert_eq!(labels(&ask(&part, json!({ "op": "children", "of": of(&spain) }))), ["Madrid", "Sevilla"]);

    assert_eq!(some(json!({ "category": ["Spain", "Madrid"] })), ["Abe", "Ada", "Ben"]);
    // The nearest one around it that there is.
    assert_eq!(some(json!({ "category": "Spain\\Lugo\\Center", "nearest": true })), ["Madrid", "Abe", "Ada", "Ben", "Sevilla", "Dan"]);
    assert_eq!(some(json!({ "category": "Atlantis", "nearest": true, "only": "categories" })).len(), 5);
    let detailed = app.walk("people", &design, r#"{ "detail": true }"#).unwrap();
    let spain_in_detail = ask(&detailed, json!({ "op": "at", "place": "2" }));
    assert_eq!((&spain_in_detail["childCategories"], &spain_in_detail["descendantCategories"]), (&json!(2), &json!(2)));
    assert!(spain["childCategories"].is_null());

    // A category that comes later.
    let peru = app.walk("people", &design, r#"{ "category": "Peru" }"#).unwrap();
    ask(&peru, json!({ "op": "expandAll", "on": true }));
    assert!(ask(&peru, json!({ "op": "first" })).is_null());
    for op in [json!({ "op": "children" }), json!({ "op": "read", "count": 5 })] {
        assert_eq!(ask(&peru, op), json!([]));
    }
    create("Eva", json!("Peru\\Lima"), 5);
    ask(&peru, json!({ "op": "update" }));
    assert_eq!(labels(&ask(&peru, json!({ "op": "read", "count": 5 }))), ["Lima", "Eva"]);

    // Several categories as one list.
    let list = app.walk("people", &design, r#"{ "merge": [["Spain"], ["France", "Paris"], ["Atlantis"]] }"#).unwrap();
    let step = |op: &str| label(&ask(&list, json!({ "op": op })));
    assert_eq!((step("first"), step("next"), step("next"), step("prev")), ("Abe".into(), "Ada".into(), "Ben".into(), "Ada".into()));
    assert_eq!(labels(&ask(&list, json!({ "op": "roots" }))), ["Spain", "Paris"]);
    assert_eq!((ask(&list, json!({ "op": "count" })), ask(&list, json!({ "op": "count", "atMost": true }))), (json!(5), json!(6)));
    let page = ask(&list, json!({ "op": "page", "count": 2 }));
    let rest = ask(&list, json!({ "op": "page", "count": 9, "after": page["next"] }));
    assert_eq!(
        (labels(&page["rows"]), labels(&rest["rows"])),
        (vec!["Abe".into(), "Ada".into()], vec!["Ben".into(), "Cleo".into(), "Dan".into()])
    );
    assert_eq!(label(&ask(&list, json!({ "op": "goToCursor", "cursor": rest["rows"][1]["cursor"] }))), "Cleo");
    assert!(list.ask(r#"{ "op": "parent" }"#).is_err() && walk.ask(r#"{ "op": "page", "count": 1 }"#).is_err());

    // It does not keep the tenant open, and forgets nothing if the rows are made again.
    app.tenant().views().unwrap().remove(&app.tenant().views().unwrap().ids().unwrap()[0]).unwrap();
    ask(&walk, json!({ "op": "update" }));
    assert_eq!(go("current"), "Ben");
    assert_eq!(ask(&walk, json!({ "op": "selection" })), all);
    drop(app);
    assert!(walk.ask(r#"{ "op": "next" }"#).unwrap_err().to_string().contains("closed"));
}

/// One view with databases of two tenants that are open side by side.
#[test]
fn a_view_across_tenants() {
    let dir = Dir::new("app-tenants");
    let north = App::create(&dir.0.join("north"), "North", "anna/north", "pass-1").unwrap();
    let south = App::create(&dir.0.join("south"), "South", "cn=anna/o=south", "pass-2").unwrap();
    let order = |app: &App, customer: &str, total: u32| {
        app.create_doc("orders", &json!({ "customer": customer, "total": total }).to_string()).unwrap()
    };
    order(&north, "Acme", 10);
    let acme = order(&south, "Acme", 20);
    order(&south, "Zeta", 5);
    let design =
        json!({ "columns": [{ "name": "customer", "isCategory": true, "sorting": "ascending" }, { "name": "total", "totalMode": "sum" }],
        "sources": [{ "db": "orders" }, { "db": "orders", "tenant": south.tenant().id(), "origin": "south" }] })
        .to_string();
    let rows = |app: &App, design: &str| -> Vec<Value> {
        let all: Value = serde_json::from_str(&app.view("orders", design, r#"{ "allOpen": true }"#).unwrap()).unwrap();
        all["rows"].as_array().unwrap().clone()
    };
    let sums = |rows: &[Value]| -> Vec<(String, f64)> {
        let all = rows.iter().filter(|r| r["isCategory"] == true);
        all.map(|r| (r["value"].as_str().unwrap().into(), r["totals"]["total"].as_f64().unwrap())).collect()
    };
    let all = rows(&north, &design);
    assert_eq!(sums(&all), [("Acme".into(), 30.), ("Zeta".into(), 5.)]);
    let mut origins: Vec<_> = all.iter().filter(|r| r["isCategory"] == false).map(|r| r["origin"].as_str().unwrap()).collect();
    origins.sort();
    assert_eq!(origins, ["orders", "south", "south"]);

    // It follows what happens in both.
    let told = Arc::new(AtomicUsize::new(0));
    let count = told.clone();
    let _watch = north.watch_view("orders", &design, move || _ = count.fetch_add(1, Ordering::SeqCst)).unwrap();
    south.update_doc("orders", &acme, r#"{ "total": 25 }"#).unwrap();
    assert!(told.swap(0, Ordering::SeqCst) > 0);
    assert_eq!(sums(&rows(&north, &design))[0], ("Acme".into(), 35.));
    order(&north, "Beta", 1);
    assert!(told.load(Ordering::SeqCst) > 0);
    assert_eq!(sums(&rows(&north, &design)).len(), 3);

    // Without a name of its own the origin says which tenant. The other way round works as well, also at the same time.
    let back = json!({ "columns": [{ "name": "customer", "sorting": "ascending" }],
        "sources": [{ "db": "orders", "tenant": north.tenant().id() }, { "db": "orders", "tenant": south.tenant().id() }] })
    .to_string();
    let shown = rows(&south, &back);
    let mut origins: Vec<_> = shown.iter().map(|r| r["origin"].as_str().unwrap()).collect();
    origins.sort();
    origins.dedup();
    let from_north = format!("{}/orders", north.tenant().id());
    assert!(shown.len() == 4 && origins.len() == 2 && origins.contains(&from_north.as_str()) && origins.contains(&"orders"), "{origins:?}");
    std::thread::scope(|s| {
        s.spawn(|| {
            (0..20).for_each(|i| {
                order(&north, "Acme", i);
                assert!(!rows(&north, &design).is_empty());
            })
        });
        s.spawn(|| {
            (0..20).for_each(|i| {
                order(&south, "Acme", i);
                assert!(!rows(&south, &back).is_empty());
            })
        });
    });
    assert_eq!(sums(&rows(&north, &design))[0], ("Acme".into(), 35. + 2. * 190.));

    // It has to be open, and then the view goes on where it was.
    let id = south.tenant().id().to_string();
    south.pause().unwrap();
    drop(south);
    let e = format!("{:#}", north.view("orders", &design, "{}").unwrap_err());
    assert!(e.contains(&id) && e.contains("not open"), "{e}");
    let _south = App::open(&dir.0.join("south"), "pass-2").unwrap();
    assert_eq!(sums(&rows(&north, &design))[0], ("Acme".into(), 415.));
}

/// A tenant goes to a server and others join, with nothing but what the packages have.
#[test]
fn databases_on_this_device() {
    let dir = Dir::new("app-local");
    let (one, two) = (dir.0.join("one"), dir.0.join("two"));
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve(&dir.0.join("server"), &boss);
    let anna = App::create(&one, "Our team", "cn=anna/o=team", "anna-pass").unwrap();
    let here = |a: &App| a.databases().unwrap().into_iter().map(|d| (d.name, d.unsent)).collect::<Vec<_>>();
    let only_here = |r: anyhow::Result<()>| r.unwrap_err().is::<mindoodb_core::app::OnlyHere>();
    let doc = |a: &App, db: &str, title: &str| a.create_doc(db, &json!({ "title": title }).to_string()).unwrap();
    assert!(here(&anna).is_empty());
    let note = doc(&anna, "notes", "Milk");
    let file = anna.add_file("notes", &note, "a.txt", "text/plain", b"what is in it").unwrap();
    assert!(anna.doc("looked-at", "nothing").unwrap().is_none());
    assert_eq!(here(&anna), [("notes".into(), 3)]);
    assert!(only_here(anna.delete_database("notes", false)));
    anna.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    assert_eq!(here(&anna), [("notes".into(), 0)]);
    let link = anna.invite(None, 7, None).unwrap();
    App::ask_to_join(&two, &link, "cn=ben/o=team", "pass", "Phone").unwrap();
    anna.admit_everyone().unwrap();
    let ben = App::enter(&two, "pass", None).unwrap().unwrap();
    ben.sync(&["notes"]).unwrap();
    assert_eq!(here(&ben), [("notes".into(), 0)]);

    // A draft stays here: it is no database for others.
    let draft = ben.create_draft(None).unwrap();
    let in_draft = format!("draft:{draft}/notes");
    doc(&ben, &in_draft, "Secret");
    ben.sync(&[]).unwrap();
    assert_eq!(here(&ben), [("notes".into(), 1)]);
    let at_server = std::fs::read_dir(dir.0.join("server").join(anna.tenant().id()).join("stores")).unwrap();
    let names: Vec<String> = at_server.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    assert!(names.iter().any(|n| n == "notes") && !names.iter().any(|n| n.starts_with("draft")), "{names:?}");

    // Deleted here, also in the draft. A screen that shows it hears of that and of what comes later.
    assert!(only_here(ben.delete_database("notes", false)));
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    let _watch = ben.watch("notes", move || _ = count.fetch_add(1, Ordering::Relaxed)).unwrap();
    ben.set_search("notes", "{}").unwrap();
    ben.search("notes", "Milk", 5).unwrap();
    ben.pause().unwrap();
    ben.delete_database("notes", true).unwrap();
    assert!(calls.swap(0, Ordering::Relaxed) > 0 && here(&ben).is_empty() && !two.join("data/notes").exists());
    assert_eq!(serde_json::from_str::<Value>(&ben.draft_changes(&draft, None).unwrap()).unwrap(), json!([]));
    for wrong in ["directory", "userdirectory", "nothing"] {
        assert!(ben.delete_database(wrong, true).is_err());
    }
    // Looking at it does not bring it back, also after a restart. Naming it does.
    assert!(ben.doc("notes", &note).unwrap().is_none());
    ben.sync(&[]).unwrap();
    assert!(here(&ben).is_empty());
    drop((_watch, ben));
    let ben = App::open(&two, "pass").unwrap();
    ben.sync(&[]).unwrap();
    assert!(here(&ben).is_empty() && ben.doc("notes", &note).unwrap().is_none());
    let count = calls.clone();
    let _watch = ben.watch("notes", move || _ = count.fetch_add(1, Ordering::Relaxed)).unwrap();
    ben.sync(&["notes"]).unwrap();
    assert!(calls.load(Ordering::Relaxed) > 0 && ben.doc("notes", &note).unwrap().is_some());
    assert_eq!((ben.file("notes", &note, &file).unwrap(), here(&ben)), (b"what is in it".to_vec(), vec![("notes".into(), 0)]));
    // One that is written to after that is synced as before.
    ben.delete_database("notes", false).unwrap();
    doc(&ben, "notes", "New");
    assert_eq!(ben.sync(&[]).unwrap().sent, 1);
    assert_eq!(here(&ben), [("notes".into(), 0)]);
    // The list comes from what is stored: after a restart nothing was named or opened yet.
    doc(&ben, "old-version", "Forgotten");
    drop((_watch, ben));
    let ben = App::open(&two, "pass").unwrap();
    assert_eq!(here(&ben), [("notes".into(), 0), ("old-version".into(), 1)]);
    ben.delete_database("old-version", true).unwrap();
    assert!(!two.join("data/old-version").exists());
    assert_eq!(here(&ben), [("notes".into(), 0)]);

    // All of it.
    std::fs::write(two.join("mine.txt"), "of the app").unwrap();
    doc(&ben, "notes", "Unsent");
    assert!(only_here(ben.delete_tenant(false)) && ben.sync(&[]).is_ok());
    ben.delete_tenant(false).unwrap();
    let left: Vec<_> = std::fs::read_dir(&two).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["mine.txt"]);
    assert!(ben.sync(&[]).is_err() && ben.pause().is_err() && ben.create_doc("notes", "{}").is_err() && !App::is_in(&two));
    drop(ben);
    assert_eq!(std::fs::read_dir(&two).unwrap().count(), 1);
    anna.sync(&[]).unwrap();
    assert_eq!(here(&anna), [("notes".into(), 0)]);
    assert!(only_here(anna.delete_tenant(false)));
    anna.delete_tenant(true).unwrap();
    // The directory can have another one.
    App::create(&one, "Next", "cn=anna/o=team", "anna-pass").unwrap();
}

#[test]
fn a_team() {
    let dir = Dir::new("app-team");
    let (one, two) = (dir.0.join("one"), dir.0.join("two"));
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve(&dir.0.join("server"), &boss);
    let anna = App::create(&one, "Our team", "cn=anna/o=team", "anna-pass").unwrap();
    assert!(anna.invite(None, 7, None).is_err());
    let file = serde_json::to_string(&boss).unwrap();
    assert!(anna.publish(&url, Some((&file, "wrong"))).is_err() && anna.publish(&url, None).is_err() && anna.server().is_none());
    anna.publish(&url, Some((&file, "boss-pass"))).unwrap();
    let (tx, news) = std::sync::mpsc::channel();
    let following = anna.follow_server(move || _ = tx.send(())).unwrap();
    let wait = || news.recv_timeout(std::time::Duration::from_secs(20)).unwrap();
    wait();

    let link = anna.invite(Some("Everyone"), 7, None).unwrap();
    for (name, accept) in [("cn=eve/o=team", false), ("cn=ben/o=team", true)] {
        let at = if accept { two.clone() } else { dir.0.join("eve") };
        let code = App::ask_to_join(&at, &link, name, "pass", "Phone").unwrap();
        let waiting = anna.join_requests().unwrap();
        let [r] = &waiting[..] else { panic!("{waiting:?}") };
        assert_eq!((r.name.as_str(), r.device.as_str(), &r.code, r.is_proven, r.problems.len()), (name, "Phone", &code, false, 0));
        anna.decide_join_request(&r.id, accept).unwrap();
        assert!(anna.join_requests().unwrap().is_empty() && anna.decide_join_request(&r.id, true).is_err());
        assert_eq!(App::enter(&at, "pass", None).unwrap().is_some(), accept);
    }
    let ben = App::open(&two, "pass").unwrap();
    assert!(ben.invite(None, 1, None).is_err() && ben.join_requests().is_err());
    ben.sync(&[]).unwrap();
    while news.try_recv().is_ok() {}
    ben.create_doc("notes", r#"{ "title": "From Ben" }"#).unwrap();
    ben.sync(&[]).unwrap();
    wait();
    anna.sync(&["notes"]).unwrap();
    assert_eq!(titles(&anna), ["From Ben"]);
    drop(following);
}

fn add(app: &App, title: &str) {
    app.create_doc("notes", &json!({ "title": title }).to_string()).unwrap();
    assert_eq!(app.sync(&["notes"]).unwrap().refused, 0);
}
/// It was let in, but servers limit how often one can ask.
fn enter_soon(dir: &std::path::Path, password: &str, at: Option<&str>) -> App {
    for _ in 0..40 {
        if let Some(app) = App::enter(dir, password, at).unwrap() {
            return app;
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
    panic!("not let in")
}
/// All ways into a tenant, with nothing but what the packages have.
fn joining(dir: &std::path::Path, url: &str, boss: &str, boss_pass: &str) {
    let at = |n: &str| dir.join(n);
    let anna = App::create(&at("anna"), "Our team", "Anna/Team", "anna-pass").unwrap();
    anna.publish(url, Some((boss, boss_pass))).unwrap();
    add(&anna, "Milk");
    let all_have = |apps: &[&App], want: &[&str]| {
        // Twice: what the first got may be for the others.
        (0..2).for_each(|_| apps.iter().for_each(|a| assert_eq!(a.sync(&["notes"]).unwrap().refused, 0)));
        apps.iter().for_each(|a| assert_eq!(titles(a), want));
    };

    // A device of her own: nobody else has to do anything.
    let request = App::request_to_join(&at("tablet"), "Anna/Team", "tablet-pass", "Tablet").unwrap();
    assert!(request.starts_with("mdb://join-request/") && App::waiting_request(&at("tablet")).unwrap().as_ref() == Some(&request));
    let e = App::enter(&at("tablet"), "tablet-pass", None).err().unwrap().to_string();
    assert!(e.contains("address of the server"), "{e}");
    assert!(App::enter(&at("tablet"), "tablet-pass", Some(url)).unwrap().is_none());
    let seen = anna.read_request(&request).unwrap();
    assert_eq!((seen.device.as_str(), seen.is_own_name, Some(seen.code)), ("Tablet", true, App::waiting(&at("tablet")).unwrap()));
    assert!(anna.can_add_devices().unwrap() && anna.own_devices().unwrap().is_empty());
    anna.add_own_device(&request).unwrap();
    // It knows the address by now.
    let tablet = enter_soon(&at("tablet"), "tablet-pass", None);
    assert!(tablet.is_approved().unwrap() && tablet.admin().is_none() && App::waiting_request(&at("tablet")).unwrap().is_none());
    tablet.sync(&["notes"]).unwrap();
    add(&tablet, "From the tablet");
    all_have(&[&anna, &tablet], &["From the tablet", "Milk"]);

    // Somebody else, whose request goes to the administrator as a text.
    let request = App::request_to_join(&at("ben"), "Ben/Team", "ben-pass", "Phone").unwrap();
    let seen = anna.read_request(&request).unwrap();
    assert_eq!((seen.name.as_str(), seen.is_own_name, seen.problems.len()), ("cn=Ben/o=Team", false, 0));
    let e = anna.add_own_device(&request).unwrap_err().to_string();
    assert!(e.contains("Ben/Team") && e.contains("Anna/Team"), "{e}");
    assert!(tablet.decide_join_request(&request, true).is_err());
    anna.decide_join_request(&request, false).unwrap();
    assert!(App::enter(&at("ben"), "ben-pass", Some(url)).unwrap().is_none());
    anna.decide_join_request(&request, true).unwrap();
    let ben = enter_soon(&at("ben"), "ben-pass", None);
    assert!(ben.is_approved().unwrap());
    all_have(&[&ben], &["From the tablet", "Milk"]);

    // Links for one person and for everybody.
    for (name, person) in [("Cleo", Some("Cleo/Team")), ("Dora", None)] {
        let link = anna.invite(Some("Note"), 7, person).unwrap();
        App::ask_to_join(&at(name), &link, &format!("{name}/Team"), "pass", "Phone").unwrap();
        assert!(App::enter(&at(name), "pass", None).unwrap().is_none());
        let waiting = anna.join_requests().unwrap();
        let [r] = &waiting[..] else { panic!("{waiting:?}") };
        assert_eq!((r.name.clone(), r.is_proven, r.problems.len()), (format!("cn={name}/o=Team"), person.is_some(), 0));
        anna.decide_join_request(&r.id, true).unwrap();
        let app = enter_soon(&at(name), "pass", None);
        all_have(&[&app], &["From the tablet", "Milk"]);
    }

    // After somebody left, the next one comes in all the same.
    anna.remove_member("Cleo/Team", None, false).unwrap();
    let link = anna.invite(None, 7, Some("Emil/Team")).unwrap();
    App::ask_to_join(&at("Emil"), &link, "Emil/Team", "pass", "Phone").unwrap();
    anna.decide_join_request(&anna.join_requests().unwrap()[0].id, true).unwrap();
    all_have(&[&enter_soon(&at("Emil"), "pass", None)], &["From the tablet", "Milk"]);

    // Somebody who was let in adds devices too, and those go on doing it.
    let mut last = ben;
    for n in ["ben-2", "ben-3"] {
        let request = App::request_to_join(&at(n), "Ben/Team", "pass", n).unwrap();
        last.add_own_device(&request).unwrap();
        last = enter_soon(&at(n), "pass", Some(url));
        last.sync(&["notes"]).unwrap();
        add(&last, n);
    }
    let ben = App::open(&at("ben"), "ben-pass").unwrap();
    all_have(&[&ben, &last, &anna, &tablet], &["ben-2", "ben-3", "From the tablet", "Milk"]);

    // The first one takes a device back.
    let mut devices = ben.own_devices().unwrap();
    devices.sort_by(|a, b| a.label.cmp(&b.label));
    assert_eq!(devices.iter().map(|d| d.label.as_str()).collect::<Vec<_>>(), ["ben-2", "ben-3"]);
    assert_eq!(devices[1].code, last.device_code());
    ben.remove_own_device(&devices[1].id).unwrap();
    ben.sync(&[]).unwrap();
    assert_eq!(ben.own_devices().unwrap().len(), 1);
    add(&anna, "Later");
    assert!(last.sync(&["notes"]).is_err());
    all_have(&[&ben, &anna, &tablet], &["ben-2", "ben-3", "From the tablet", "Later", "Milk"]);

    // An administrator has devices deleted: one that a person added, as in Haven, and one that
    // its person took back before. What they did not send is lost.
    let key = |a: &App, pass: &str| a.tenant().private_user(pass).unwrap().user_signing_key_pair.public_key;
    let (admin, tablets, bens) = (&anna.admin().unwrap(), key(&tablet, "tablet-pass"), key(&last, "pass"));
    let keys = [tablets.as_str()];
    let change = mindoodb_core::people::UserChange { revoke: &keys, wipe: Some(&keys), ..Default::default() };
    anna.tenant().update_user(admin, "cn=Anna/o=Team", &change).unwrap();
    anna.tenant().request_wipe(admin, "cn=Ben/o=Team", &[&bens]).unwrap();
    anna.sync(&[]).unwrap();
    for (app, n) in [(&tablet, "tablet"), (&last, "ben-3")] {
        app.create_doc("notes", "{}").unwrap();
        let e = app.sync(&["notes"]).unwrap_err();
        assert!(e.is::<mindoodb_core::app::Wiped>(), "{n}: {e:#}");
        assert!(!App::is_in(&at(n)) && std::fs::read_dir(at(n)).unwrap().next().is_none(), "{n}");
        assert!(app.sync(&[]).is_err() && app.create_doc("notes", "{}").is_err());
    }
    all_have(&[&ben, &anna], &["ben-2", "ben-3", "From the tablet", "Later", "Milk"]);
}
#[test]
fn all_ways_into_a_tenant() {
    let dir = Dir::new("app-joining");
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve(&dir.0.join("server"), &boss);
    joining(&dir.0, &url, &serde_json::to_string(&boss).unwrap(), "boss-pass");
}
/// At a server that runs already, see `interop/joining.sh`.
#[test]
#[ignore]
fn all_ways_into_a_tenant_elsewhere() {
    let [url, file, password] = ["URL", "USER", "PASSWORD"].map(|n| std::env::var(format!("MINDOODB_SERVER_{n}")).unwrap());
    joining(&Dir::new("app-joining-elsewhere").0, &url, &std::fs::read_to_string(file).unwrap(), &password);
}

/// Files piece by piece, and reading anywhere in them.
#[test]
fn files_in_pieces() {
    let dir = Dir::new("app-files");
    let app = Arc::new(App::create(&dir.0.join("a"), "Films", "Anna Smith/Team", "pw").unwrap());
    assert_eq!(app.tenant().private_user("pw").unwrap().username, "cn=Anna Smith/o=Team");
    let doc = app.create_doc("films", "{}").unwrap();
    let all: Vec<u8> = (0..1_000_000u32).map(|i| (i * 7 / 5) as u8).collect();

    let w = app.write_file("films", &doc, "a.mp4", "video/mp4").unwrap();
    all[..700_000].chunks(33_333).for_each(|c| w.write(c.to_vec()).unwrap());
    // The document can be changed meanwhile.
    app.update_doc("films", &doc, &json!({ "title": "Sea" }).to_string()).unwrap();
    assert_eq!(app.files("films", &doc).unwrap(), "[]");
    let file = w.finish().unwrap();
    assert!(w.write(vec![1]).is_err() && w.finish().is_err());
    let more = app.append_file("films", &doc, &file).unwrap();
    more.write(all[700_000..].to_vec()).unwrap();
    assert_eq!(more.finish().unwrap(), file);
    let seen: Value = serde_json::from_str(&app.doc("films", &doc).unwrap().unwrap()).unwrap();
    assert_eq!(seen["title"], "Sea");

    let r = app.open_file("films", &doc, &file).unwrap();
    assert_eq!(r.size(), 1_000_000);
    for (start, len) in [(0, 10), (262_140, 9), (699_999, 2), (100, 600_000), (999_990, 100), (5, 0), (1_000_000, 5), (u64::MAX, u64::MAX)]
    {
        let from = start.min(1_000_000) as usize;
        let to = start.saturating_add(len).min(1_000_000) as usize;
        assert!(r.read(start, len).unwrap() == all[from..to], "{start} {len}");
    }
    assert!(app.file("films", &doc, &file).unwrap() == all);

    // What was not finished is not there, nor its chunks.
    let chunks = || app.tenant().store("films", mindoodb_core::tenant::Kind::Attachments).unwrap().lock().unwrap().count().unwrap();
    let before = chunks();
    let w = app.write_file("films", &doc, "b.mp4", "video/mp4").unwrap();
    (0..40).for_each(|_| w.write(all[..262_144].to_vec()).unwrap());
    w.cancel();
    assert!(w.finish().is_err());
    assert_eq!((chunks(), app.files("films", &doc).unwrap().matches("attachmentId").count()), (before, 1));
    assert!(app.write_file("films", "nothing", "b", "text/plain").is_err());
    assert!(app.append_file("films", &doc, "nothing").is_err() && app.open_file("films", &doc, "nothing").is_err());

    // A document that is deleted while the file comes stays deleted.
    let w = app.write_file("films", &doc, "c.mp4", "video/mp4").unwrap();
    w.write(all[..300_000].to_vec()).unwrap();
    app.delete_doc("films", &doc).unwrap();
    _ = w.finish();
    assert_eq!(app.doc("films", &doc).unwrap(), None);
    let empty = app.create_doc("films", "{}").unwrap();
    let file = app.write_file("films", &empty, "d", "text/plain").unwrap().finish().unwrap();
    assert_eq!(app.open_file("films", &empty, &file).unwrap().read(0, 9).unwrap(), Vec::<u8>::new());
}

/// How far a sync is, and ending it early.
#[test]
fn progress() {
    let dir = Dir::new("app-progress");
    let boss = PrivateUserId::create("cn=boss", "boss-pass").unwrap();
    let (url, _running) = serve(&dir.0.join("server"), &boss);
    let app = App::create(&dir.0.join("a"), "Films", "Anna Smith/Team", "pw").unwrap();
    app.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    for i in 0..600 {
        app.create_doc("films", &json!({ "n": i }).to_string()).unwrap();
    }
    let film = app.create_doc("films", "{}").unwrap();
    app.add_file("films", &film, "a", "video/mp4", &vec![7; 1_000_000]).unwrap();

    let all = std::sync::Mutex::new(vec![]);
    // Ended at the first batch of documents.
    let first = app.sync_with(&[], &|p| {
        if p.db == "films" && p.entries > 0 {
            app.cancel_sync();
        }
    });
    let first = first.unwrap();
    assert!(first.cancelled && first.sent > 0 && first.sent < 602, "{first:?}");
    let rest = app.sync_with(&[], &|p| all.lock().unwrap().push(p)).unwrap();
    let all = all.into_inner().unwrap();
    assert!(!rest.cancelled && rest.sent > 0, "{rest:?}");
    assert!(all.is_sorted_by_key(|p| p.fraction) && all.is_sorted_by_key(|p| p.bytes), "{all:#?}");
    let last = all.last().unwrap();
    assert_eq!((last.fraction, last.entries), (1., rest.sent + rest.received));
    assert!(all.iter().any(|p| p.files && p.sending && p.bytes >= 1_000_000));
    assert_eq!(app.sync(&[]).unwrap(), Default::default());
}

/// In a browser a sync lets others go first every now and then. Each part has to get further, however
/// long it takes only to find out what is missing.
#[test]
fn a_sync_in_parts_comes_to_its_end() {
    let dir = Dir::new("app-parts");
    let boss = PrivateUserId::create("cn=boss", "boss-pass").unwrap();
    let (url, _running) = serve(&dir.0.join("server"), &boss);
    let app = App::create(&dir.0.join("a"), "Films", "Anna Smith/Team", "pw").unwrap();
    app.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    let in_parts = || {
        let mut run = app.start_sync(&["films"]).unwrap();
        for part in 1..60 {
            // There is never any time left.
            match app.sync_part(run, &|_| (), &|| true).unwrap() {
                Ok(done) => return (done, part),
                Err(more) => run = more,
            }
        }
        panic!("it goes on forever");
    };
    in_parts();
    for (round, new) in [(0, 1300), (1, 700)] {
        for i in 0..new {
            app.create_doc("films", &json!({ "round": round, "n": i }).to_string()).unwrap();
        }
        let (done, parts) = in_parts();
        assert!(done.sent == new && !done.cancelled && done.refused == 0 && parts > 2, "{done:?} in {parts} parts");
    }
    assert_eq!(in_parts(), (Default::default(), 1));
}

/// All kinds of values, and changes inside of a document.
#[test]
fn kinds_of_values() {
    let dir = Dir::new("app-values");
    let app = App::create(&dir.0.join("a"), "Notes", "Anna Smith/Team", "pw").unwrap();
    let new = json!({
        "title": "Tea", "state": { "$mindoo": "atomic", "value": "open" }, "likes": { "$mindoo": "counter", "value": 2 },
        "due": { "$mindoo": "timestamp", "value": 1_800_000_000_123i64 }, "raw": { "$mindoo": "bytes", "value": "AQL/" },
    });
    let id = app.create_doc("n", &new.to_string()).unwrap();
    let read = |s: String| serde_json::from_str::<Value>(&s).unwrap();
    let doc = || read(app.doc("n", &id).unwrap().unwrap());
    let edit = |since: Option<&str>, steps: Value| app.edit_doc("n", &id, &steps.to_string(), since);
    let text = |field: &str| read(app.text("n", &id, field).unwrap().unwrap());
    assert_eq!((&doc()["state"], &doc()["likes"], &doc()["due"]), (&json!("open"), &json!(2), &json!("2027-01-15T08:00:00.123Z")));
    assert_eq!(doc()["raw"], json!([1, 2, 255]));

    edit(
        None,
        json!([
            { "do": "set", "field": ["address", "city"], "value": "Rome" }, { "do": "add", "field": "likes", "amount": 3 },
            { "do": "add", "field": "views", "amount": 1 }, { "do": "remove", "field": "state" },
            { "do": "insert", "field": "tags", "values": ["b", "c"] }, { "do": "insert", "field": "tags", "at": 0, "values": ["a"] },
            { "do": "take", "field": "tags", "at": 1, "count": 1 }, { "do": "write", "field": ["body", "text"], "text": "Hello world" },
            { "do": "splice", "field": "title", "at": 3, "delete": 0, "insert": "!" },
            { "do": "format", "field": ["body", "text"], "at": 0, "length": 5, "marks": { "bold": true } },
        ]),
    )
    .unwrap();
    let now = doc();
    assert_eq!((&now["address"]["city"], &now["likes"], &now["views"]), (&json!("Rome"), &json!(5), &json!(1)));
    assert_eq!((&now["state"], &now["tags"], &now["title"]), (&Value::Null, &json!(["a", "c"]), &json!("Tea!")));
    let seen = text(r#"["body", "text"]"#);
    let spans = json!([{ "type": "text", "value": "Hello", "marks": { "bold": true } }, { "type": "text", "value": " world" }]);
    assert_eq!((&seen["text"], &seen["spans"]), (&json!("Hello world"), &spans));

    // Two people write in the same text: neither takes the other's words away.
    let title = text("\"title\"");
    let version = title["version"].as_str();
    edit(None, json!([{ "do": "write", "field": "title", "text": "Green Tea!" }])).unwrap();
    edit(version, json!([{ "do": "write", "field": "title", "text": "Tea! For two" }])).unwrap();
    assert_eq!(doc()["title"], "Green Tea! For two");
    let mut more = seen["spans"].as_array().unwrap().clone();
    more.push(json!({ "type": "block", "value": { "type": "paragraph", "parents": [], "attrs": {} } }));
    more.push(json!({ "type": "text", "value": "Bye" }));
    edit(seen["version"].as_str(), json!([{ "do": "writeSpans", "field": ["body", "text"], "spans": more }])).unwrap();
    assert_eq!(text(r#"["body", "text"]"#)["spans"], json!(more));

    // All or nothing.
    let wrong = edit(None, json!([{ "do": "remove", "field": "title" }, { "do": "add", "field": "due", "amount": 1 }]));
    assert!(wrong.is_err() && doc()["title"] == "Green Tea! For two");
    assert!(edit(None, json!([{ "do": "nothing" }])).is_err() && edit(Some("x"), json!([{ "do": "remove", "field": "title" }])).is_err());
    assert_eq!((text("\"missing\"")["text"].as_str(), app.text("n", "nobody", "\"a\"").unwrap()), (Some(""), None));
    assert!(app.text("n", &id, "\"due\"").is_err());
}

/// A tenant on a server, with Anna, who founded it, and Ben. Both know each other's endpoint.
fn team(dir: &Dir, ends: [Arc<dyn Endpoint>; 2]) -> ([Arc<App>; 2], String, tokio::runtime::Runtime) {
    let boss = PrivateUserId::create("cn=boss", "boss-pass").unwrap();
    let (url, running) = serve(&dir.0.join("server"), &boss);
    let anna = Arc::new(App::create(&dir.0.join("one"), "Our team", "Anna/Team", "anna-pass").unwrap());
    anna.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    let link = anna.invite(None, 1, None).unwrap();
    App::ask_to_join(&dir.0.join("two"), &link, "Ben/Team", "ben-pass", "Phone").unwrap();
    anna.admit_everyone().unwrap();
    let ben = Arc::new(App::enter(&dir.0.join("two"), "ben-pass", None).unwrap().unwrap());
    let [a, b] = ends;
    anna.start_direct(a, "Anna's laptop").unwrap();
    ben.start_direct(b, "Ben's phone").unwrap();
    for app in [&anna, &ben, &anna] {
        app.sync(&[]).unwrap();
    }
    ([anna, ben], url, running)
}
fn other(app: &App) -> String {
    let all = app.devices().unwrap();
    assert_eq!(all.len(), 1, "{all:?}");
    all[0].id.clone()
}

#[test]
fn directly_between_devices() {
    let dir = Dir::new("app-direct");
    let ends = [Arc::new(Loopback::default()), Arc::new(Loopback::default())];
    let ([anna, ben], _, running) = team(&dir, [ends[0].clone(), ends[1].clone()]);
    // Nothing goes through the server from here on.
    drop(running);
    let d = anna.devices().unwrap().remove(0);
    assert_eq!((d.name.as_str(), d.label.as_str(), d.is_mine), ("cn=Ben/o=Team", "Ben's phone", false));

    let note = anna.create_doc("notes", &json!({ "title": "Milk" }).to_string()).unwrap();
    let file = anna.add_file("notes", &note, "a.txt", "text/plain", b"what is in it").unwrap();
    let steps = std::sync::Mutex::new(vec![]);
    let got = ben.sync_device(&other(&ben), &["notes"], &|p| steps.lock().unwrap().push(p.fraction)).unwrap();
    assert!(got.received > 1 && got.refused == 0, "{got:?}");
    assert!(steps.lock().unwrap().windows(2).all(|w| w[0] <= w[1]) && steps.lock().unwrap().last() == Some(&1.));
    assert_eq!((titles(&ben), ben.file("notes", &note, &file).unwrap()), (vec!["Milk".into()], b"what is in it".to_vec()));

    // The other way, by whoever asks. The list on the other device hears of it.
    let heard = Arc::new(AtomicUsize::new(0));
    let count = heard.clone();
    let _watch = anna.watch("notes", move || _ = count.fetch_add(1, Ordering::Relaxed)).unwrap();
    ben.create_doc("notes", &json!({ "title": "Bread" }).to_string()).unwrap();
    ben.update_doc("notes", &note, &json!({ "title": "Oat milk" }).to_string()).unwrap();
    let sent = ben.sync_device(&other(&ben), &[], &|_| ()).unwrap();
    assert!(sent.sent == 2 && sent.refused == 0 && heard.load(Ordering::Relaxed) > 0, "{sent:?}");
    assert_eq!(titles(&anna), ["Bread", "Oat milk"]);

    // Both at the same time, and into each other.
    std::thread::scope(|s| {
        for (app, title) in [(&anna, "A"), (&ben, "B")] {
            s.spawn(move || {
                for n in 0..10 {
                    app.create_doc("notes", &json!({ "title": format!("{title}{n}") }).to_string()).unwrap();
                    app.sync_device(&other(app), &[], &|_| ()).unwrap();
                }
            });
        }
    });
    assert_eq!((titles(&anna).len(), titles(&anna)), (22, titles(&ben)));

    // Only what both have.
    anna.create_doc("private", "{}").unwrap();
    ben.sync_device(&other(&ben), &[], &|_| ()).unwrap();
    anna.sync_device(&other(&anna), &[], &|_| ()).unwrap();
    assert!(!ben.tenant().db_ids().unwrap().contains("private"));

    anna.stop_direct();
    assert!(!anna.is_direct() && ben.sync_device(&other(&ben), &[], &|_| ()).is_err());
    assert!(anna.sync_device(&other(&ben), &[], &|_| ()).is_err());
}

/// Between devices nobody else checks who asks and who wrote.
#[test]
fn directly_only_what_is_allowed() {
    use mindoodb_core::rights::Rule;
    let dir = Dir::new("app-direct-no");
    let ends = [Arc::new(Loopback::default()), Arc::new(Loopback::default())];
    let ([anna, ben], _, _running) = team(&dir, [ends[0].clone(), ends[1].clone()]);
    let (t, to_ben) = (anna.tenant(), other(&anna));
    for db in ["notes", "secret", "readable"] {
        anna.create_doc(db, &json!({ "title": "x" }).to_string()).unwrap();
    }
    ben.sync_device(&other(&ben), &["notes", "secret", "readable"], &|_| ()).unwrap();

    // A stranger with a valid endpoint, and one that asks for something else.
    let stranger = Arc::new(Loopback::default());
    let at =
        |e: &Arc<Loopback>, tenant: &str, db: &str| PeerStore::new(e.clone(), ends[0].id(), tenant, db, mindoodb_core::tenant::Kind::Docs);
    assert!(at(&stranger, t.id(), "notes").call("getStoreHead", json!([])).is_err());
    let no = |tenant: &str, db: &str, method: &str| at(&ends[1], tenant, db).call(method, json!([[]])).unwrap_err().to_string();
    at(&ends[1], t.id(), "notes").call("getStoreHead", json!([])).unwrap();
    assert!(no("other", "notes", "getStoreHead").contains("no database"));
    assert!(no(t.id(), "nothing", "getStoreHead").contains("no database"));
    assert!(!t.db_ids().unwrap().contains("nothing"));
    assert!(no(t.id(), "joinrequests", "getStoreHead").contains("join"));
    assert!(no(t.id(), "notes", "purgeDocHistory").contains("not allowed"));
    assert!(no(t.id(), "notes", "applyWitnessReceipts").contains("not allowed"));

    // Ben loses rights, and his device does not know it yet.
    let admin = &anna.admin().unwrap();
    let deny = |id: &str, op: &str, db: &str| {
        let who = ["cn=Ben/o=Team"];
        t.set_rule(admin, &Rule { id, op, db, users: &who, deny: true, ..Default::default() }).unwrap();
    };
    t.set_policy(admin, None, &[("disableAllAccessChecksAndPolicies", json!(false))]).unwrap();
    deny("no-read", "doc_read", "secret");
    deny("no-change", "doc_create", "readable");
    ben.create_doc("notes", &json!({ "title": "fine" }).to_string()).unwrap();
    ben.create_doc("readable", &json!({ "title": "not fine" }).to_string()).unwrap();
    assert!(no(t.id(), "secret", "getStoreHead").contains("read access"));
    // Anna's device fetches it, and Ben's sends it by itself.
    for _ in 0..2 {
        anna.sync_device(&to_ben, &[], &|_| ()).unwrap();
        let n =
            |app: &App, db: &str| serde_json::from_str::<Value>(&app.query(db, "{}").unwrap()).unwrap()["rows"].as_array().unwrap().len();
        assert_eq!((n(&anna, "notes"), n(&anna, "readable")), (2, 1));
        // It is not even stored.
        let stored = t.open_db("readable").unwrap().peer(mindoodb_core::tenant::Kind::Docs).unwrap().lock().unwrap().count().unwrap();
        assert_eq!(stored, 1);
        ben.sync_device(&other(&ben), &[], &|_| ()).unwrap();
    }
}

/// A device leaves out what a server would leave out, and gives the rest.
#[test]
fn directly_the_part_one_may_see() {
    use mindoodb_core::db::NewDoc;
    use mindoodb_core::distribution::Share;
    use mindoodb_core::rights::Rule;
    use mindoodb_core::tenant::Kind;
    let dir = Dir::new("app-direct-part");
    let ends = [Arc::new(Loopback::default()), Arc::new(Loopback::default())];
    let ([anna, ben], _, _running) = team(&dir, [ends[0].clone(), ends[1].clone()]);
    let (t, admin) = (anna.tenant(), &anna.admin().unwrap());
    let from_anna = |kind| PeerStore::new(ends[1].clone(), ends[0].id(), t.id(), "notes", kind);
    let get = |kind, method: &str, args: Value| from_anna(kind).call(method, args).unwrap();
    let ids = |app: &App, kind| {
        let all = app.tenant().open_db("notes").unwrap().peer(kind).unwrap().lock().unwrap().all_ids().unwrap();
        all.into_iter().collect::<BTreeSet<String>>()
    };
    let sync = |app: &Arc<App>| app.sync_device(&other(app), &["notes"], &|_| ()).unwrap();
    // Nothing that is asked tells of these entries.
    let hidden = |kind, doc: &str, hidden: &BTreeSet<String>| {
        assert!(!hidden.is_empty());
        for (method, args) in [
            ("getAllIds", json!([])),
            ("getEntries", json!([hidden])),
            ("findNewEntries", json!([[]])),
            ("findNewEntriesForDoc", json!([[], doc])),
            ("findEntries", json!(["doc_create", null, null])),
            ("scanEntriesSince", json!([null, 1000])),
            ("scanEntriesSince", json!([null, 1])),
            ("planDocumentMaterialization", json!([doc])),
            ("planDocumentMaterializationBatch", json!([[doc]])),
        ] {
            let got = get(kind, method, args).to_string();
            assert!(!hidden.iter().any(|id| got.contains(&format!("\"{id}\""))), "{method}: {got}");
        }
        for id in hidden {
            assert_eq!(get(kind, "getEntryMetadata", json!([id])), Value::Null);
            assert_eq!(get(kind, "resolveDependencies", json!([id, {}])), json!([]));
        }
    };

    t.set_policy(admin, None, &[("disableAllAccessChecksAndPolicies", json!(false))]).unwrap();
    t.set_policy(admin, Some("notes"), &[("docReadScope", json!("own"))]).unwrap();
    // Anna sees all, or she could not change his.
    let all = Rule { id: "anna", op: "doc_read_all", db: "notes", users: &["cn=Anna/o=Team"], ..Default::default() };
    t.set_rule(admin, &all).unwrap();
    let hers = anna.create_doc("notes", &json!({ "title": "Anna's" }).to_string()).unwrap();
    anna.add_file("notes", &hers, "a.txt", "text/plain", b"what is in it").unwrap();
    let hers_ids = [Kind::Docs, Kind::Attachments].map(|k| ids(&anna, k));
    let his = ben.create_doc("notes", &json!({ "title": "Ben's" }).to_string()).unwrap();
    ben.add_file("notes", &his, "b.txt", "text/plain", b"of Ben").unwrap();
    assert_eq!(sync(&ben).refused, 0);
    anna.update_doc("notes", &his, &json!({ "title": "Ben's, seen by Anna" }).to_string()).unwrap();
    sync(&ben);
    assert_eq!((titles(&anna).len(), titles(&ben)), (2, vec!["Ben's, seen by Anna".to_string()]));
    for (kind, all) in [Kind::Docs, Kind::Attachments].into_iter().zip(&hers_ids) {
        hidden(kind, &hers, all);
        assert!(ids(&ben, kind).is_disjoint(all));
    }
    // It is told what it has, or it would send that again each time.
    assert_eq!(get(Kind::Docs, "hasEntries", json!([hers_ids[0]])).as_array().unwrap().len(), hers_ids[0].len());
    let again = sync(&ben);
    assert_eq!((again.sent, again.received, again.refused), (0, 0, 0));
    // With the right it starts over and gets what it was not shown.
    t.set_policy(admin, Some("notes"), &[("docReadScope", json!("all"))]).unwrap();
    sync(&ben);
    assert_eq!(titles(&ben), ["Anna's", "Ben's, seen by Anna"]);
    assert!([Kind::Docs, Kind::Attachments].iter().zip(&hers_ids).all(|(k, all)| ids(&ben, *k).is_superset(all)));

    // The same for a document key.
    t.keys().create(t.id(), "secret", None).unwrap();
    let share = |pull: &[&str]| {
        let pull = pull.iter().map(|p| p.to_string()).collect();
        t.publish_key(admin, &Share { key_id: "secret", versions: t.key_versions("secret"), pull, ..Default::default() }).unwrap();
    };
    share(&["cn=Ben/o=Team"]);
    let before = ids(&anna, Kind::Docs);
    let db = t.open_db("notes").unwrap();
    let secret = db.create_doc(NewDoc { key_id: Some("secret"), ..Default::default() }).unwrap();
    let secrets: BTreeSet<String> = ids(&anna, Kind::Docs).difference(&before).cloned().collect();
    anna.create_doc("notes", &json!({ "title": "For all" }).to_string()).unwrap();
    sync(&ben);
    assert_eq!(titles(&ben), ["Anna's", "Ben's, seen by Anna", "For all"]);
    hidden(Kind::Docs, &secret.id, &secrets);
    assert_eq!(get(Kind::Docs, "hasEntries", json!([secrets])), json!([]));
    assert!(ids(&ben, Kind::Docs).is_disjoint(&secrets));
    share(&[]);
    sync(&ben);
    assert!(ids(&ben, Kind::Docs).is_superset(&secrets));
}

#[test]
fn what_is_shown_tells_of_other_databases() {
    let dir = Dir::new("app-shown");
    let app = App::create(&dir.0, "Team", "cn=Anna/o=Team", "pw").unwrap();
    let heard = [(); 3].map(|_| Arc::new(AtomicUsize::new(0)));
    let tell = |n: usize| {
        let count = heard[n].clone();
        move || _ = count.fetch_add(1, Ordering::Relaxed)
    };
    let query = json!({ "include": { "customer": { "db": "customers", "cardinality": "one", "localKey": "customer" } } }).to_string();
    let design =
        json!({ "columns": [{ "name": "title" }], "sources": [{ "db": "a", "origin": "a" }, { "db": "b", "origin": "b" }] }).to_string();
    let _watches = [
        app.watch("orders", tell(0)).unwrap(),
        app.watch_query("orders", &query, tell(1)).unwrap(),
        app.watch_view("orders", &design, tell(2)).unwrap(),
    ];
    let now = || [0, 1, 2].map(|n| heard[n].swap(0, Ordering::Relaxed) > 0);
    for (db, who) in [("orders", [true, true, false]), ("customers", [false, true, false]), ("b", [false, false, true])] {
        app.create_doc(db, "{}").unwrap();
        assert_eq!(now(), who, "{db}");
    }
    // `query` says what is wrong, and the next change may make it work.
    assert!(app.watch_query("orders", "nonsense", || ()).is_ok() && app.watch_view("orders", "{}", || ()).is_ok());
    assert!(app.watch("no name!/", || ()).is_err());
}

#[test]
fn views_need_no_name() {
    let dir = Dir::new("app-views");
    let app = App::create(&dir.0, "Team", "cn=Anna/o=Team", "pw").unwrap();
    for n in 0..3 {
        app.create_doc("a", &json!({ "title": format!("A{n}") }).to_string()).unwrap();
    }
    app.create_doc("b", &json!({ "title": "B" }).to_string()).unwrap();
    let rows = |db: &str, design: &str| {
        let page: Value = serde_json::from_str(&app.view(db, design, "{}").unwrap()).unwrap();
        page["rows"].as_array().unwrap().len()
    };
    let ids = || app.tenant().views().unwrap().ids().unwrap();
    let design = r#"{ "columns": [{ "name": "title", "sorting": "ascending" }], "filter": null }"#;
    assert_eq!((rows("a", design), rows("b", design), ids().len()), (3, 1, 2));
    // However it is written, it is the same.
    let again = r#"{ "filter": null, "columns": [{ "sorting": "ascending", "name": "title" }] }"#;
    assert_eq!((rows("a", again), ids().len()), (3, 2));
    // Of many that are asked for only once, the last ones stay.
    let other = |n: usize| json!({ "columns": [{ "name": "title" }, { "name": format!("other{n}") }] }).to_string();
    let first = ids();
    for n in 0..60 {
        assert_eq!(rows("a", &other(n)), 3);
    }
    let now = ids();
    assert!(now.len() == 50 && !first.iter().any(|id| now.contains(id)), "{}", now.len());
    assert_eq!((rows("a", design), ids().len()), (3, 50));
}

#[test]
fn drafts() {
    const NO_DOCS: Option<&[&str]> = None;
    let dir = Dir::new("app-drafts");
    let app = App::create(&dir.0, "Team", "cn=Anna/o=Team", "pw").unwrap();
    let json = |s: String| -> Value { serde_json::from_str(&s).unwrap() };
    let film = app.create_doc("films", r#"{ "title": "Alien", "year": 1979, "by": "scott" }"#).unwrap();
    let gone = app.create_doc("films", r#"{ "title": "Cats" }"#).unwrap();
    app.create_doc("people", r#"{ "key": "scott", "name": "Ridley Scott" }"#).unwrap();
    let draft = app.create_draft(Some("Clean up")).unwrap();
    let films = format!("draft:{draft}/films");
    let heard = Arc::new(AtomicUsize::new(0));
    let hears = |db: &str| {
        let heard = heard.clone();
        app.watch_query(db, "{}", move || _ = heard.fetch_add(1, Ordering::Relaxed)).unwrap()
    };
    let titles = |db: &str| -> Vec<String> {
        let found = json(app.query(db, r#"{ "sortBy": [{ "field": "title" }] }"#).unwrap());
        found["rows"].as_array().unwrap().iter().map(|r| r["fields"]["title"].as_str().unwrap().into()).collect()
    };
    let watch = hears(&films);
    app.update_doc(&films, &film, r#"{ "title": "Aliens", "year": null }"#).unwrap();
    assert!(heard.swap(0, Ordering::Relaxed) > 0);
    app.delete_doc(&films, &gone).unwrap();
    let new = app.create_doc(&films, r#"{ "title": "Dune" }"#).unwrap();
    app.add_file(&films, &new, "a.txt", "text/plain", b"sand").unwrap();
    assert_eq!((titles(&films), titles("films")), (vec!["Aliens".to_string(), "Dune".into()], vec!["Alien".to_string(), "Cats".into()]));
    // What changes in the live one is there, too, and is told.
    heard.store(0, Ordering::Relaxed);
    app.create_doc("films", r#"{ "title": "Brazil" }"#).unwrap();
    assert!(heard.load(Ordering::Relaxed) > 0 && titles(&films) == ["Aliens", "Brazil", "Dune"]);
    drop(watch);
    // Its changes, and those of the live one, from some place on.
    let since = |db: &str, after: Option<&str>, limit| json(app.changes_since(db, after, limit).unwrap());
    let all = since(&films, None, 10);
    assert!(all["docs"].as_array().unwrap().len() == 4 && all["more"] == false, "{all}");
    let next = all["next"].as_str().unwrap();
    app.update_doc(&films, &new, r#"{ "year": 2021 }"#).unwrap();
    let one = since(&films, Some(next), 10);
    assert!(one["docs"].as_array().unwrap().len() == 1 && one["docs"][0]["fields"]["year"] == 2021, "{one}");
    // Names in a query and in a view are those of the draft.
    app.create_doc(&format!("draft:{draft}/people"), r#"{ "key": "villeneuve", "name": "Denis Villeneuve" }"#).unwrap();
    app.update_doc(&films, &new, r#"{ "by": "villeneuve" }"#).unwrap();
    let by = json!({ "db": "people", "cardinality": "one", "filter":
        { "kind": "operation", "op": "eq", "args": [{ "kind": "field", "path": "key" }, { "kind": "parent", "path": "by" }] } });
    let joined = json(app.query(&films, &json!({ "include": { "by": by }, "sortBy": [{ "field": "title" }] }).to_string()).unwrap());
    let names = [0, 2].map(|n| joined["rows"][n]["includes"]["by"]["fields"]["name"].clone());
    assert_eq!(names, [json!("Ridley Scott"), json!("Denis Villeneuve")], "{joined}");
    let design = r#"{ "columns": [{ "name": "title", "sorting": "ascending" }], "sources": [{ "db": "films", "origin": "f" }] }"#;
    let rows = |db: &str| json(app.view(db, design, "{}").unwrap())["rows"].as_array().unwrap().len();
    assert_eq!((rows(&films), rows("films"), rows(&films)), (3, 3, 3));

    let all = json(app.drafts().unwrap());
    assert!(all[0]["id"] == draft.as_str() && all[0]["label"] == "Clean up" && all[0]["databases"].as_array().unwrap().len() == 2);
    let changes = json(app.draft_changes(&draft, Some("films")).unwrap());
    let c = &changes[0];
    assert!(
        c["dbId"] == "films" && c["created"] == 1 && c["changed"] == 1 && c["deleted"] == 1 && c["docs"][0]["docId"] == film.as_str(),
        "{c}"
    );
    let diff = json(app.draft_diff(&draft, "films", &film).unwrap());
    let fields = json!([{ "field": "title", "kind": "changed", "before": "Alien", "after": "Aliens" }, { "field": "year", "kind": "removed", "before": 1979 }]);
    assert!(diff["kind"] == "changed" && diff["fields"] == fields, "{diff}");
    // Nothing of it is ever synced under its own name.
    assert!(app.sync(&[&films]).is_err());

    let done = json(app.commit_draft(&draft, Some("films"), Some(&[&film])).unwrap());
    assert!(done["finished"] == false && done["databases"][0]["docIds"] == json!([film]), "{done}");
    assert_eq!(titles("films"), ["Aliens", "Brazil", "Cats"]);
    app.discard_draft(&draft, Some("films"), Some(&[&gone])).unwrap();
    let done = json(app.commit_draft(&draft, None, NO_DOCS).unwrap());
    assert!(done["finished"] == true && titles("films") == ["Aliens", "Brazil", "Cats", "Dune"]);
    assert_eq!(app.drafts().unwrap(), "[]");
    assert!(app.query(&films, "{}").unwrap_err().to_string().contains("has ended"));
    let other = app.create_draft(None).unwrap();
    app.create_doc(&format!("draft:{other}/films"), "{}").unwrap();
    app.discard_draft(&other, None, NO_DOCS).unwrap();
    assert!(app.drafts().unwrap() == "[]" && titles("films").len() == 4 && app.commit_draft(&other, None, NO_DOCS).is_err());
}

#[test]
fn near_vectors() {
    let dir = Dir::new("app-near");
    let app = App::create(&dir.0, "Team", "cn=Anna/o=Team", "pw").unwrap();
    let list = json!([0.0, 1.0, 0.1]);
    let bytes = |v: [f32; 3]| mindoodb_core::value::bytes(&v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>());
    let add = |title: &str, year: u32, v: Value| {
        app.create_doc("films", &json!({ "title": title, "year": year, "meaning": v }).to_string()).unwrap()
    };
    let cat = add("Cat film", 1990, bytes([2.0, 0.0, 0.2]));
    add("Dog film", 2000, bytes([1.0, 0.8, 0.0]));
    add("Car film", 2010, list);
    add("No vector", 2010, json!("text"));
    add("Another size", 2010, json!([1.0, 0.0]));
    let ask = |more: Value| {
        let mut q = json!({ "near": { "field": "meaning", "vector": [1.0, 0.0, 0.0], "limit": 2 }, "fields": ["title"] });
        q.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let found: Result<Value, _> = app.query("films", &q.to_string()).map(|s| serde_json::from_str(&s).unwrap());
        found.map(|f| {
            f["rows"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| (r["fields"]["title"].as_str().unwrap().to_string(), r["nearness"].as_f64().unwrap()))
                .collect::<Vec<_>>()
        })
    };
    let names = |more: Value| ask(more).unwrap().into_iter().map(|r| r.0).collect::<Vec<_>>();
    assert!(ask(json!({})).unwrap_err().to_string().contains("vectors"));
    app.set_search("films", r#"{ "vectors": ["meaning"] }"#).unwrap();
    let best = ask(json!({})).unwrap();
    assert!(
        best[0].0 == "Cat film" && best[1].0 == "Dog film" && (best[0].1 - 0.995).abs() < 0.01 && (best[1].1 - 0.78).abs() < 0.01,
        "{best:?}"
    );
    // Words were not asked for.
    assert!(app.search("films", "cat", 5).is_err());
    let after = |year: u32| json!({ "kind": "operation", "op": "gt", "args": [{ "kind": "field", "path": "year" }, { "kind": "literal", "value": year }] });
    assert_eq!(names(json!({ "filter": after(1995) })), ["Dog film", "Car film"]);
    app.set_search("films", r#"{ "include": ["title"], "vectors": ["meaning"] }"#).unwrap();
    assert_eq!(names(json!({ "text": { "query": "film" }, "sortBy": [{ "field": "title" }] })), ["Cat film", "Dog film"]);
    assert_eq!(names(json!({ "text": { "query": "car" } })), ["Car film"]);
    app.update_doc("films", &cat, &json!({ "meaning": bytes([0.0, 0.0, 1.0]) }).to_string()).unwrap();
    assert_eq!(names(json!({})), ["Dog film", "Car film"]);
    app.delete_doc("films", &cat).unwrap();
    assert!(names(json!({ "near": { "field": "meaning", "vector": [0.0, 0.0, 1.0] } })) == ["Car film", "Dog film"]);
    assert!(ask(json!({ "near": { "field": "meaning", "vector": [] } })).is_err());
}

#[test]
fn places_and_fields() {
    let dir = Dir::new("app-places");
    let app = App::create(&dir.0, "Team", "cn=Anna/o=Team", "pw").unwrap();
    let mine = json!({ "title": "Gate", "lat": 52.5163, "lng": 13.3777, "address": { "city": "Berlin" } });
    app.create_doc("sites", &mine.to_string()).unwrap();
    app.create_doc("sites", &json!({ "title": "Tower", "lat": 52.5208, "lng": 13.4094 }).to_string()).unwrap();
    let ask = |q: Value| app.query("sites", &q.to_string()).map(|s| serde_json::from_str::<Value>(&s).unwrap()["rows"].clone());
    let near = json!({ "geo": { "around": { "lat": 52.52, "lng": 13.405 } }, "fields": ["title"] });
    let rows = ask(near.clone()).unwrap();
    assert!(rows[0]["fields"]["title"] == "Tower" && (rows[0]["distance"].as_f64().unwrap() - 311.0).abs() < 5.0, "{rows}");
    let in_berlin = || ask(json!({ "filter": r#"v.eq(v.field("address.city"), "Berlin")"# }));
    assert!(in_berlin().unwrap_err().to_string().contains("address.city"));
    // What the database says for everyone stays.
    let setup = json!({ "include": ["address.street"] });
    let everyone = mindoodb_core::summary::SummaryConfig::from_json(&setup).unwrap();
    app.tenant().open_db("sites").unwrap().set_summary_setup(Some(&everyone)).unwrap();
    app.set_fields("sites", r#"{ "include": ["address.city"], "indexes": [["lat", "lng"]] }"#).unwrap();
    assert_eq!(in_berlin().unwrap().as_array().unwrap().len(), 1);
    assert!(ask(json!({ "sortBy": [{ "field": "address.street" }] })).is_ok() && ask(near).unwrap() == rows);
    assert!(app.set_fields("sites", "[").is_err());
}

#[test]
fn changes_since() {
    let dir = Dir::new("app-since");
    let app = App::create(&dir.0, "Team", "cn=Anna/o=Team", "pw").unwrap();
    let ids: Vec<String> = (0..25).map(|n| app.create_doc("films", &json!({ "n": n }).to_string()).unwrap()).collect();
    // The first one changes again and again, so it comes last and only once.
    for n in 0..12 {
        app.update_doc("films", &ids[0], &json!({ "n": n }).to_string()).unwrap();
    }
    app.delete_doc("films", &ids[1]).unwrap();
    let all = |mut after: Option<String>| {
        let (mut out, mut parts) = (vec![], 0);
        loop {
            let part: Value = serde_json::from_str(&app.changes_since("films", after.as_deref(), 5).unwrap()).unwrap();
            let docs = part["docs"].as_array().unwrap();
            assert!(docs.len() <= 5 && (!docs.is_empty() || part["more"] == false));
            out.extend(docs.iter().cloned());
            parts += 1;
            after = part["next"].as_str().map(Into::into);
            if part["more"] == false {
                return (out, after, parts);
            }
        }
    };
    let (docs, next, parts) = all(None);
    let found: Vec<&str> = docs.iter().map(|d| d["docId"].as_str().unwrap()).collect();
    let expected: Vec<&String> = ids[2..].iter().chain([&ids[0], &ids[1]]).collect();
    assert!(found == expected && parts > 4, "{found:?}");
    assert!(docs[23]["fields"]["n"] == 11 && docs[24]["deleted"] == true && docs[24].get("fields").is_none());
    assert!(all(next.clone()).0.is_empty() && all(next.clone()).1 == next);
    app.update_doc("films", &ids[5], r#"{ "n": 0 }"#).unwrap();
    let (docs, ..) = all(next);
    assert!(docs.len() == 1 && docs[0]["docId"] == ids[5].as_str() && docs[0]["at"].as_i64().unwrap() > 0);
    assert!(app.changes_since("films", Some("yesterday"), 5).is_err());
}

#[test]
fn another_password() {
    let dir = Dir::new("app-password");
    let at = dir.0.join("one");
    let anna = App::create(&at, "Our team", "Anna/Team", "first").unwrap();
    anna.create_doc("notes", &json!({ "title": "Milk" }).to_string()).unwrap();
    let file = |name: &str| at.join(name);
    let (account, bag) = (std::fs::read(file("account.json")).unwrap(), std::fs::read(file("keys.bag")).unwrap());

    assert!(anna.change_password("wrong", "second").is_err());
    assert!(anna.change_password("first", "").is_err());
    assert_eq!(std::fs::read(file("account.json")).unwrap(), account);
    // Somebody else has it open, too.
    let twin = App::open(&at, "first").unwrap();
    anna.change_password("first", "second").unwrap();
    assert!(twin.change_password("first", "third").is_err());
    assert!(twin.set_server(Some("http://127.0.0.1:1")).is_err());
    drop(twin);

    // It goes on, also with what is saved later.
    let tenant = anna.tenant().id().to_string();
    anna.create_doc("notes", &json!({ "title": "Bread" }).to_string()).unwrap();
    anna.set_server(Some("http://127.0.0.1:1")).unwrap();
    anna.tenant().keys().create(&tenant, "later", None).unwrap();
    anna.pause().unwrap();
    drop(anna);
    assert!(App::open(&at, "first").is_err());
    let anna = App::open(&at, "second").unwrap();
    assert_eq!(titles(&anna), ["Bread", "Milk"]);
    assert_eq!(anna.server().as_deref(), Some("http://127.0.0.1:1"));
    assert!(anna.admin().is_some());
    assert!(anna.tenant().keys().get(&tenant, "later").is_some());
    drop(anna);

    // Interrupted before the account had the new password …
    let (new_account, new_bag) = (std::fs::read(file("account.json")).unwrap(), std::fs::read(file("keys.bag")).unwrap());
    let put = |account: &[u8]| {
        for (name, bytes) in [("account.json", account), ("keys.bag", &bag), ("keys.next", &new_bag)] {
            std::fs::write(file(name), bytes).unwrap();
        }
    };
    put(&account);
    assert_eq!(titles(&App::open(&at, "first").unwrap()), ["Bread", "Milk"]);
    assert!(!file("keys.next").exists());
    // … and after it.
    put(&new_account);
    assert!(App::open(&at, "first").is_err());
    assert!(file("keys.next").exists());
    assert_eq!(titles(&App::open(&at, "second").unwrap()), ["Bread", "Milk"]);
    assert!(!file("keys.next").exists());
    assert_eq!(std::fs::read(file("keys.bag")).unwrap(), new_bag);
}

/// An app that has the keys itself, and moves the directories itself.
#[test]
fn keys_from_outside() {
    use mindoodb_core::app::{Part, With};
    use mindoodb_core::crypto::{b64, unlock_key};
    let dir = Dir::new("host");
    let [srv, one, two] = ["server", "one", "two"].map(|n| dir.0.join(n));
    let boss = PrivateUserId::create("cn=boss", "boss-pass").unwrap();
    let (url, _running) = serve(&srv, &boss);
    let anna = App::create(&one, "Our team", "cn=anna/o=team", "pw").unwrap();
    anna.set_server(Some(&url)).unwrap();
    let as_boss = ServerAdmin::new(&url, &boss.unlock("boss-pass").unwrap());
    let admin = PrivateUserId { username: "cn=admin/o=team".into(), ..anna.admin_user().unwrap() }.to_public();
    anna.tenant().publish_to_server(&as_boss, &admin, anna.admin().as_deref()).unwrap();
    let note = anna.create_doc("notes", &json!({ "title": "Milk" }).to_string()).unwrap();
    anna.sync(&[]).unwrap();

    let account: Value = serde_json::from_slice(&std::fs::read(one.join("account.json")).unwrap()).unwrap();
    let user: PrivateUserId = serde_json::from_value(account["user"].clone()).unwrap();
    let open = |pair: &mindoodb_core::user::KeyPair, purpose| json!({ "publicKey": pair.public_key, "private": b64(&unlock_key(&pair.private_key, "pw", purpose).unwrap()) });
    let given = json!({
        "tenant": anna.tenant().id(), "adminKey": anna.tenant().root_admin(), "username": user.username,
        "signing": open(&user.user_signing_key_pair, "signing"), "encryption": open(&user.user_encryption_key_pair, "encryption"),
        "userKey": open(user.user_key_pair.as_ref().unwrap(), "userkey"), "keys": anna.keys_since(0)["keys"],
    });
    let app = App::open_with(&two, &given.to_string()).unwrap();
    let fetch = |app: &App, db: &str| {
        for db in ["directory", "userdirectory"] {
            let (there, here) = (anna.entry_ids(db, false).unwrap(), app.entry_ids(db, false).unwrap());
            let new: Vec<_> = there.into_iter().filter(|id| !here.contains(id)).collect();
            assert_eq!(app.take_entries(db, false, &anna.entries(db, false, &new).unwrap()).unwrap(), 0);
        }
        let of = |files, sending| Part { files, sending };
        let done = app
            .sync_part(app.start_sync_of(With::Server(&url), db, of(false, false), of(false, true)).unwrap(), &|_| (), &|| false)
            .unwrap();
        done.unwrap_or_else(|_| panic!("it stopped"))
    };
    assert_eq!(fetch(&app, "notes").received, 1);
    assert_eq!(titles(&app), ["Milk"]);
    let id = app.create_doc_with("notes", &json!({ "idPrefix": "note", "initialValues": { "title": "Tea" } }).to_string()).unwrap();
    assert!(id.starts_with("note_"));
    let state = app.doc_state("notes", &id).unwrap().unwrap();
    assert_eq!((&state["data"]["title"], &state["deleted"], &state["isAwaitingWitness"]), (&json!("Tea"), &json!(false), &json!(true)));
    app.delete_doc("notes", &note).unwrap();
    let done = fetch(&app, "notes");
    assert!(done.sent > 0 && done.refused == 0, "{done:?}");
    assert_eq!(app.doc_state("notes", &id).unwrap().unwrap()["isWitnessed"], true);
    anna.sync(&[]).unwrap();
    assert_eq!(titles(&anna), ["Tea"]);
    assert_eq!((app.doc_ids("notes", false).unwrap(), app.doc_ids("notes", true).unwrap()), (vec![id], vec![note.clone()]));
    assert_eq!(app.doc_state("notes", &note).unwrap().unwrap()["deleted"], true);
    // The summary knows them, too, except for its own setup document, which counts as well.
    let db = app.tenant().open_db("notes").unwrap();
    db.set_summary_setup(Some(&Default::default())).unwrap();
    let more = app.create_doc("notes", r#"{"title":"Rice"}"#).unwrap();
    app.query("notes", "{}").unwrap();
    let all = app.doc_ids("notes", false).unwrap();
    assert!(all.len() == 3 && all.contains(&more) && all == db.doc_ids(&[]).unwrap(), "{all:?}");
    app.delete_doc("notes", &more).unwrap();
    assert_eq!(app.doc_ids("notes", false).unwrap(), all.into_iter().filter(|i| *i != more).collect::<Vec<_>>());
    assert!(app.doc_state("notes", "nothing").unwrap().is_none());
    let past = app.revisions("notes", &note, 0, 9).unwrap();
    let past = past.as_array().unwrap();
    assert!(past.len() > 1 && past[0]["state"]["deleted"] == false && past.last().unwrap()["state"]["deleted"] == true, "{past:?}");
    assert_eq!(app.revisions("notes", &note, 1, 1).unwrap(), json!([past[1]]));
    let first = past[0]["createdAt"].as_i64().unwrap();
    assert_eq!(app.doc_state_at("notes", &note, first).unwrap().unwrap()["data"], past[0]["state"]["data"]);
    assert!(app.doc_state_at("notes", &note, first - 1).unwrap().is_none());
    let created = app.created("notes").unwrap();
    assert!(created.as_array().unwrap().iter().any(|d| d["docId"] == note.as_str() && d["createdAt"] == first && d["isDeleted"] == true));
    assert_eq!(app.unreadable("notes").unwrap(), json!([]));
    assert_eq!(app.may("notes", "create", None, Some(r#"{"title":"Rice"}"#)).unwrap()["allowed"], true);

    // Keys go both ways, and nothing of the account is on the disk.
    anna.tenant().keys().create(anna.tenant().id(), "secret", None).unwrap();
    let new: Vec<Value> = anna.keys_since(0)["keys"].as_array().unwrap().iter().filter(|k| k["id"] == "secret").cloned().collect();
    let before = app.keys_since(0)["cursor"].as_u64().unwrap();
    app.take_keys(&json!(new).to_string()).unwrap();
    assert_eq!(app.keys_since(before)["keys"], json!(new));
    assert!(!App::is_in(&two) && app.change_password("pw", "other").is_err());
    drop(app);
    assert_eq!(titles(&App::open_with(&two, &given.to_string()).unwrap()), ["Tea"]);
}

/// Who is in the tenant and what they may do, with nothing but what the packages have.
#[test]
fn administration() {
    use mindoodb_core::app::{Access, AccessRule, Member, Operation};
    let dir = Dir::new("app-admin");
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve(&dir.0.join("server"), &boss);
    let anna = App::create(&dir.0.join("one"), "Our team", "Anna Smith/Acme", "pass").unwrap();
    anna.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    let link = anna.invite(None, 7, None).unwrap();
    let enter = |at: &str, name: &str| {
        let at = dir.0.join(at);
        App::ask_to_join(&at, &link, name, "pass", "Phone").unwrap();
        anna.admit_everyone().unwrap();
        App::enter(&at, "pass", None).unwrap().unwrap()
    };
    let (ben, eve) = (enter("two", "Ben/Sales/Acme"), enter("three", "Eve/Acme"));
    let everybody = |a: &App| a.members().unwrap();
    let find = |a: &App, name: &str| -> Member { everybody(a).into_iter().find(|p| p.name == name).unwrap() };
    let names: Vec<String> = everybody(&anna).into_iter().map(|p| p.name).collect();
    assert_eq!(
        names,
        ["cn=anna smith/o=acme", "cn=ben/ou=sales/o=acme", "cn=eve/o=acme"]
            .map(|n| { names.iter().find(|m| m.to_lowercase() == n).unwrap().clone() })
    );
    let [anna_name, ben_name, eve_name] = [&names[0], &names[1], &names[2]];
    let me = find(&anna, anna_name);
    assert!(me.is_me && me.devices.len() == 1 && me.devices[0].is_this && !me.devices[0].is_removed);
    let both = || {
        for a in [&anna, &ben, &eve, &anna, &ben, &eve] {
            a.sync(&["notes"]).unwrap();
        }
    };

    // Groups. A group can have groups and whole levels.
    anna.add_to_group("Editors", &["Ben/Sales/Acme"]).unwrap();
    anna.add_to_group("Staff", &["editors", "*/Sales/Acme"]).unwrap();
    assert!(anna.add_to_group("A/B", &[]).is_err() && anna.add_to_group("Staff", &["Nobody"]).is_err());
    both();
    assert_eq!(find(&ben, ben_name).groups, ["editors"]);
    assert_eq!(
        ben.groups().unwrap().iter().map(|g| (g.name.as_str(), g.members.len())).collect::<Vec<_>>(),
        [("editors", 1), ("staff", 2)]
    );
    for refused in [ben.add_to_group("Editors", &["Eve/Acme"]), ben.remove_member("Eve/Acme", None, false), ben.set_access(None, None)] {
        assert!(refused.unwrap_err().to_string().contains("administrator"));
    }

    // Without limits everybody may do everything.
    let note = ben.create_doc("notes", &json!({ "title": "Ben's", "open": true }).to_string()).unwrap();
    both();
    let may = |a: &App, what, id: Option<&str>, fields: Option<Value>| {
        a.can(what, "notes", id, fields.and_then(|f| f.as_object().cloned())).unwrap().allowed
    };
    assert_eq!((anna.access(None).unwrap(), anna.access(Some("notes")).unwrap(), anna.rules().unwrap().len()), (None, None, 0));
    assert!(may(&eve, Operation::Change, Some(&note), None));

    // A rule can be made before there are limits.
    let rule = |operation, allow| AccessRule {
        id: String::new(),
        operation,
        database: "notes".into(),
        allow,
        people: vec![],
        groups: vec![],
        everyone: false,
        admins: false,
        author: false,
        conditions: None,
        description: None,
        max_recipients: None,
        id_prefixes: None,
    };
    assert!(anna.set_rule(&rule(Operation::Delete, false)).is_err());
    let id = anna.set_rule(&AccessRule { people: vec!["Eve/Acme".into()], ..rule(Operation::Delete, false) }).unwrap();
    let open = Access { create: true, change: true, delete: true, undelete: true, read: true, read_others: true };
    both();
    assert!(anna.access(None).unwrap().is_none() && may(&eve, Operation::Delete, Some(&note), None));
    anna.set_access(None, Some(&open)).unwrap();
    assert_eq!(anna.access(None).unwrap(), Some(open));
    both();
    assert!(!may(&eve, Operation::Delete, Some(&note), None) && !may(&eve, Operation::Delete, None, None));
    assert!(may(&ben, Operation::Delete, Some(&note), None) && may(&eve, Operation::Change, Some(&note), None));
    assert!(eve.delete_doc("notes", &note).is_err());
    let stored = anna.rules().unwrap();
    assert_eq!((stored[0].id.as_str(), &stored[0].people[..], stored[0].allow), (id.as_str(), &[eve_name.clone()][..], false));
    assert_eq!(ben.rules().unwrap(), stored);
    // What was read can be written again.
    assert_eq!(anna.set_rule(&stored[0]).unwrap(), id);
    assert_eq!(anna.rules().unwrap(), stored);
    anna.delete_rule(&id).unwrap();
    assert!(anna.rules().unwrap().is_empty());

    // Only editors change notes, and others only while they are open. The author always.
    anna.set_access(Some("notes"), Some(&Access { change: false, ..open })).unwrap();
    anna.set_rule(&AccessRule { groups: vec!["Editors".into()], ..rule(Operation::Change, true) }).unwrap();
    anna.set_rule(&AccessRule { author: true, ..rule(Operation::Change, true) }).unwrap();
    let conditions = Some(json!([{ "key": "open", "op": "equals", "value": true }]));
    anna.set_rule(&AccessRule { everyone: true, conditions: conditions.clone(), ..rule(Operation::Change, true) }).unwrap();
    assert!(!anna.access(Some("notes")).unwrap().unwrap().change && anna.access(None).unwrap() == Some(open));
    both();
    assert!(may(&eve, Operation::Change, Some(&note), Some(json!({ "title": "x" }))) && !may(&eve, Operation::Change, None, None));
    ben.update_doc("notes", &note, &json!({ "open": false }).to_string()).unwrap();
    both();
    assert!(!may(&eve, Operation::Change, Some(&note), None) && may(&ben, Operation::Change, Some(&note), None));
    assert!(eve.update_doc("notes", &note, &json!({ "title": "x" }).to_string()).is_err());
    anna.set_access(Some("notes"), None).unwrap();
    assert_eq!(anna.access(Some("notes")).unwrap(), Some(open));

    // People only see their own.
    anna.set_access(Some("notes"), Some(&Access { read_others: false, ..open })).unwrap();
    both();
    assert!(!may(&eve, Operation::ReadOthers, None, None) && may(&eve, Operation::Read, None, None));
    // Nothing but reading. The administrator still administers, and people their own devices.
    let closed = Access { create: false, change: false, delete: false, undelete: false, ..open };
    anna.set_access(None, Some(&closed)).unwrap();
    both();
    assert_eq!((anna.access(None).unwrap(), anna.access(Some("directory")).unwrap()), (Some(closed), Some(open)));
    assert!(!eve.can(Operation::Create, "films", None, None).unwrap().allowed);
    anna.add_to_group("Late", &["Eve/Acme"]).unwrap();
    anna.delete_group("Late").unwrap();
    assert_eq!(anna.sync(&[]).unwrap().refused, 0);
    // None at all.
    anna.set_access(None, None).unwrap();
    assert_eq!(anna.access(None).unwrap(), None);

    // Somebody leaves, and the device deletes what it has.
    let [phone] = &find(&anna, eve_name).devices[..] else { panic!() };
    assert_eq!((phone.label.as_str(), phone.is_removed, phone.shall_wipe), ("Phone", false, false));
    assert!(anna.remove_member("Eve/Acme", Some("other"), false).is_err() && anna.remove_member("Nobody/Acme", None, false).is_err());
    assert!(anna.remove_member(anna_name, None, false).is_err());
    anna.remove_member("Eve/Acme", Some(&phone.id), true).unwrap();
    let gone = || find(&anna, eve_name).devices.iter().map(|d| (d.is_removed, d.shall_wipe)).collect::<Vec<_>>();
    assert_eq!(gone(), [(true, true)]);
    anna.cancel_wipe("Eve/Acme", None).unwrap();
    assert_eq!(gone(), [(true, false)]);
    // Decided later, for a device that is out already.
    anna.remove_member("Eve/Acme", None, true).unwrap();
    assert_eq!(gone(), [(true, true)]);
    anna.sync(&[]).unwrap();
    let e = eve.sync(&[]).unwrap_err();
    assert!(e.is::<mindoodb_core::app::Wiped>(), "{e:#}");
    ben.sync(&[]).unwrap();
    anna.remove_from_group("editors", &["Ben/Sales/Acme"]).unwrap();
    anna.delete_group("Staff").unwrap();
    assert_eq!(anna.groups().unwrap().iter().map(|g| (g.name.as_str(), g.members.len())).collect::<Vec<_>>(), [("editors", 0)]);

    // As programs in other languages ask.
    let ask = |request: Value| anna.manage(&request.to_string()).map(|a| serde_json::from_str::<Value>(&a).unwrap());
    assert_eq!(ask(json!({ "do": "groups" })).unwrap(), json!([{ "name": "editors", "members": [] }]));
    assert_eq!(ask(json!({ "do": "access" })).unwrap(), json!(null));
    let id =
        ask(json!({ "do": "setRule", "rule": { "operation": "readOthers", "database": "*", "allow": true, "admins": true } })).unwrap();
    let rules = ask(json!({ "do": "rules" })).unwrap();
    let rule = rules.as_array().unwrap().iter().find(|r| r["id"] == id).unwrap();
    assert!(rule["operation"] == "readOthers" && rule["admins"] == true && rule.get("conditions").is_none(), "{rule}");
    ask(json!({ "do": "setRule", "rule": rule })).unwrap();
    assert_eq!(ask(json!({ "do": "can", "operation": "create", "database": "notes", "fields": {} })).unwrap(), json!(true));
    assert_eq!(ask(json!({ "do": "members" })).unwrap()[2]["devices"][0]["shallWipe"], true);
    assert!(ask(json!({ "do": "nothing" })).is_err() && ask(json!({ "do": "removeMember", "name": "Ben/Sales/Acme" })).is_err());
}

/// Marks, the history index and the entries, on two devices.
#[test]
fn agents_and_history() {
    let dir = Dir::new("app-agents");
    let ([anna, ben], _, _running) = team(&dir, [Arc::new(Loopback::default()), Arc::new(Loopback::default())]);
    let ask =
        |app: &App, db: &str, request: Value| -> Value { serde_json::from_str(&app.documents(db, &request.to_string()).unwrap()).unwrap() };
    let agent =
        |run: &str| format!("agent:{}/", json!({ "kind": "agent", "via": "mcp", "app": "crm", "tool": "a/b", "model": "m", "runId": run }));
    let bot = agent("run-1") + "notes";
    ask(&anna, "notes", json!({ "do": "setHistorySetup", "setup": { "fields": ["state"], "timeBasis": "author" } }));
    let setup = ask(&anna, &bot, json!({ "do": "historySetup" }));
    assert!(setup["enabled"] == true && setup["fields"] == json!(["state"]) && setup["timeBasis"] == "author", "{setup}");

    let id = ask(&anna, &bot, json!({ "do": "create", "fields": { "state": "new" }, "idPrefix": "task" })).as_str().unwrap().to_string();
    assert!(id.starts_with("task_"), "{id}");
    let bad = json!({ "do": "create", "fields": {}, "idPrefix": "No good" }).to_string();
    assert!(anna.documents("notes", &bad).is_err());
    // Two changes in the same millisecond are one version.
    let wait = || std::thread::sleep(std::time::Duration::from_millis(3));
    wait();
    anna.update_doc("notes", &id, r#"{ "state": "open" }"#).unwrap();
    wait();
    let steps = json!([{ "do": "set", "field": "state", "value": "done" }]).to_string();
    anna.edit_doc(&bot, &id, &steps, None).unwrap();
    anna.add_file(&bot, &id, "a.txt", "text/plain", b"words").unwrap();
    wait();
    anna.delete_doc(&bot, &id).unwrap();
    wait();
    anna.undelete_doc(&bot, &id).unwrap();
    wait();
    // In a draft, whichever name comes first.
    let draft = anna.create_draft(None).unwrap();
    anna.update_doc(&format!("{}draft:{draft}/notes", agent("run-2")), &id, r#"{ "state": "sold" }"#).unwrap();
    anna.update_doc(&format!("draft:{draft}/{}notes", agent("run-3")), &id, r#"{ "title": "Car" }"#).unwrap();
    anna.commit_draft(&draft, None, None::<&[&str]>).unwrap();
    let changes: Value = serde_json::from_str(&anna.history("notes", &id, 0, 50).unwrap()).unwrap();
    let runs: Vec<_> = changes["changes"].as_array().unwrap().iter().map(|c| c["attribution"]["runId"].as_str().unwrap_or("-")).collect();
    assert_eq!(runs, ["run-1", "-", "run-1", "run-1", "run-1", "run-1", "run-2", "run-3"], "{changes}");
    let last = changes["changes"][6]["id"].as_str().unwrap();
    anna.restore_doc(&(agent("run-4") + "notes"), &id, last).unwrap();
    // Reading does not depend on who reads, and neither do the rules.
    let design = r#"{ "columns": [{ "name": "state", "sorting": "ascending" }] }"#;
    assert_eq!(anna.view(&bot, design, "{}").unwrap(), anna.view("notes", design, "{}").unwrap());
    assert_eq!(anna.query(&bot, "{}").unwrap(), anna.query("notes", "{}").unwrap());
    let past = format!("past:{}/{bot}", mindoodb_core::now_ms() + 1);
    assert!(anna.doc(&past, &id).unwrap().is_some() && anna.update_doc(&past, &id, "{}").is_err());
    let before = anna.doc_ids("notes", false).unwrap();
    for bad in [r#"agent:{"kind":"agent"}/notes"#, r#"agent:{"kind":"robot","via":"x"}/notes"#, "agent:notes"] {
        assert!(anna.create_doc(bad, "{}").is_err(), "{bad}");
    }
    assert_eq!(anna.doc_ids("notes", false).unwrap(), before);

    let sync = |all: &[&App]| all.iter().for_each(|app| _ = app.sync(&["notes"]).unwrap());
    sync(&[&anna, &ben, &anna]);
    ben.update_doc("notes", &id, r#"{ "state": "paid" }"#).unwrap();
    sync(&[&ben, &anna]);
    let end = mindoodb_core::now_ms() + 1000;
    for app in [&anna, &ben] {
        let ask = |request: Value| ask(app, "notes", request);
        let found = ask(json!({ "do": "queryHistory", "query": { "time": { "all": true }, "docId": id, "idPrefix": "task" } }));
        let rows = found["rows"].as_array().unwrap();
        let values: Vec<_> = rows.iter().map(|r| r["value"].as_str().unwrap()).collect();
        // It was deleted in between.
        assert_eq!(values, ["new", "open", "done", "done", "sold", "paid"], "{found}");
        assert!(rows[0]["by"] == "cn=Anna/o=Team" && rows[0]["agent"]["runId"] == "run-1", "{found}");
        assert!(rows[5]["by"] == "cn=Ben/o=Team" && rows[5]["agent"].is_null() && rows[5]["validTo"].is_null(), "{found}");
        let runs = ask(json!({ "do": "agentRuns", "query": {} }));
        let ids: Vec<_> = runs["runs"].as_array().unwrap().iter().map(|r| r["runId"].as_str().unwrap()).collect();
        assert!(ids.len() == 4 && ids.contains(&"run-3") && runs["runs"][0]["by"] == "cn=Anna/o=Team", "{runs}");
        let page = ask(json!({ "do": "agentRuns", "query": { "limit": 1, "via": "mcp", "app": "crm" } }));
        assert!(page["runs"].as_array().unwrap().len() == 1 && page["nextCursor"].is_string(), "{page}");
        let of_state = json!({ "field": "state", "range": [0, end] });
        let times = ask(json!({ "do": "durations", "query": of_state }));
        assert!(times["values"].as_array().unwrap().len() == 5, "{times}");
        let ways = ask(json!({ "do": "transitions", "query": of_state }));
        let way = |from: &str, to: &str| ways["transitions"].as_array().unwrap().iter().any(|t| t["from"] == from && t["to"] == to);
        assert!(way("new", "open") && way("sold", "paid") && !way("new", "paid"), "{ways}");
        let trend = ask(json!({ "do": "trend", "query": { "range": [end - 60_000, end], "bucket": "year", "groupBy": "state" } }));
        assert!(trend["points"].as_array().unwrap().iter().any(|p| p["key"] == "paid" && p["count"] == 1), "{trend}");
        let by = |group: &str| ask(json!({ "do": "changeStats", "query": { "range": [0, end], "groupBy": group } }))["stats"].clone();
        let people: Vec<_> = by("_author").as_array().unwrap().iter().map(|s| s["key"].clone()).collect();
        assert_eq!(people, ["cn=Anna/o=Team", "cn=Ben/o=Team"]);
        assert!(by("_agent").as_array().unwrap().len() == 2);
    }

    // The entries, page by page.
    let page = |since: Option<&str>, limit: usize| ask(&ben, "notes", json!({ "do": "scanEntries", "since": since, "limit": limit }));
    let (mut since, mut all) = (None::<String>, vec![]);
    loop {
        let p = page(since.as_deref(), 3);
        all.extend(p["entries"].as_array().unwrap().clone());
        since = p["next"].as_str().map(String::from);
        if p["more"] == false {
            break;
        }
    }
    let one = page(None, 1000);
    assert_eq!(json!(all), one["entries"]);
    let mine: Vec<_> = all.iter().filter(|e| e["docId"] == id.as_str()).collect();
    assert!(mine[0]["kind"] == "doc_create" && mine[0]["by"] == "cn=Anna/o=Team" && mine[0]["receivedAt"].is_i64(), "{}", mine[0]);
    assert!(mine[0]["author"].as_str().unwrap().contains("PUBLIC KEY") && mine[1]["dependsOn"][0] == mine[0]["id"]);
    let nothing = page(since.as_deref(), 10);
    assert!(nothing["entries"] == json!([]) && nothing["next"] == json!(since) && nothing["more"] == false, "{nothing}");
    ben.update_doc("notes", &id, r#"{ "state": "sent" }"#).unwrap();
    let new = page(since.as_deref(), 10);
    assert!(new["entries"].as_array().unwrap().len() == 1 && new["entries"][0]["receivedAt"].is_null(), "{new}");
    // Now the server has it, too.
    ben.sync(&["notes"]).unwrap();
    let again = page(new["next"].as_str(), 10);
    assert!(again["entries"][0]["id"] == new["entries"][0]["id"] && again["entries"][0]["receivedAt"].is_i64(), "{again}");
    let scan = json!({ "do": "scanEntries", "limit": 10 }).to_string();
    assert!(ben.documents(&past, &scan).unwrap_err().to_string().contains("past"));
    assert!(ben.documents("notes", r#"{ "do": "scanEntries", "since": "x", "limit": 1 }"#).is_err());

    // Off again, for everyone.
    ask(&anna, "notes", json!({ "do": "setHistorySetup", "setup": null }));
    assert!(ask(&anna, "notes", json!({ "do": "historySetup" })).is_null());
    assert!(anna.documents("notes", r#"{ "do": "agentRuns", "query": {} }"#).is_err());
}

/// Names as people write them, and what the other device sees.
#[test]
fn documents_for_some_people() {
    let dir = Dir::new("app-readers");
    let ([anna, ben], _, _running) = team(&dir, [Arc::new(Loopback::default()), Arc::new(Loopback::default())]);
    let ask =
        |app: &App, request: Value| -> Value { serde_json::from_str(&app.documents("notes", &request.to_string()).unwrap()).unwrap() };
    let id = ask(&anna, json!({ "do": "create", "fields": { "title": "Salaries" }, "readers": [] })).as_str().unwrap().to_string();
    let both = || [&anna, &ben].map(|app| app.sync(&["notes"]).unwrap());
    both();
    assert!(titles(&ben).is_empty());

    ask(&anna, json!({ "do": "addReaders", "id": id, "readers": ["Ben/Team"] }));
    both();
    assert_eq!(titles(&ben), ["Salaries"]);
    let names: Vec<_> = ask(&ben, json!({ "do": "readers", "id": id })).as_array().unwrap().iter().map(|r| r["id"].clone()).collect();
    assert_eq!(names.len(), 2, "{names:?}");

    ask(&anna, json!({ "do": "removeReaders", "id": id, "readers": ["Ben/Team"] }));
    anna.update_doc("notes", &id, r#"{ "title": "New salaries" }"#).unwrap();
    both();
    assert_eq!(titles(&anna), ["New salaries"]);
    assert!(!titles(&ben).contains(&"New salaries".into()));
}

/// Nobody has what this test needs before `sync` on both sides.
fn told(apps: &[&App]) {
    apps.iter().for_each(|a| assert_eq!(a.sync(&[]).unwrap().refused, 0));
}
fn add_device(app: &App, dir: &std::path::Path, name: &str, url: &str) -> App {
    let me = app.members().unwrap().into_iter().find(|m| m.is_me).unwrap().name;
    app.add_own_device(&App::request_to_join(dir, &me, "pass", name).unwrap()).unwrap();
    enter_soon(dir, "pass", Some(url))
}

/// Messages that nobody keeps.
#[test]
fn live_messages() {
    use mindoodb_core::app::LiveMessage;
    use std::sync::mpsc::{channel, Receiver};
    let dir = Dir::new("app-live");
    let ([anna, ben], _, running) = team(&dir, [Arc::new(Loopback::default()), Arc::new(Loopback::default())]);
    let hear = |app: &App, db: &str, key: Option<&str>| {
        let (tx, rx) = channel();
        (app.follow_live(db, key, move |m| _ = tx.send(m)).unwrap(), rx)
    };
    let next = |r: &Receiver<LiveMessage>| r.recv_timeout(std::time::Duration::from_secs(20)).unwrap();
    // Nobody hears it before they listen, so one says it until the other one does.
    let until_heard = |send: &dyn Fn(), r: &Receiver<LiveMessage>| loop {
        send();
        if let Ok(m) = r.recv_timeout(std::time::Duration::from_millis(300)) {
            return m;
        }
    };
    let (at_anna, annas) = hear(&anna, "chat", None);
    let (at_ben, bens) = hear(&ben, "chat", None);
    // Not only the core speaks to it.
    let hello = || _ = anna.documents("chat", r#"{ "do": "sendLive", "kind": "hello" }"#).unwrap();
    let m = until_heard(&hello, &bens);
    assert_eq!((m.from.as_str(), m.kind.as_str(), &m.data), ("cn=Anna/o=Team", "hello", &serde_json::Value::Null));
    let m = until_heard(&|| ben.send_live("chat", "hello", json!(1), None).unwrap(), &annas);
    assert_eq!((m.from.as_str(), &m.data), ("cn=Ben/o=Team", &json!(1)));
    // Those of one arrive in their order, and none of it at whoever sent it.
    while bens.try_recv().is_ok() {}
    for n in 0..5 {
        anna.send_live("chat", "typing", json!({ "room": n }), None).unwrap();
    }
    let rooms: Vec<_> =
        std::iter::repeat_with(|| next(&bens)).filter(|m| m.kind == "typing").take(5).map(|m| m.data["room"].clone()).collect();
    assert_eq!(rooms, [0, 1, 2, 3, 4].map(serde_json::Value::from));
    assert!(annas.try_iter().all(|m| m.from == "cn=Ben/o=Team"));
    // Only of this database, and only with this key.
    anna.send_live("other", "hello", json!(null), None).unwrap();
    assert!(anna.send_live("chat", "hello", json!(null), Some("secret")).is_err());
    assert!(anna.send_live("chat", "", json!(null), None).is_err() && anna.send_live("chat", "a", json!("x".repeat(8000)), None).is_err());
    anna.send_live("chat", "last", json!(null), None).unwrap();
    assert_eq!(next(&bens).kind, "last");
    // Nothing of it is a document.
    assert!(anna.databases().unwrap().iter().all(|d| d.name != "chat"));
    // For browsers, which listen themselves.
    let (url, token) = ben.live_address("chat", None).unwrap().unwrap();
    assert!(url.contains("&live=chat") && url.contains("&client=") && !token.is_empty());
    drop(at_ben);
    anna.send_live("chat", "gone", json!(null), None).unwrap();
    assert!(bens.recv().is_err());
    drop((at_anna, running));
    let alone = App::create(&dir.0.join("alone"), "Mine", "Eve/Team", "pass").unwrap();
    assert!(alone.follow_live("chat", None, |_| ()).is_err() && alone.send_live("chat", "a", json!(null), None).is_err());
}

/// The operator of a server often has a service beside it. It knows the administrator's key and asks the server about devices.
#[test]
fn a_service_beside_the_server() {
    use mindoodb_core::statement::{verify_statement, SEAL, SERVICE};
    let dir = Dir::new("app-service");
    let at = |n: &str| dir.0.join(n);
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve(&at("server"), &boss);
    let phone = App::create(&at("phone"), "Our team", "Anna/Team", "pass").unwrap();
    phone.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    let text = "PUT https://service.example.org/storage\n1798812345678";
    let sign =
        |a: &App| serde_json::from_str::<Value>(&a.manage(&json!({ "do": "signForService", "text": text }).to_string()).unwrap()).unwrap();
    let signed = sign(&phone);
    let (signature, key) = (mindoodb_core::crypto::unb64(signed["signature"].as_str().unwrap()).unwrap(), signed["key"].as_str().unwrap());
    assert_eq!(key, phone.admin_user().unwrap().user_signing_key_pair.public_key);
    let good = |purpose: &str, text: &str| verify_statement(purpose, text.as_bytes(), &signature, key).unwrap();
    assert!(good(SERVICE, text) && !good(SERVICE, "DELETE") && !good(SEAL, text));
    // While the key is locked it signs nothing, and a device that is no administrator never does.
    let tablet = add_device(&phone, &at("tablet"), "Tablet", &url);
    assert!(tablet.sign_for_service(text).is_err());
    phone.share_admin_key(Option::None).unwrap();
    assert_eq!(sign(&phone)["key"], key, "the key stays the same");
    phone.lock_admin_key();
    assert!(phone.sign_for_service(text).unwrap_err().to_string().contains("locked"));
    // A device signs with its own key. The server says whether that is one of the tenant.
    let request = json!({ "do": "signForServiceAsDevice", "text": text }).to_string();
    let theirs: Value = serde_json::from_str(&tablet.manage(&request).unwrap()).unwrap();
    let (signature, device) =
        (mindoodb_core::crypto::unb64(theirs["signature"].as_str().unwrap()).unwrap(), theirs["key"].as_str().unwrap());
    assert!(verify_statement(SERVICE, text.as_bytes(), &signature, device).unwrap());
    assert!(!verify_statement(SERVICE, text.as_bytes(), &signature, key).unwrap());
    assert_ne!(phone.sign_for_service_as_device(text).unwrap().key, device);
    let known = |key: &str| {
        let body = json!({ "username": "nobody has this name", "signingPublicKey": key });
        ureq::post(format!("{url}/{}/auth/challenge", phone.tenant().id()))
            .header("content-type", "application/json")
            .send(body.to_string())
            .map(|r| r.status().as_u16())
    };
    assert_eq!(known(device).unwrap(), 200);
    let stranger = PrivateUserId::create("cn=somebody/o=else", "pass").unwrap().user_signing_key_pair.public_key;
    assert!(known(&stranger).is_err());
}

/// The administrator's key in parts, on several devices.
#[test]
fn the_key_of_the_administrator_in_parts() {
    use mindoodb_core::app::AdminAccess::*;
    let dir = Dir::new("app-admin-key");
    let at = |n: &str| dir.0.join(n);
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve(&at("server"), &boss);
    let phone = App::create(&at("phone"), "Our team", "Anna/Team", "pass").unwrap();
    phone.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    let access = |a: &App| a.admin_key().unwrap().access;
    let can = |a: &App| a.add_to_group("Editors", &["Anna/Team"]);
    assert_eq!((access(&phone), phone.is_admin()), (Whole, true));
    // It needs a second device, and that one is no administrator.
    assert!(phone.share_admin_key(Option::None).unwrap_err().to_string().contains("second device"));
    let tablet = add_device(&phone, &at("tablet"), "Tablet", &url);
    assert_eq!((access(&tablet), tablet.is_admin()), (None, false));
    assert!(can(&tablet).unwrap_err().to_string().contains("only an administrator"));
    assert!(tablet.share_admin_key(Option::None).is_err() && tablet.ask_for_admin_key("").is_err());
    // Before, a server or a contact of somebody else sees nothing of it.
    let sheet = phone.share_admin_key(Option::None).unwrap();
    assert_eq!(sheet.devices.len(), 2);
    assert!(sheet.devices.contains(&"Tablet".to_string()));
    assert!(access(&phone) == Open && phone.admin_user().is_none());
    can(&phone).unwrap();
    // A device that is added while it is open gets a part too.
    let laptop = add_device(&phone, &at("laptop"), "Laptop", &url);
    assert_eq!(phone.admin_key().unwrap().devices.len(), 3);
    phone.lock_admin_key();
    assert_eq!((access(&phone), phone.is_admin()), (Locked, true));
    let e = can(&phone).unwrap_err().to_string();
    assert!(e.contains("locked"), "{e}");
    // After a restart, no file has it any more.
    drop(phone);
    let account = std::fs::read_to_string(at("phone").join("account.json")).unwrap();
    assert!(!account.contains("\"admin\":"));
    let phone = App::open(&at("phone"), "pass").unwrap();
    assert_eq!(access(&phone), Locked);

    // One asks, and the person says no at another one, then yes.
    told(&[&tablet, &laptop]);
    assert_eq!((access(&tablet), access(&laptop)), (Locked, Locked));
    tablet.ask_for_admin_key("Let Ben in").unwrap();
    assert_eq!(access(&tablet), Asked);
    assert!(tablet.admin_key_requests().unwrap().is_empty());
    told(&[&phone, &laptop]);
    let [r] = &phone.admin_key_requests().unwrap()[..] else { panic!() };
    assert_eq!((r.device.as_str(), r.reason.as_str()), ("Tablet", "Let Ben in"));
    phone.answer_admin_key_request(&r.id, false).unwrap();
    assert!(phone.answer_admin_key_request(&r.id, true).is_err());
    told(&[&tablet]);
    assert_eq!(access(&tablet), Refused);
    tablet.ask_for_admin_key("Please").unwrap();
    told(&[&laptop]);
    let [r] = &laptop.admin_key_requests().unwrap()[..] else { panic!() };
    laptop.answer_admin_key_request(&r.id, true).unwrap();
    assert_eq!(access(&laptop), Locked);
    told(&[&tablet, &tablet, &laptop]);
    assert!(access(&tablet) == Open && tablet.admin_key().unwrap().until.is_some());
    assert!(laptop.admin_key_requests().unwrap().is_empty());
    tablet.add_to_group("Readers", &["Anna/Team"]).unwrap();
    told(&[&tablet, &phone]);
    assert!(phone.groups().unwrap().iter().any(|g| g.name == "readers"));

    // Somebody who waits needs no sync.
    let ask = |time| tablet.ask_for_admin_key_and_wait("Quickly", std::time::Duration::from_millis(time)).unwrap().access;
    assert_eq!(ask(1000), Open);
    for yes in [true, false] {
        tablet.lock_admin_key();
        assert_eq!(access(&tablet), Locked);
        std::thread::scope(|s| {
            s.spawn(|| {
                let request = loop {
                    told(&[&phone]);
                    let all = phone.admin_key_requests().unwrap();
                    if let Some(r) = all.first() {
                        break r.id.clone();
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                };
                phone.answer_admin_key_request(&request, yes).unwrap();
            });
            assert_eq!(ask(60_000), if yes { Open } else { Refused });
        });
    }
    assert_eq!(ask(300), Asked);
    told(&[&phone]);
    phone.answer_admin_key_request(&phone.admin_key_requests().unwrap()[0].id, true).unwrap();
    assert_eq!(tablet.fetch_admin_answer().unwrap().access, Open);

    // Somebody who is let in is no administrator and sees nothing of this.
    let request = App::request_to_join(&at("ben"), "Ben/Team", "pass", "Phone").unwrap();
    tablet.decide_join_request(&request, true).unwrap();
    let ben = enter_soon(&at("ben"), "pass", Some(&url));
    assert!(!ben.is_admin() && ben.tenant().shared_admins().unwrap().is_empty() && ben.open_admin_key(&sheet.code).is_err());

    // The tablet is lost. The sheet opens the key, and sharing it anew makes the old parts worthless.
    let lost = phone.own_devices().unwrap().into_iter().find(|d| d.label == "Tablet").unwrap();
    assert!(phone.open_admin_key("mdb://admin-key/e30").is_err());
    phone.open_admin_key(&sheet.code).unwrap();
    phone.remove_own_device(&lost.id).unwrap();
    let next = phone.share_admin_key(Option::None).unwrap();
    assert!(next.devices.len() == 2 && !next.devices.contains(&"Tablet".to_string()) && next.code != sheet.code);
    told(&[&laptop]);
    assert!(laptop.open_admin_key(&sheet.code).unwrap_err().to_string().contains("not valid any more"));
    laptop.open_admin_key(&next.code).unwrap();
    can(&laptop).unwrap();
    // It closes by itself.
    mindoodb_core::clock::fix(Some(mindoodb_core::now_ms() + 4 * 60_000));
    assert_eq!(access(&laptop), Open);
    mindoodb_core::clock::fix(Some(mindoodb_core::now_ms() + 5 * 60_000));
    assert!(access(&laptop) == Locked && can(&laptop).unwrap_err().to_string().contains("locked"));
    mindoodb_core::clock::fix(Option::None);
    // A new password is only about the person's own keys.
    laptop.change_password("pass", "new-pass").unwrap();
    drop(laptop);
    let laptop = App::open(&at("laptop"), "new-pass").unwrap();
    laptop.ask_for_admin_key("").unwrap();
    told(&[&phone]);
    phone.answer_admin_key_request(&phone.admin_key_requests().unwrap()[0].id, true).unwrap();
    told(&[&laptop]);
    assert_eq!(access(&laptop), Open);
    // The device that founded the tenant and shared the key is lost: what it shared stays.
    let devices = |a: &App| a.members().unwrap().into_iter().find(|m| m.is_me).unwrap().devices;
    let id = devices(&phone).into_iter().find(|d| d.is_this).unwrap().id;
    laptop.remove_member("Anna/Team", Some(&id), false).unwrap();
    told(&[&laptop]);
    assert!(devices(&laptop).iter().any(|d| d.id == id && d.is_removed));
    drop(laptop);
    let laptop = App::open(&at("laptop"), "new-pass").unwrap();
    assert_eq!(access(&laptop), Locked);
    laptop.open_admin_key(&next.code).unwrap();
    can(&laptop).unwrap();
}

/// Somebody who has lost all devices comes back: with two people they trust, or with a sheet.
#[test]
fn coming_back_without_a_device() {
    use mindoodb_core::app::Help;
    let dir = Dir::new("app-recovery");
    let at = |n: &str| dir.0.join(n);
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve(&at("server"), &boss);
    let anna = App::create(&at("anna"), "Our team", "Anna/Team", "pass").unwrap();
    anna.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    add(&anna, "Milk");
    let join = |name: &str| {
        let request = App::request_to_join(&at(name), &format!("{name}/Team"), "pass", "Phone").unwrap();
        anna.decide_join_request(&request, true).unwrap();
        let app = enter_soon(&at(name), "pass", Some(&url));
        told(&[&app]);
        app
    };
    let [ben, cleo, dora] = ["ben", "cleo", "dora"].map(join);
    assert!(anna.recovery_contacts().unwrap().is_none() && !anna.recovery_protection().unwrap().is_protected);
    for wrong in [&["ben/Team"][..], &["ben/Team", "Anna/Team"], &["ben/Team", "nobody/Team"]] {
        assert!(anna.set_recovery_contacts(wrong).is_err(), "{wrong:?}");
    }
    anna.set_recovery_contacts(&["ben/Team", "cleo/Team", "dora/Team"]).unwrap();
    let contacts = anna.recovery_contacts().unwrap().unwrap();
    assert!(contacts.is_active && contacts.names.len() == 3 && anna.recovery_protection().unwrap().is_protected);
    told(&[&ben, &cleo, &dora]);
    assert_eq!(ben.people_to_help().unwrap(), ["cn=Anna/o=Team"]);
    assert!(anna.help_to_recover("Anna/Team").is_err());
    drop(anna);

    let helps: Vec<Help> = [&ben, &dora].iter().map(|a| a.help_to_recover("Anna/Team").unwrap()).collect();
    let recover = |n: &str, h: &[Help]| App::recover(&at(n), "new-pass", "New phone", h, Option::None);
    assert!(recover("back", &helps[..1]).is_err());
    let wrong = Help { password: "abcd-abcd-abcd".into(), ..helps[1].clone() };
    assert!(recover("back", &[helps[0].clone(), wrong]).is_err() && !App::is_in(&at("back")));
    let back = recover("back", &helps).unwrap().unwrap_or_else(|| enter_soon(&at("back"), "new-pass", Option::None));
    back.sync(&["notes"]).unwrap();
    assert!(
        back.is_approved().unwrap()
            && titles(&back) == ["Milk"]
            && back.members().unwrap().iter().any(|m| m.is_me && m.name == "cn=Anna/o=Team")
    );
    // What the two had is worthless now, and the three are asked anew.
    assert_eq!(back.recovery_contacts().unwrap().unwrap().names.len(), 3);
    assert!(recover("thief", &helps).is_err());
    told(&[&cleo]);
    assert_eq!(cleo.people_to_help().unwrap().len(), 1);
    back.remove_recovery_contacts().unwrap();
    told(&[&cleo]);
    assert!(cleo.people_to_help().unwrap().is_empty() && back.recovery_contacts().unwrap().is_none());

    // With a sheet, more than once.
    assert!(back.create_recovery_sheet("short").is_err());
    let old = back.create_recovery_sheet("my first school").unwrap();
    let text = back.create_recovery_sheet("my first school").unwrap();
    let help = |text: &str, password: &str| [Help { text: text.into(), password: password.into() }];
    assert!(recover("sheet", &help(&text, "my second school")).is_err() && recover("sheet", &help(&old, "my first school")).is_err());
    assert!(recover("sheet", &help("something", "my first school")).is_err());
    // The one that failed waits there, and is the one that comes in.
    for n in ["sheet", "sheet-2"] {
        let app = recover(n, &help(&text, " my first school ")).unwrap().unwrap_or_else(|| enter_soon(&at(n), "new-pass", Option::None));
        app.sync(&["notes"]).unwrap();
        assert_eq!(titles(&app), ["Milk"]);
    }
    back.remove_recovery_sheets().unwrap();
    assert!(recover("sheet-3", &help(&text, "my first school")).is_err());
}

/// Four people of a tenant on a server. The first one founded it.
fn four(dir: &Dir) -> ([App; 4], String, tokio::runtime::Runtime) {
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, running) = serve(&dir.0.join("server"), &boss);
    let anna = App::create(&dir.0.join("anna"), "Our team", "Anna/Team", "pass").unwrap();
    anna.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    let link = anna.invite(None, 7, None).unwrap();
    let [ben, cleo, dora] = ["Ben", "Cleo", "Dora"].map(|name| {
        let at = dir.0.join(name);
        App::ask_to_join(&at, &link, &format!("{name}/Team"), "pass", &format!("{name}'s phone")).unwrap();
        anna.admit_everyone().unwrap();
        App::enter(&at, "pass", None).unwrap().unwrap()
    });
    told(&[&anna, &ben, &cleo, &dora]);
    ([anna, ben, cleo, dora], url, running)
}

/// Others administer the tenant too, each with a key of their own.
#[test]
fn more_administrators() {
    use mindoodb_core::app::{AdminAccess, AdminStatus};
    let dir = Dir::new("app-admins");
    let ([anna, ben, cleo, _], url, _running) = four(&dir);
    assert!(anna.admins().unwrap().is_empty() && anna.admin_key().unwrap().is_founder && !ben.admin_key().unwrap().is_founder);
    assert!(anna.request_to_be_admin("Laptop", "pass").is_err() && ben.request_to_be_admin("Laptop", "wrong").is_err());

    let request = ben.request_to_be_admin("Ben's laptop", "pass").unwrap();
    assert!(request.starts_with("mdb://admin-request/"));
    // It has the key, but it does not count yet.
    assert!(!ben.is_admin() && ben.add_to_group("Editors", &["Ben/Team"]).is_err());
    let seen = anna.read_admin_request(&request).unwrap();
    assert_eq!((seen.name.as_str(), seen.label.as_str()), ("cn=Ben/o=Team", "Ben's laptop"));
    assert_eq!(ben.read_admin_request(&request).unwrap().code, seen.code);
    assert!(ben.add_admin(&request, None).is_err() && cleo.add_admin(&request, None).is_err());
    anna.add_admin(&request, None).unwrap();
    told(&[&anna, &ben, &cleo]);
    assert!(ben.is_admin() && !cleo.is_admin());
    let key = ben.admin_key().unwrap();
    assert_eq!((key.access, key.is_founder), (AdminAccess::Whole, false));
    let [one] = &anna.admins().unwrap()[..] else { panic!() };
    assert_eq!(
        (one.name.as_str(), one.label.as_str(), one.status, one.is_this),
        ("cn=Ben/o=Team", "Ben's laptop", AdminStatus::Active, false)
    );
    assert!(ben.admins().unwrap()[0].is_this);

    // Ben does what an administrator does, and it counts for everybody.
    ben.add_to_group("Editors", &["Cleo/Team"]).unwrap();
    let new = App::request_to_join(&dir.0.join("eve"), "Eve/Team", "pass", "Phone").unwrap();
    ben.decide_join_request(&new, true).unwrap();
    let eve = enter_soon(&dir.0.join("eve"), "pass", Some(&url));
    told(&[&ben, &anna, &cleo, &eve]);
    for a in [&anna, &cleo, &eve] {
        assert_eq!(a.groups().unwrap().iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["editors"]);
        assert!(a.members().unwrap().iter().any(|m| m.name == "cn=Eve/o=Team"));
    }
    // But not what is up to the founder.
    let cleos = cleo.request_to_be_admin("Phone", "pass").unwrap();
    for refused in
        [ben.add_admin(&cleos, None), ben.end_admin(&one.id, None), ben.trust_server(&url), ben.share_admin_key(Option::None).map(|_| ())]
    {
        assert!(refused.unwrap_err().to_string().contains("founded"));
    }
    // It is still there after a restart, also with another password.
    ben.change_password("pass", "new-pass").unwrap();
    drop(ben);
    let ben = App::open(&dir.0.join("Ben"), "new-pass").unwrap();
    assert!(ben.is_admin());
    // Nothing is lost for the tenant when this device goes.
    assert_eq!(ben.request_to_be_admin("x", "new-pass").unwrap_err().to_string(), "this person is an administrator already");

    // Later, and not any more.
    let soon = mindoodb_core::now_ms() + 3_600_000;
    anna.add_admin(&cleos, Some(soon)).unwrap();
    let status = |a: &App, name: &str| a.admins().unwrap().into_iter().find(|x| x.name.contains(name)).unwrap();
    assert_eq!((status(&anna, "Cleo").status, status(&anna, "Cleo").from), (AdminStatus::Scheduled, soon));
    anna.end_admin(&one.id, Some(soon)).unwrap();
    assert_eq!((status(&anna, "Ben").status, status(&anna, "Ben").until), (AdminStatus::Ending, Some(soon)));
    anna.resume_admin(&one.id).unwrap();
    assert_eq!(status(&anna, "Ben").status, AdminStatus::Active);
    anna.end_admin(&one.id, None).unwrap();
    assert!(anna.end_admin("nobody", None).is_err());
    told(&[&anna, &ben, &cleo]);
    assert!(!ben.is_admin() && !cleo.is_admin() && ben.delete_group("Editors").is_err());
    assert_eq!((status(&ben, "Ben").status, ben.admin_key().unwrap().access), (AdminStatus::Ended, AdminAccess::None));
    // What Ben did stays.
    assert_eq!(cleo.groups().unwrap().len(), 1);
    anna.resume_admin(&one.id).unwrap();
    told(&[&anna, &ben]);
    assert!(ben.is_admin());
    // Whoever has only such a key may take the tenant off the device.
    ben.delete_tenant(false).unwrap();
    assert!(anna.delete_tenant(false).is_err());
}

/// Keys that some people have, documents erased for good, databases and servers of a tenant.
#[test]
fn keys_and_upkeep() {
    use mindoodb_core::app::Access;
    let dir = Dir::new("app-upkeep");
    let ([anna, ben, cleo, _], url, _running) = four(&dir);
    let ask = |app: &App, request: Value| app.documents("notes", &request.to_string()).map(|a| serde_json::from_str::<Value>(&a).unwrap());
    let both = || [&anna, &ben, &cleo, &anna, &ben, &cleo].map(|a| a.sync(&["notes"]).unwrap());
    let create = |app: &App, title: &str, key: &str| ask(app, json!({ "do": "create", "fields": { "title": title }, "key": key }));

    for wrong in ["", " ", "default", "$publicinfos", "$x"] {
        assert!(anna.create_key(wrong, None, None, &[]).is_err(), "{wrong}");
    }
    assert!(ben.create_key("board", None, None, &[]).is_err() && anna.create_key("board", None, None, &["Nobody/Team"]).is_err());
    assert!(anna.keys().unwrap().is_empty());
    anna.create_key("board", Some("Board"), Some("For the board"), &["Ben/Team"]).unwrap();
    assert!(anna.create_key("board", None, None, &[]).is_err());
    both();
    let of = |a: &App| a.keys().unwrap().remove(0);
    let k = of(&ben);
    assert_eq!((k.id.as_str(), k.title.as_str(), k.comment.as_deref(), k.is_here), ("board", "Board", Some("For the board"), true));
    assert_eq!(k.people, ["cn=Anna/o=Team", "cn=Ben/o=Team"]);
    assert!(!of(&cleo).is_here);
    let first = create(&ben, "Salaries", "board").unwrap();
    assert!(create(&cleo, "Mine", "board").is_err());
    assert!(ask(&ben, json!({ "do": "create", "fields": {}, "key": "board", "readers": [] })).is_err());
    both();
    assert_eq!((titles(&anna), titles(&cleo)), (vec!["Salaries".to_string()], vec![]));

    // Somebody more sees what was there before too.
    anna.share_key("board", &["Cleo/Team"]).unwrap();
    both();
    assert_eq!(titles(&cleo), ["Salaries"]);
    assert_eq!(of(&anna).people.len(), 3);
    // And somebody less nothing of what comes.
    assert!(anna.unshare_key("board", &["Anna/Team"]).is_err());
    anna.unshare_key("board", &["Cleo/Team"]).unwrap();
    both();
    assert!(!of(&cleo).is_here && of(&anna).people.len() == 2);
    create(&ben, "Bonus", "board").unwrap();
    both();
    assert_eq!(titles(&anna).len(), 2);
    assert!(!titles(&cleo).contains(&"Bonus".to_string()));
    drop(cleo);
    let cleo = App::open(&dir.0.join("Cleo"), "pass").unwrap();
    assert!(!of(&cleo).is_here);
    anna.share_key("board", &["Cleo/Team"]).unwrap();
    [&anna, &ben, &cleo].iter().for_each(|a| assert_eq!(a.sync(&["notes"]).unwrap().refused, 0));
    assert!(of(&cleo).is_here);
    // Also what the server kept from Cleo in between.
    assert_eq!(titles(&cleo), ["Bonus", "Salaries"]);
    anna.unshare_key("board", &["Cleo/Team"]).unwrap();
    [&anna, &ben, &cleo].iter().for_each(|a| assert_eq!(a.sync(&["notes"]).unwrap().refused, 0));

    // The key of a database.
    let open = Access { create: true, change: true, delete: true, undelete: true, read: true, read_others: true };
    assert!(anna.set_database_key("notes", Some("board")).unwrap_err().to_string().contains("limits"));
    anna.set_access(None, Some(&open)).unwrap();
    assert!(anna.set_database_key("notes", Some("other")).is_err() && anna.set_database_key("*", None).is_err());
    anna.set_database_key("notes", Some("board")).unwrap();
    [&anna, &ben, &cleo].iter().for_each(|a| assert_eq!(a.sync(&["notes"]).unwrap().refused, 0));
    assert_eq!((ben.database_key("notes").unwrap().as_deref(), ben.database_key("films").unwrap()), (Some("board"), None));
    add(&ben, "Plans");
    [&ben, &anna, &cleo].iter().for_each(|a| assert_eq!(a.sync(&["notes"]).unwrap().refused, 0));
    assert!(titles(&anna).contains(&"Plans".into()) && !titles(&cleo).contains(&"Plans".into()));
    anna.set_database_key("notes", None).unwrap();
    assert_eq!(anna.database_key("notes").unwrap(), None);
    anna.set_access(None, None).unwrap();
    anna.delete_key("board").unwrap();
    // It is not taken from anybody, so they still see it.
    assert!(!of(&anna).is_shared && of(&anna).is_here && of(&anna).people.is_empty());
    assert!(anna.delete_key("board").is_err() && titles(&anna).contains(&"Bonus".into()));

    // Erased everywhere, and it does not come back.
    let all = || [&anna, &ben, &cleo, &anna, &ben, &cleo].map(|a| a.sync(&["notes"]).unwrap());
    all();
    let id = first.as_str().unwrap();
    assert!(
        ben.purge("notes", &[id], None).is_err()
            && anna.purge("directory", &[id], None).is_err()
            && anna.purge("notes", &[], None).is_err()
    );
    let order = anna.purge("notes", &[id], Some("The law says so")).unwrap();
    assert!(anna.doc("notes", id).unwrap().is_none());
    all();
    assert!(!titles(&anna).contains(&"Salaries".into()) && !titles(&ben).contains(&"Salaries".into()));
    assert!(ben.doc("notes", id).unwrap().is_none());
    let [p] = &ben.purges().unwrap()[..] else { panic!() };
    assert_eq!(
        (&p.id, p.database.as_str(), &p.documents[..], p.reason.as_deref()),
        (&order, "notes", &[id.to_string()][..], Some("The law says so"))
    );
    assert!(p.date > 0 && ben.cancel_purge(&order).is_err());
    anna.cancel_purge(&order).unwrap();
    assert!(anna.purges().unwrap().is_empty());

    // Which databases there may be.
    assert_eq!(anna.allowed_databases().unwrap(), None);
    anna.set_allowed_databases(Some(&["notes"])).unwrap();
    assert_eq!(anna.access(None).unwrap(), None, "this must not switch limits on");
    told(&[&anna, &ben]);
    assert_eq!(ben.allowed_databases().unwrap(), Some(vec!["notes".to_string()]));
    let film = r#"{"title":"x"}"#;
    assert!(ben.create_doc("films", film).unwrap_err().to_string().contains("allowed database list"));
    // Not even whoever decided it.
    assert!(anna.create_doc("films", film).is_err());
    add(&ben, "Still");
    ben.sync(&["notes"]).unwrap();
    assert!(ben.set_allowed_databases(None).is_err());
    anna.set_allowed_databases(None).unwrap();
    told(&[&anna, &ben]);
    assert_eq!(ben.allowed_databases().unwrap(), None);
    ben.create_doc("films", film).unwrap();
    ben.sync(&["films"]).unwrap();

    // Publishing made the server of the tenant a trusted one.
    let [server] = &ben.trusted_servers().unwrap()[..] else { panic!() };
    assert_eq!(server.url.as_deref(), Some(url.as_str()));
    assert!(ben.distrust_server(&server.id).is_err() && anna.distrust_server("x").is_err());
    anna.distrust_server(&server.id).unwrap();
    assert!(anna.trusted_servers().unwrap().is_empty());
    anna.trust_server(&url).unwrap();
    assert_eq!(anna.trusted_servers().unwrap()[0].id, server.id);

    // As programs in other languages ask.
    let ask = |request: Value| anna.manage(&request.to_string()).map(|a| serde_json::from_str::<Value>(&a).unwrap());
    assert_eq!(ask(json!({ "do": "trustedServers" })).unwrap(), json!([{ "id": server.id, "url": url }]));
    ask(json!({ "do": "createKey", "id": "k2", "members": ["Ben/Team"] })).unwrap();
    let k2 = ask(json!({ "do": "keys" })).unwrap().as_array().unwrap().iter().find(|k| k["id"] == "k2").cloned().unwrap();
    assert_eq!((&k2["isHere"], &k2["isShared"]), (&json!(true), &json!(true)));
    ask(json!({ "do": "setAllowedDatabases", "databases": ["a"] })).unwrap();
    assert_eq!(ask(json!({ "do": "allowedDatabases" })).unwrap(), json!(["a"]));
    ask(json!({ "do": "setAllowedDatabases" })).unwrap();
    assert_eq!(ask(json!({ "do": "purges" })).unwrap(), json!([]));
    assert_eq!(ask(json!({ "do": "admins" })).unwrap(), json!([]));
}

/// Files with keys, as Haven writes and reads them: see interop/keys.cjs.
#[test]
#[ignore = "needs MINDOODB_DIR with a build, and node"]
fn keys_with_typescript() {
    let dir = Dir::new("app-ts-keys");
    let ([_anna, ben, cleo, _], _, _running) = four(&dir);
    let create = |app: &App, title: &str| {
        let new = json!({ "do": "create", "fields": { "title": title }, "key": "diary" });
        app.documents("notes", &new.to_string()).unwrap()
    };
    let both = || [&ben, &cleo, &ben, &cleo].map(|a| a.sync(&["notes"]).unwrap());
    ben.create_local_key("diary").unwrap();
    create(&ben, "One");
    ben.renew_key("diary").unwrap();
    create(&ben, "Two");
    let [ours, theirs] = ["ours.json", "theirs.json"].map(|n| dir.0.join(n));
    std::fs::write(&ours, ben.export_keys(&["diary"], "secret").unwrap()).unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../interop/keys.cjs");
    let done = std::process::Command::new("node").arg(script).args([&ours, &theirs]).args(["secret", "other"]).output().unwrap();
    assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));

    let file = std::fs::read_to_string(&theirs).unwrap();
    assert_eq!(cleo.import_keys(&file, "other").unwrap(), ["diary"]);
    both();
    assert_eq!(titles(&cleo).len(), 2);
    // What is written now has the key that TypeScript made.
    create(&cleo, "Three");
    both();
    assert_eq!(titles(&ben).len(), 2);
    ben.import_keys(&file, "other").unwrap();
    assert_eq!(titles(&ben).len(), 3);
}

/// Keys that no administrator hands out: made on a device, and carried to others in a file with a password.
#[test]
fn keys_of_ones_own() {
    let dir = Dir::new("app-own-keys");
    let ([anna, ben, cleo, _], _, _running) = four(&dir);
    let create = |app: &App, title: &str, key: &str| {
        app.documents("notes", &json!({ "do": "create", "fields": { "title": title }, "key": key }).to_string())
    };
    let both = |cleo: &App| [&anna, &ben, cleo, &anna, &ben, cleo].map(|a| a.sync(&["notes"]).unwrap());
    let kind = |e: &anyhow::Error| mindoodb_core::error::kind(e);

    for wrong in ["", " ", "default", "$publicinfos", "gshare_1"] {
        assert!(ben.create_local_key(wrong).is_err() && ben.export_keys(&[wrong], "pw").is_err(), "{wrong}");
    }
    ben.create_local_key("diary").unwrap();
    assert!(ben.create_local_key("diary").is_err() && ben.export_keys(&["other"], "pw").is_err() && ben.export_keys(&[], "pw").is_err());
    assert!(ben.export_keys(&["diary"], "").is_err());
    let [k] = &ben.keys().unwrap()[..] else { panic!() };
    assert!((k.id.as_str(), k.is_here, k.is_shared, k.people.len()) == ("diary", true, false, 0), "{k:?}");
    create(&ben, "One", "diary").unwrap();
    both(&cleo);
    assert!(titles(&cleo).is_empty() && titles(&anna).is_empty() && anna.keys().unwrap().is_empty());

    // After a renewal the file has both keys.
    let first = ben.export_keys(&["diary"], "secret").unwrap();
    ben.renew_key("diary").unwrap();
    create(&ben, "Two", "diary").unwrap();
    both(&cleo);
    let second = ben.export_keys(&["diary"], "secret").unwrap();
    assert!(!second.contains("secret"));
    let told = Arc::new(AtomicUsize::new(0));
    let count = told.clone();
    let _watch = cleo.watch("notes", move || _ = count.fetch_add(1, Ordering::SeqCst)).unwrap();
    assert_eq!(kind(&cleo.import_keys(&first, "wrong").unwrap_err()), mindoodb_core::error::ErrorKind::WrongPassword);
    assert!(cleo.import_keys("{}", "secret").is_err() && cleo.import_keys("no", "secret").is_err());
    assert!(cleo.keys().unwrap().is_empty() && told.load(Ordering::SeqCst) == 0);
    assert_eq!(cleo.import_keys(&first, "secret").unwrap(), ["diary"]);
    // It is shown at once, without another sync.
    assert_eq!((titles(&cleo), told.load(Ordering::SeqCst)), (vec!["One".to_string()], 1));
    cleo.import_keys(&second, "secret").unwrap();
    assert_eq!((titles(&cleo), told.load(Ordering::SeqCst)), (vec!["One".to_string(), "Two".into()], 2));
    // As an app does at each start.
    cleo.import_keys(&second, "secret").unwrap();
    assert_eq!(told.load(Ordering::SeqCst), 2);
    create(&cleo, "Three", "diary").unwrap();
    both(&cleo);
    assert_eq!(titles(&ben).len(), 3);

    // All or nothing, and nothing that is not a key with a name.
    let mut file: Value = serde_json::from_str(&second).unwrap();
    let change = |file: &Value, f: &dyn Fn(&mut Value)| {
        let mut file = file.clone();
        f(&mut file);
        file.to_string()
    };
    for wrong in ["default", "$publicinfos"] {
        assert!(anna.import_keys(&change(&file, &|f| f["keys"][0]["keyId"] = json!(wrong)), "secret").is_ok(), "the other key counts");
        assert_eq!(anna.keys().unwrap().len(), 1);
        anna.remove_local_key("diary").unwrap();
    }
    assert!(anna.import_keys(&change(&file, &|f| f["keys"][1]["keyId"] = json!("another")), "secret").is_err());
    assert!(anna.import_keys(&change(&file, &|f| f["keys"][1]["encryptedKey"]["iterations"] = json!(4e9)), "secret").is_err());
    assert!(anna.import_keys(&change(&file, &|f| f["version"] = json!(2)), "secret").is_err());
    assert!(anna.keys().unwrap().is_empty());
    for k in file["keys"].as_array_mut().unwrap() {
        k["tenantId"] = json!("another");
    }
    assert!(anna.import_keys(&file.to_string(), "secret").unwrap_err().to_string().contains("this tenant"));

    // It lasts, and can be taken away.
    drop(cleo);
    let cleo = App::open(&dir.0.join("Cleo"), "pass").unwrap();
    assert_eq!((titles(&cleo).len(), cleo.keys().unwrap().len()), (3, 1));
    cleo.remove_local_key("diary").unwrap();
    assert!(titles(&cleo).is_empty() && cleo.keys().unwrap().is_empty() && cleo.remove_local_key("diary").is_err());
    cleo.import_keys(&second, "secret").unwrap();
    assert_eq!(titles(&cleo).len(), 3);

    // An administrator who has it can hand it out.
    assert!(ben.share_key("diary", &["Cleo/Team"]).is_err() && anna.share_key("diary", &["Ben/Team"]).is_err());
    anna.import_keys(&second, "secret").unwrap();
    anna.share_key("diary", &["Ben/Team", "Dora/Team"]).unwrap();
    assert_eq!(anna.keys().unwrap()[0].people.len(), 3);
    assert!(anna.remove_local_key("diary").is_err() && anna.keys().unwrap()[0].is_shared);
    both(&cleo);
    // Only administrators renew it now.
    assert!(ben.renew_key("diary").is_err());
    anna.renew_key("diary").unwrap();
    both(&cleo);
    create(&anna, "Four", "diary").unwrap();
    both(&cleo);
    assert!(titles(&ben).contains(&"Four".into()) && !titles(&cleo).contains(&"Four".into()));
}

/// Each version of a key on its own, as in Haven.
#[test]
fn versions_of_a_key() {
    let dir = Dir::new("app-key-versions");
    let ([anna, ben, cleo, dora], _, _running) = four(&dir);
    let create = |app: &App, title: &str| {
        let doc = json!({ "do": "create", "fields": { "title": title }, "key": "diary" });
        app.documents("notes", &doc.to_string()).unwrap();
    };
    let both = || [&anna, &ben, &cleo, &anna, &ben, &cleo].map(|a| _ = a.sync(&["notes"]).unwrap());
    let versions = |app: &App| app.keys().unwrap().into_iter().find(|k| k.id == "diary").map(|k| k.versions).unwrap_or_default();
    let ids = |app: &App| versions(app).into_iter().map(|v| v.id).collect::<Vec<_>>();
    let history = |app: &App| {
        let found: Value = serde_json::from_str(
            &app.documents("notes", &json!({ "do": "queryHistory", "query": { "time": { "all": true } } }).to_string()).unwrap(),
        )
        .unwrap();
        let ids = found["rows"].as_array().unwrap().iter().filter(|r| r["value"].is_string());
        ids.map(|r| r["docId"].to_string()).collect::<BTreeSet<_>>().len()
    };
    anna.documents("notes", &json!({ "do": "setHistorySetup", "setup": { "fields": ["title"] } }).to_string()).unwrap();
    both();

    // Two with the same name that know nothing of each other.
    ben.create_local_key("diary").unwrap();
    create(&ben, "Ben");
    cleo.create_local_key("diary").unwrap();
    create(&cleo, "Cleo");
    both();
    assert_eq!((titles(&ben), titles(&cleo)), (vec!["Ben".to_string()], vec!["Cleo".to_string()]));
    let (of_ben, of_cleo) = (ids(&ben).remove(0), ids(&cleo).remove(0));
    let file = cleo.export_keys(&["diary"], "pw").unwrap();
    assert_eq!(ben.import_keys(&file, "pw").unwrap(), ["diary"]);
    assert_eq!((ids(&ben), titles(&ben), history(&ben)), (vec![of_cleo.clone(), of_ben.clone()], vec!["Ben".into(), "Cleo".into()], 2));
    let [new, old] = &versions(&ben)[..] else { panic!() };
    assert!(new.created >= old.created && new.added >= old.added && old.created.is_some());

    // A file with one of them.
    assert!(ben.export_key_version("diary", "other", "pw").is_err() && ben.export_key_version("other", &of_ben, "pw").is_err());
    assert!(ben.export_key_version("diary", &of_ben, "").is_err());
    let one = ben.export_key_version("diary", &of_ben, "pw").unwrap();
    anna.import_keys(&one, "pw").unwrap();
    assert_eq!((ids(&anna), titles(&anna)), (vec![of_ben.clone()], vec!["Ben".to_string()]));

    // Without it, its documents are gone from lists and history, and the others stay. Also after a restart.
    assert!(ben.remove_key_version("diary", "other").is_err() && ben.remove_key_version("other", &of_ben).is_err());
    ben.remove_key_version("diary", &of_ben).unwrap();
    assert_eq!((ids(&ben), titles(&ben), history(&ben)), (vec![of_cleo.clone()], vec!["Cleo".into()], 1));
    drop(ben);
    let ben = App::open(&dir.0.join("Ben"), "pass").unwrap();
    assert_eq!((ids(&ben), titles(&ben), history(&ben)), (vec![of_cleo.clone()], vec!["Cleo".into()], 1));
    ben.import_keys(&one, "pw").unwrap();
    assert_eq!((titles(&ben).len(), history(&ben), versions(&ben).len()), (2, 2, 2));

    // What comes after a renewal has the new version, even if somebody's clock is ahead.
    let mut ahead: Value = serde_json::from_str(&file).unwrap();
    ahead["keys"][0]["encryptedKey"]["createdAt"] = json!(4_000_000_000_000_i64);
    anna.import_keys(&ahead.to_string(), "pw").unwrap();
    assert_eq!(ids(&anna), [of_cleo.clone(), of_ben.clone()]);
    anna.renew_key("diary").unwrap();
    assert_eq!(ids(&anna)[1..], [of_cleo.clone(), of_ben.clone()]);

    // Those that administrators give to people cannot be taken away here, but others of that name can.
    anna.share_key("diary", &["Ben/Team"]).unwrap();
    anna.sync(&[]).unwrap();
    ben.sync(&[]).unwrap();
    assert_eq!(ids(&ben), ids(&anna));
    assert!(ben.remove_key_version("diary", &of_ben).is_err() && ben.remove_local_key("diary").is_err());
    assert_eq!(ids(&ben).len(), 3);
    let given = ids(&anna);
    dora.create_local_key("diary").unwrap();
    let hers = ids(&dora).remove(0);
    anna.share_key("diary", &["Dora/Team"]).unwrap();
    anna.sync(&[]).unwrap();
    dora.sync(&[]).unwrap();
    assert_eq!(ids(&dora).len(), 4);
    dora.remove_key_version("diary", &hers).unwrap();
    assert_eq!(ids(&dora), given);

    // The last one takes the key with it.
    cleo.remove_key_version("diary", &of_cleo).unwrap();
    assert!(cleo.keys().unwrap().iter().all(|k| !k.is_here) && titles(&cleo).is_empty());
}

/// What a chat needs: one document has the list of its members, all others have its key.
#[test]
fn groups_like_a_chat() {
    let dir = Dir::new("app-chat");
    let ([anna, ben, cleo, dora], _, _running) = four(&dir);
    let try_to =
        |app: &App, request: Value| app.documents("chat", &request.to_string()).map(|a| serde_json::from_str::<Value>(&a).unwrap());
    let ask = |app: &App, request: Value| try_to(app, request).unwrap();
    let all = [&anna, &ben, &cleo, &dora];
    let sync = || all.iter().chain(&all).for_each(|a| assert_eq!(a.sync(&["chat"]).unwrap().refused, 0));
    let texts = |app: &App| -> Vec<String> {
        let found: Value = serde_json::from_str(&app.query("chat", r#"{ "fields": ["text"] }"#).unwrap()).unwrap();
        let mut all: Vec<String> =
            found["rows"].as_array().unwrap().iter().filter_map(|r| r["fields"]["text"].as_str().map(Into::into)).collect();
        all.sort();
        all
    };

    sync();
    ask(&anna, json!({ "do": "setHistorySetup", "setup": { "fields": ["text"] } }));
    sync();
    // How many of the messages the history knows.
    let known = |app: &App| {
        let found = ask(app, json!({ "do": "queryHistory", "query": { "time": { "all": true } } }));
        let ids = found["rows"].as_array().unwrap().iter().filter(|r| r["value"].is_string());
        ids.map(|r| r["docId"].to_string()).collect::<BTreeSet<_>>().len()
    };
    let group = ask(&ben, json!({ "do": "create", "fields": { "name": "Lunch" }, "readers": ["Cleo/Team"] }));
    let say = |app: &App, text: &str| try_to(app, json!({ "do": "create", "fields": { "text": text }, "readersOf": group }));
    for more in ["readers", "key"] {
        let mut wrong = json!({ "do": "create", "fields": {}, "readersOf": group });
        wrong[more] = if more == "key" { json!("x") } else { json!([]) };
        assert!(try_to(&ben, wrong).is_err());
    }
    let one = say(&ben, "1").unwrap();
    sync();
    // Not even the administrator.
    assert!(texts(&anna).is_empty() && texts(&dora).is_empty() && say(&dora, "x").is_err());
    assert_eq!(texts(&cleo), ["1"]);
    say(&cleo, "2").unwrap();
    sync();
    assert_eq!(texts(&ben), ["1", "2"]);
    assert_eq!(ask(&cleo, json!({ "do": "readersOf", "id": one })), group);
    assert!(ask(&cleo, json!({ "do": "readersOf", "id": group })).is_null());
    let names = |app: &App, id: &Value| ask(app, json!({ "do": "readers", "id": id })).as_array().unwrap().len();
    assert!(names(&cleo, &one) == 2 && names(&cleo, &group) == 2);
    // The list is at the group and nowhere else.
    assert!(try_to(&ben, json!({ "do": "addReaders", "id": one, "readers": ["Dora/Team"] })).is_err());

    // Somebody who sees only what comes, until somebody shows the rest.
    ask(&cleo, json!({ "do": "addReaders", "id": group, "readers": ["Dora/Team"], "withoutHistory": true }));
    sync();
    say(&ben, "3").unwrap();
    sync();
    assert_eq!((texts(&dora), texts(&ben).len()), (vec!["3".to_string()], 3));
    assert_eq!([known(&dora), known(&ben)], [1, 3]);
    // The document of the chat itself they see whole.
    let all_docs = |app: &App| {
        let found: Value = serde_json::from_str(&app.query("chat", "{}").unwrap()).unwrap();
        found["rows"].as_array().unwrap().len()
    };
    assert_eq!([all_docs(&dora), all_docs(&ben)], [2, 4]);
    let sees = |who: &str| {
        let list = ask(&ben, json!({ "do": "readers", "id": group }));
        list.as_array().unwrap().iter().find(|r| r["id"].as_str().unwrap().to_lowercase().contains(who)).unwrap()["seesHistory"].clone()
    };
    assert!(sees("dora") == false && sees("cleo") == true);
    say(&dora, "4").unwrap();
    ask(&ben, json!({ "do": "revealHistory", "id": group, "readers": ["Dora/Team"] }));
    sync();
    assert_eq!((texts(&dora), sees("dora")), (["1", "2", "3", "4"].map(String::from).to_vec(), json!(true)));
    assert_eq!([known(&dora), known(&anna)], [4, 0]);
    // And somebody who sees all at once.
    ask(&ben, json!({ "do": "addReaders", "id": group, "readers": ["Anna/Team"] }));
    sync();
    assert_eq!((texts(&anna).len(), known(&anna)), (4, 4));

    // Out again: nothing of what comes, also not written by others than who did it.
    ask(&ben, json!({ "do": "removeReaders", "id": group, "readers": ["Dora/Team"] }));
    sync();
    say(&cleo, "5").unwrap();
    sync();
    assert!(texts(&anna).len() == 5 && !texts(&dora).contains(&"5".into()) && say(&dora, "x").is_err());

    // A new key for the same people.
    let epoch = |app: &App| app.tenant().open_db("chat").unwrap().get(group.as_str().unwrap()).unwrap().readers_epoch();
    let before = epoch(&ben);
    ask(&ben, json!({ "do": "renewReadersKey", "id": group }));
    sync();
    say(&anna, "6").unwrap();
    sync();
    assert!(epoch(&cleo) == before + 1 && texts(&cleo).len() == 6 && names(&ben, &group) == 3);
    assert_eq!(ask(&ben, json!({ "do": "repairReaders", "id": group })), false);

    // Two change the list at the same time.
    ask(&ben, json!({ "do": "addReaders", "id": group, "readers": ["Dora/Team"] }));
    ask(&cleo, json!({ "do": "removeReaders", "id": group, "readers": ["Anna/Team"] }));
    sync();
    ask(&ben, json!({ "do": "repairReaders", "id": group }));
    sync();
    say(&ben, "7").unwrap();
    sync();
    assert!(texts(&dora).contains(&"7".into()) && !texts(&anna).contains(&"7".into()));
    assert_eq!(ask(&cleo, json!({ "do": "repairReaders", "id": group })), false);

    // Somebody new, before anybody has seen the chat.
    let (before, before_cleo) = (all_docs(&dora), all_docs(&cleo));
    let small = ask(&cleo, json!({ "do": "create", "fields": { "name": "Small" }, "readers": [] }));
    let say_small = |app: &App| ask(app, json!({ "do": "create", "fields": { "text": "small" }, "readersOf": small }));
    say_small(&cleo);
    ask(&cleo, json!({ "do": "addReaders", "id": small, "readers": ["Dora/Team"], "withoutHistory": true }));
    sync();
    assert_eq!(ask(&dora, json!({ "do": "readers", "id": small })).as_array().unwrap().len(), 2);
    assert_eq!([all_docs(&dora) - before, all_docs(&cleo) - before_cleo], [1, 2]);
    // Who leaves keeps what there was.
    ask(&cleo, json!({ "do": "removeReaders", "id": small, "readers": ["Dora/Team"] }));
    say_small(&cleo);
    sync();
    // The chat itself has changed since, so it goes. The messages stay.
    assert_eq!([all_docs(&dora) - before, all_docs(&cleo) - before_cleo], [0, 3]);

    // With rules, nobody would take the snapshot that somebody without the history needs, so it says so at once.
    let order = |r: Value| anna.manage(&r.to_string()).unwrap();
    order(
        json!({ "do": "setAccess", "access": { "create": true, "change": true, "delete": true, "undelete": true, "read": true, "readOthers": true } }),
    );
    sync();
    let add = json!({ "do": "addReaders", "id": small, "readers": ["Dora/Team"], "withoutHistory": true });
    assert!(try_to(&cleo, add.clone()).unwrap_err().to_string().contains("rule for snapshots"));
    assert_eq!(ask(&cleo, json!({ "do": "readers", "id": small })).as_array().unwrap().len(), 1);
    order(json!({ "do": "setRule", "rule": { "operation": "snapshot", "database": "chat", "allow": true, "everyone": true } }));
    sync();
    ask(&cleo, add);
    sync();
    assert_eq!(all_docs(&dora) - before, 1);

    // Who is typing is also only for them.
    let key = format!("$sealed:{}", group.as_str().unwrap());
    let heard = |app: &App, key: Option<&str>| {
        let (tell, heard) = std::sync::mpsc::channel();
        (app.follow_live("chat", key, move |m| _ = tell.send(m.kind)).unwrap(), heard)
    };
    let (_a, cleo_hears) = heard(&cleo, Some(&key));
    let (_b, anna_hears) = heard(&anna, Some(&key));
    std::thread::sleep(std::time::Duration::from_millis(500));
    ben.send_live("chat", "typing", json!(null), Some(&key)).unwrap();
    assert_eq!(cleo_hears.recv_timeout(std::time::Duration::from_secs(20)).unwrap(), "typing");
    assert!(anna_hears.recv_timeout(std::time::Duration::from_millis(500)).is_err());
}

/// `MINDOODB_TENANT_MAX_MB`: what does not fit stays on the device until there is room.
#[test]
fn a_full_tenant() {
    let dir = Dir::new("app-full");
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve_limited(&dir.0.join("server"), &boss, 1000, Some(200_000));
    let anna = App::create(&dir.0.join("anna"), "Our team", "Anna/Team", "pass").unwrap();
    anna.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    let link = anna.invite(None, 1, None).unwrap();
    let file = mindoodb_core::crypto::random::<120_000>();
    let with_file = |title: &str| {
        let id = anna.create_doc("notes", &json!({ "title": title }).to_string()).unwrap();
        anna.add_file("notes", &id, "a.bin", "application/octet-stream", &file).unwrap();
        id
    };
    let first = with_file("First");
    anna.sync(&["notes"]).unwrap();
    with_file("Second");
    let why = anna.sync(&["notes"]).unwrap_err();
    assert!(format!("{why:#}").contains("The tenant is full"), "{why:#}");

    // Others can still join and read.
    App::ask_to_join(&dir.0.join("ben"), &link, "Ben/Team", "pass", "Phone").unwrap();
    anna.admit_everyone().unwrap();
    let ben = App::enter(&dir.0.join("ben"), "pass", None).unwrap().unwrap();
    ben.sync(&["notes"]).unwrap();
    assert!(titles(&ben).contains(&"First".into()));

    anna.purge("notes", &[&first], None).unwrap();
    anna.sync(&["directory"]).unwrap();
    anna.sync(&["notes"]).unwrap();
    ben.sync(&["notes"]).unwrap();
    assert_eq!(titles(&ben), ["Second"]);
}

/// Links for people without an account.
#[test]
fn guests() {
    use mindoodb_core::app::{GuestAccess, GuestContent, GuestFile, GuestLinkKind, GuestRefused, NewGuestLink};
    let dir = Dir::new("app-guests");
    let ([anna, ben, cleo, _], url, _running) = four(&dir);
    let link = |about, pin: &str| NewGuestLink { about, name: "Anna of the team".into(), pin: pin.into(), days: 7, limit: None };
    let offer = ben.create_doc("offers", r#"{ "title": "Offer 7", "price": 12 }"#).unwrap();
    ben.add_file("offers", &offer, "offer.txt", "text/plain", b"cheap").unwrap();
    let read = GuestLinkKind::Read { database: "offers".into(), id: offer.clone() };
    // The administrator decides whether there are guests at all.
    assert!(ben.create_guest_link(&link(read.clone(), "2468")).unwrap_err().to_string().contains("switched off"));
    assert!(ben.set_guest_access(Some(&GuestAccess::default())).is_err() && ben.guest_access().unwrap().is_none());
    let most = GuestAccess { max_days: 30, max_bytes: 1 << 20 };
    anna.set_guest_access(Some(&most)).unwrap();
    assert!(anna.access(None).unwrap().is_none());
    told(&[&anna, &ben, &cleo]);
    assert_eq!(ben.guest_access().unwrap(), Some(most));
    assert!(ben.create_guest_link(&link(read.clone(), "12")).is_err());
    assert!(ben.create_guest_link(&NewGuestLink { days: 31, ..link(read.clone(), "2468") }).is_err());

    // To read a document as it is now.
    let made = ben.create_guest_link(&link(read, "2468")).unwrap();
    ben.update_doc("offers", &offer, r#"{ "price": 99 }"#).unwrap();
    let address = format!("https://example.org/offer#{}", made.link);
    let info = App::read_guest_link(&address).unwrap();
    assert_eq!((info.name.as_str(), info.is_upload, info.server.as_str()), ("Anna of the team", false, url.as_str()));
    assert!(App::read_guest_link("https://example.org/#v1.e30").is_err());
    let e = App::open_guest_link(&address, "0000").unwrap_err().downcast::<GuestRefused>().unwrap();
    assert_eq!((e.locked, e.attempts_left), (false, Some(4)));
    let found = App::open_guest_link(&address, "2468").unwrap();
    assert_eq!(json!(found.fields), json!({ "title": "Offer 7", "price": 12 }));
    assert_eq!(found.files, [GuestFile { file_name: "offer.txt".into(), mime_type: "text/plain".into(), data: b"cheap".to_vec() }]);
    assert!(App::open_guest_link(&address, "2468").unwrap_err().to_string().contains("spent"));
    let [one] = &ben.guest_links().unwrap()[..] else { panic!() };
    assert_eq!((&one.id, one.is_upload, one.is_revoked), (&made.id, false, false));
    let used = ben.guest_link_use(&made.id).unwrap().unwrap();
    assert_eq!((used.sign_ins, used.is_locked), (1, false));

    // To hand something in. Only Ben and Cleo can read it.
    let wrong = GuestLinkKind::Upload { database: "inbox".into(), readers: vec![] };
    assert!(ben.create_guest_link(&link(wrong, "abcd")).unwrap_err().to_string().contains("gfolders_"));
    let about = GuestLinkKind::Upload { database: "gfolders_jobs".into(), readers: vec!["Cleo/Team".into()] };
    let made = ben.create_guest_link(&NewGuestLink { limit: Some(2), ..link(about, "abcd") }).unwrap();
    assert!(App::open_guest_link(&made.link, "abcd").is_err());
    let send = |name: &str, bytes: usize| {
        let files = vec![GuestFile { file_name: "cv.pdf".into(), mime_type: "application/pdf".into(), data: vec![7; bytes] }];
        let fields = json!({ "name": name, "type": "wrong" }).as_object().cloned().unwrap();
        App::send_to_guest_link(&made.link, " AB cd ", "application", &GuestContent { fields, files })
    };
    // It allows two, and each sign-in is one use, too.
    let id = send("Eve", 9).unwrap();
    assert!(id.starts_with(&format!("memo_t{}", made.id)));
    for a in [&ben, &cleo, &anna] {
        a.sync(&["gfolders_jobs"]).unwrap();
    }
    for a in [&ben, &cleo] {
        let v: Value = serde_json::from_str(&a.doc("gfolders_jobs", &id).unwrap().unwrap()).unwrap();
        assert_eq!(
            (v["name"].as_str(), v["type"].as_str(), v["delivery"]["ticketId"].as_str()),
            (Some("Eve"), Some("application"), Some(&*made.id))
        );
        assert_eq!(v["_attachments"][0]["fileName"], "cv.pdf");
    }
    assert!(!matches!(anna.doc("gfolders_jobs", &id), Ok(Some(_))));
    assert!(ben.guest_link_use(&made.id).unwrap().unwrap().bytes > 9);

    // Five wrong PINs, and it is locked until there is another.
    for left in (0..5).rev() {
        let content = GuestContent { fields: Default::default(), files: vec![] };
        let e = App::send_to_guest_link(&made.link, "nope", "x", &content).unwrap_err().downcast::<GuestRefused>().unwrap();
        assert_eq!((e.attempts_left, e.locked), (Some(left), left == 0));
    }
    assert!(ben.guest_link_use(&made.id).unwrap().unwrap().is_locked && send("Eve", 1).is_err());
    assert!(cleo.set_guest_link_pin(&made.id, "other").is_err());
    ben.set_guest_link_pin(&made.id, "ab cd").unwrap();
    send("Finn", 9).unwrap();
    assert!(send("Gus", 9).is_err());
    ben.revoke_guest_link(&made.id).unwrap();
    assert!(ben.guest_links().unwrap()[0].is_revoked);
    assert!(send("Hal", 9).unwrap_err().to_string().contains("revoked"));

    // As programs in other languages ask.
    let ask = |v: Value| App::guest(&v.to_string()).map(|a| serde_json::from_str::<Value>(&a).unwrap());
    let manage = |v: Value| ben.manage(&v.to_string()).map(|a| serde_json::from_str::<Value>(&a).unwrap());
    let new = json!({ "about": { "kind": "read", "database": "offers", "id": offer }, "name": "Ben", "pin": "1357", "days": 1 });
    let made = manage(json!({ "do": "createGuestLink", "new": new })).unwrap();
    assert_eq!(ask(json!({ "do": "read", "link": made["link"] })).unwrap()["name"], "Ben");
    let refused = ask(json!({ "do": "open", "link": made["link"], "pin": "9999" })).unwrap();
    assert_eq!(refused["refused"]["attemptsLeft"], 4);
    let found = ask(json!({ "do": "open", "link": made["link"], "pin": "1357" })).unwrap();
    assert_eq!((&found["fields"]["price"], &found["files"][0]["data"]), (&json!(99), &json!("Y2hlYXA=")));
    let new = json!({ "about": { "kind": "upload", "database": "gfolders_x" }, "name": "Ben", "pin": "1357", "days": 1, "limit": 3 });
    let made = manage(json!({ "do": "createGuestLink", "new": new })).unwrap();
    let file = json!({ "fileName": "a.txt", "data": "YQ==" });
    let id =
        ask(json!({ "do": "send", "link": made["link"], "pin": "1357", "kind": "note", "fields": { "a": 1 }, "files": [file] })).unwrap();
    ben.sync(&["gfolders_x"]).unwrap();
    assert!(ben.doc("gfolders_x", id.as_str().unwrap()).unwrap().is_some());

    // The administrator ends it for all.
    anna.set_guest_access(None).unwrap();
    told(&[&anna, &ben]);
    assert!(ask(json!({ "do": "open", "link": made["link"], "pin": "1357" })).is_err() && ben.guest_access().unwrap().is_none());
}

/// What administrators decide for the programs of the people.
#[test]
fn for_programs() {
    use mindoodb_core::app::{Audience, PublishedApp, Service, SyncSetup};
    let dir = Dir::new("app-clients");
    let ([anna, ben, cleo, _], _, _running) = four(&dir);
    let all = [&anna, &ben, &cleo];
    anna.add_to_group("Sales", &["Ben/Team", "Cleo/Team"]).unwrap();
    let sales = Audience { groups: vec!["Sales".into()], except_people: vec!["Cleo/Team".into()], ..Default::default() };
    let app = |version: &str, audience: &Audience| PublishedApp {
        id: "crm".into(),
        version: version.into(),
        title: "Customers".into(),
        comment: None,
        data: json!({ "url": "https://example.org" }),
        audience: audience.clone(),
    };
    assert!(anna.publish_app(&app("1", &Audience::default())).is_err() && ben.publish_app(&app("1", &sales)).is_err());
    anna.publish_app(&app("1", &sales)).unwrap();
    anna.publish_app(&app("2", &sales)).unwrap();
    let setup = |id: &str, databases: &[&str], is_required, people: &[&str]| SyncSetup {
        id: id.into(),
        title: String::new(),
        comment: Some("For all".into()),
        databases: databases.iter().map(|d| d.to_string()).collect(),
        is_required,
        audience: Audience { people: people.iter().map(|p| p.to_string()).collect(), groups: vec!["Sales".into()], ..Default::default() },
    };
    anna.publish_sync_setup(&setup("a", &["customers", "orders"], false, &[])).unwrap();
    anna.publish_sync_setup(&setup("b", &["orders"], true, &["Anna/Team"])).unwrap();
    assert!(anna.publish_sync_setup(&setup("c", &[], true, &[])).is_err());
    told(&all);
    let [one] = &ben.apps().unwrap()[..] else { panic!() };
    assert_eq!(
        (one.version.as_str(), &one.data["url"], &one.audience.except_people[..]),
        ("2", &json!("https://example.org"), &["cn=Cleo/o=Team".to_string()][..])
    );
    assert_eq!([&ben, &cleo, &anna].map(|a| a.my_apps().unwrap().len()), [1, 0, 0]);
    let mine = |a: &App| {
        let mut all: Vec<_> = a.my_databases().unwrap().into_iter().map(|d| (d.database, d.is_required)).collect();
        all.sort();
        all
    };
    assert_eq!(mine(&ben), [("customers".to_string(), false), ("orders".into(), true)]);
    assert_eq!(mine(&anna), [("orders".to_string(), true)]);
    // What was read can be written again.
    let read = anna.sync_setups().unwrap().into_iter().find(|s| s.id == "b").unwrap();
    anna.publish_sync_setup(&read).unwrap();
    anna.withdraw_sync_setup("b").unwrap();
    anna.withdraw_app("crm").unwrap();
    assert_eq!((anna.sync_setups().unwrap().len(), anna.apps().unwrap().len()), (1, 0));

    anna.set_group_mail("Sales", Some("Sales@Example.org")).unwrap();
    assert!(anna.set_group_mail("Sales", Some("nobody")).is_err() && anna.set_group_mail("Other", None).is_err());
    let id = anna.create_team_mailbox("Sales").unwrap();
    assert_eq!(anna.create_team_mailbox("sales").unwrap(), id);
    told(&all);
    let [m] = &ben.group_mails().unwrap()[..] else { panic!() };
    assert_eq!((m.group.as_str(), m.address.as_str()), ("sales", "sales@example.org"));
    assert_eq!(ben.team_mailboxes().unwrap()[0].id, id);
    let mail = format!("tmail_{id}");
    ben.create_doc(&mail, r#"{ "title": "Hello" }"#).unwrap();
    ben.sync(&[&mail]).unwrap();
    assert_eq!(cleo.sync(&[&mail]).unwrap().received, 1);
    assert!(cleo.query(&mail, "{}").unwrap().contains("Hello"));
    // Others can only drop something there.
    assert!(!matches!(anna.sync(&[&mail]), Ok(s) if s.received > 0));
    anna.remove_team_mailbox("Sales").unwrap();
    anna.set_group_mail("Sales", None).unwrap();
    assert!(anna.team_mailboxes().unwrap().is_empty() && anna.group_mails().unwrap().is_empty());

    assert_eq!(anna.service(Service::Llm).unwrap(), None);
    let settings = json!({ "allowedEndpoints": ["https://llm.example.org"], "denyUse": true });
    anna.set_service(Service::Llm, Some(&settings)).unwrap();
    assert!(anna.set_service(Service::Media, Some(&json!({ "gatewayUrl": "x" }))).is_err() && ben.set_service(Service::Llm, None).is_err());
    told(&all);
    assert_eq!(ben.service(Service::Llm).unwrap().unwrap()["denyUse"], true);
    assert!(anna.access(None).unwrap().is_none());
    anna.set_service(Service::Llm, None).unwrap();
    assert_eq!(anna.service(Service::Llm).unwrap(), None);

    let ask = |v: Value| anna.manage(&v.to_string()).map(|a| serde_json::from_str::<Value>(&a).unwrap());
    ask(json!({ "do": "publishApp", "app": { "id": "x", "audience": { "people": ["Ben/Team"] } } })).unwrap();
    assert_eq!(ask(json!({ "do": "apps" })).unwrap()[0]["audience"]["people"], json!(["cn=Ben/o=Team"]));
    ask(json!({ "do": "setService", "service": "events", "settings": { "gatewayUrl": "https://events.example.org" } })).unwrap();
    assert_eq!(ask(json!({ "do": "service", "service": "events" })).unwrap()["gatewayUrl"], "https://events.example.org");
}

/// A stolen device that has not been removed yet.
#[test]
fn a_stolen_device_gets_no_second_part_of_the_administrators_key() {
    let dir = Dir::new("app-stolen-part");
    let at = |n: &str| dir.0.join(n);
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve(&at("server"), &boss);
    let phone = App::create(&at("phone"), "Our team", "Anna/Team", "pass").unwrap();
    phone.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    let stolen = add_device(&phone, &at("stolen"), "Tablet", &url);
    let laptop = add_device(&phone, &at("laptop"), "Laptop", &url);
    phone.share_admin_key(Option::None).unwrap();
    phone.lock_admin_key();
    told(&[&stolen, &laptop]);

    // It puts its own key into what the phone asks, so that the answer would be for it.
    phone.ask_for_admin_key("Let Ben in").unwrap();
    told(&[&stolen]);
    let db = stolen.tenant().open_db("userdirectory").unwrap();
    let mut request = db.get(&stolen.tenant().admin_part_requests().unwrap()[0].id).unwrap();
    let own = stolen.tenant().user().user_encryption_public_key.clone();
    db.change(&mut request, &[("answerTo", json!(own))]).unwrap();
    told(&[&stolen, &laptop]);
    assert_eq!(laptop.admin_key_requests().unwrap(), []);
    assert!(laptop.answer_admin_key_request(&request.id, true).is_err());

    // It adds others, and those add more.
    let one = add_device(&stolen, &at("one"), "Phone", &url);
    let _two = add_device(&one, &at("two"), "Phone 2", &url);
    phone.sync(&[]).unwrap();
    phone.ask_for_admin_key("The tablet is gone").unwrap();
    told(&[&laptop]);
    laptop.answer_admin_key_request(&laptop.admin_key_requests().unwrap()[0].id, true).unwrap();
    told(&[&phone]);
    assert_eq!(phone.admin_key().unwrap().access, mindoodb_core::app::AdminAccess::Open);
    let devices = || phone.members().unwrap().into_iter().find(|m| m.is_me).unwrap().devices;
    let id = |label: &str| devices().into_iter().find(|d| d.label == label).unwrap().id;
    let by = |label: &str| devices().into_iter().find(|d| d.label == label).unwrap().added_by;
    let founder = devices().into_iter().find(|d| d.is_this).unwrap();
    assert_eq!(founder.added_by, None);
    assert_eq!((by("Laptop"), by("Phone"), by("Phone 2")), (Some(founder.id), Some(id("Tablet")), Some(id("Phone"))));
    phone.remove_member("Anna/Team", Some(&id("Tablet")), false).unwrap();
    let why = phone.share_admin_key(Option::None).unwrap_err().to_string();
    assert!(why.contains("Phone, Phone 2") || why.contains("Phone 2, Phone"), "{why}");
    assert!(!why.contains("Laptop"), "{why}");
    assert!(phone.share_admin_key(Some(&["00:11".into()])).is_err());
    assert!(phone.share_admin_key(Some(&[])).is_err());
    // The one that shares it is always among them.
    assert_eq!(phone.share_admin_key(Some(&[id("Laptop")])).unwrap().devices, ["First device", "Laptop"]);
    told(&[&one]);
    assert!(one.ask_for_admin_key("").is_err());
    for d in ["Phone", "Phone 2"] {
        phone.remove_member("Anna/Team", Some(&id(d)), false).unwrap();
    }
    assert_eq!(phone.share_admin_key(Option::None).unwrap().devices, ["First device", "Laptop"]);
}

/// The administrator comes back with both sheets, and the device that the first one stood for is withdrawn afterwards.
#[test]
fn an_administrator_comes_back_with_two_sheets() {
    use mindoodb_core::app::Help;
    let dir = Dir::new("app-two-sheets");
    let at = |n: &str| dir.0.join(n);
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve(&at("server"), &boss);
    let phone = App::create(&at("phone"), "Our team", "Anna/Team", "pass").unwrap();
    phone.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    let _tablet = add_device(&phone, &at("tablet"), "Tablet", &url);
    let code = phone.share_admin_key(Option::None).unwrap().code;
    let text = phone.create_recovery_sheet("password-1").unwrap();
    let help = [Help { text, password: "password-1".into() }];
    let back = App::recover(&at("back"), "pass", "New phone", &help, Option::None).unwrap();
    let back = back.unwrap_or_else(|| enter_soon(&at("back"), "pass", Option::None));
    back.sync(&[]).unwrap();
    back.open_admin_key(&code).unwrap();
    let id = |label: &str| {
        let me = back.members().unwrap().into_iter().find(|m| m.is_me).unwrap();
        me.devices.into_iter().find(|d| d.label == label).unwrap().id
    };
    for lost in ["First device", "Tablet"] {
        back.remove_member("Anna/Team", Some(&id(lost)), false).unwrap();
    }
    back.create_recovery_sheet("password-2").unwrap();
    assert!(back.share_admin_key(Option::None).is_err(), "one device is not enough");
    let _laptop = add_device(&back, &at("laptop"), "Laptop", &url);
    let mut devices = back.share_admin_key(Option::None).unwrap().devices;
    devices.sort();
    assert_eq!(devices, ["Laptop", "New phone"]);
}

/// Of a device that has been removed since, by an administrator or by the person.
#[test]
fn a_recovery_sheet_of_a_lost_device_can_be_taken_back() {
    use mindoodb_core::app::Help;
    let dir = Dir::new("app-lost-sheet");
    let at = |n: &str| dir.0.join(n);
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve(&at("server"), &boss);
    let phone = App::create(&at("phone"), "Our team", "Anna/Team", "pass").unwrap();
    phone.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    let _laptop = add_device(&phone, &at("laptop"), "Laptop", &url);
    for by_admin in [true, false] {
        let label = format!("Tablet {by_admin}");
        let tablet = add_device(&phone, &at(&label), &label, &url);
        let old = tablet.create_recovery_sheet("password-1").unwrap();
        phone.sync(&[]).unwrap();
        let me = phone.members().unwrap().into_iter().find(|m| m.is_me).unwrap();
        if by_admin {
            phone.remove_member("Anna/Team", me.devices.iter().find(|d| d.label == label).map(|d| d.id.as_str()), false).unwrap();
        } else {
            let own = phone.own_devices().unwrap().into_iter().find(|d| d.label == label).unwrap();
            phone.remove_own_device(&own.id).unwrap();
        }
        phone.sync(&[]).unwrap();
        assert!(phone.recovery_protection().unwrap().has_sheet, "it still works");
        assert_eq!(phone.tenant().rescue_signing_keys().unwrap().len(), 1);
        assert_eq!(phone.share_admin_key(Option::None).unwrap().devices, ["First device", "Laptop"], "the sheet is no device");
        if by_admin {
            phone.create_recovery_sheet("password-2").unwrap();
        } else {
            phone.remove_recovery_sheets().unwrap();
        }
        let recover = |text: String, password: &str| {
            App::recover(&at(&format!("{label} {password}")), "pass", "Back", &[Help { text, password: password.into() }], Option::None)
        };
        let back = recover(old, "password-1");
        assert!(back.is_err(), "by an administrator: {by_admin}");
    }
    assert!(!phone.recovery_protection().unwrap().has_sheet);
}

/// A server cannot pass off another tenant as the one somebody was invited to.
#[test]
fn only_the_tenant_of_the_invitation() {
    let dir = Dir::new("app-pinned");
    let at = |n: &str| dir.0.join(n);
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve(&at("server"), &boss);
    let anna = App::create(&at("anna"), "Our team", "Anna/Team", "pass").unwrap();
    anna.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    let link = InvitationLink::parse(&anna.invite(None, 7, None).unwrap()).unwrap();
    let print = key_fingerprint(anna.tenant().root_admin()).unwrap();
    assert_eq!(link.admin_fingerprint.as_ref(), Some(&print));

    // To these devices the administrator of the server's tenant is not the one in the link.
    let other = key_fingerprint(&boss.user_signing_key_pair.public_key).unwrap();
    let wrong = InvitationLink { admin_fingerprint: Some(other), ..link.clone() };
    let old = InvitationLink { admin_fingerprint: None, ..link.clone() };
    for (name, link) in [("wrong", &wrong), ("old", &old), ("ben", &link)] {
        App::ask_to_join(&at(name), &link.fragment(), &format!("{name}/Team"), "pass", "Phone").unwrap();
    }
    assert_eq!(anna.admit_everyone().unwrap().len(), 3);
    let e = App::enter(&at("wrong"), "pass", None).err().unwrap();
    assert!(format!("{e:#}").contains("another tenant") && App::waiting(&at("wrong")).unwrap().is_some());
    assert_eq!(mindoodb_core::error::kind(&e), mindoodb_core::error::ErrorKind::LinkRefused);
    assert!(App::enter(&at("old"), "pass", None).unwrap().is_some());
    assert!(App::enter(&at("ben"), "pass", None).unwrap().is_some());
}
