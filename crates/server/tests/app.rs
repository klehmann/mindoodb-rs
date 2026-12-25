//! The interface for native apps, `core::app`, on two devices and a real server.
use mdb_server::{http, hub::Hub};
use mindoodb_core::app::App;
use mindoodb_core::invitations::{LinkKind, NewInvitation};
use mindoodb_core::rpc::loopback::Loopback;
use mindoodb_core::rpc::{Endpoint, PeerStore};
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
    anna.tenant().publish_to_server(&as_boss, &admin, anna.admin()).unwrap();
    let invitation = anna.tenant().create_invitation(anna.admin().unwrap(), &NewInvitation::new(LinkKind::Open, &url)).unwrap();
    let first = anna.sync(&[]).unwrap();
    assert!(first.sent > 0 && first.refused == 0, "{first:?}");

    // Another device gets in with a link.
    let link = invitation.link(anna.tenant().id(), None, None).unwrap().fragment();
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

/// A tenant goes to a server and others join, with nothing but what the packages have.
#[test]
fn a_team() {
    let dir = Dir::new("app-team");
    let (one, two) = (dir.0.join("one"), dir.0.join("two"));
    let boss = PrivateUserId::create("cn=boss/o=team", "boss-pass").unwrap();
    let (url, _running) = serve(&dir.0.join("server"), &boss);
    let anna = App::create(&one, "Our team", "cn=anna/o=team", "anna-pass").unwrap();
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
    let link = anna.invite(None, 1).unwrap();
    App::ask_to_join(&dir.0.join("two"), &link, "Ben/Team", "ben-pass", "Phone").unwrap();
    anna.admit_everyone().unwrap();
    let ben = Arc::new(App::enter(&dir.0.join("two"), "ben-pass").unwrap().unwrap());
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
    let admin = anna.admin().unwrap();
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
