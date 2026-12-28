//! Direct connections of a program that must not wait, as in a browser: it does a sync in parts and brings the answers itself.
use mdb_server::{direct, http, hub::Hub};
use mindoodb_core::app::{App, Part, SyncRun, Synced, With};
use mindoodb_core::rpc::{self, loopback::Loopback, Endpoint, Line, Question};
use mindoodb_core::user::PrivateUserId;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

#[path = "../../core/tests/common/mod.rs"]
mod common;
use common::*;

/// Over HTTP, and at an endpoint.
fn serve(srv: &std::path::Path, boss: &PrivateUserId) -> (String, String, tokio::runtime::Runtime) {
    std::fs::create_dir_all(srv).unwrap();
    let id = PrivateUserId::create("cn=server", "server-pass").unwrap();
    std::fs::write(srv.join("server.identity.json"), serde_json::to_vec(&id).unwrap()).unwrap();
    let options = http::Options { config_file: Some(srv.join("config.json")), device_requests: 1000, ..Default::default() };
    let who = json!({ "username": boss.username, "publicsignkey": boss.user_signing_key_pair.public_key });
    std::fs::write(srv.join("config.json"), json!({ "capabilities": { "ALL:/system/*": [who] } }).to_string()).unwrap();
    let server = Arc::new(http::Server::new(Hub::open(srv, "server-pass").unwrap(), options).unwrap());
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let endpoint = Arc::new(Loopback::default());
    let ticket = format!("iroh:{}", endpoint.ticket().unwrap());
    direct::start(&server, endpoint, rt.handle().clone()).unwrap();
    rt.spawn(async move { axum::serve(listener, http::router(server)).await.unwrap() });
    (url, ticket, rt)
}
fn boss() -> PrivateUserId {
    PrivateUserId::create("cn=boss", "boss-pass").unwrap()
}
fn titles(app: &App) -> Vec<String> {
    let q = json!({ "sortBy": [{ "field": "title" }], "fields": ["title"] });
    let r: Value = serde_json::from_str(&app.query("notes", &q.to_string()).unwrap()).unwrap();
    r["rows"].as_array().unwrap().iter().map(|r| r["fields"]["title"].as_str().unwrap().to_string()).collect()
}
fn note(app: &App, title: &str) -> String {
    app.create_doc("notes", &json!({ "title": title }).to_string()).unwrap()
}

/// Everything that was asked, by its method.
type Asked = Vec<String>;
fn go_on(app: &App, mut run: SyncRun, bring: &dyn Fn(&Question) -> Result<Vec<u8>, String>) -> (anyhow::Result<Synced>, Asked) {
    let (mut asked, mut last, mut same) = (vec![], None, 0);
    loop {
        match app.sync_part(run, &|_| (), &|| false) {
            Ok(Ok(done)) => return (Ok(done), asked),
            Err(e) => return (Err(e), asked),
            Ok(Err(r)) => run = r,
        }
        if let Some(q) = run.question() {
            let frame: Value = serde_json::from_slice(&q.frame).unwrap();
            asked.push(frame["method"].as_str().unwrap().replace("store.", ""));
            same = if last.as_ref() == Some(&q) { same + 1 } else { 0 };
            assert!(same < 3 && asked.len() < 2000, "it goes in circles: {}", &frame.to_string()[..200]);
            run.answer(bring(&q));
            last = Some(q);
        }
    }
}
/// One stream for each question.
fn over(endpoint: &Arc<Loopback>, q: &Question) -> Result<Vec<u8>, String> {
    let line = Line::new(endpoint.clone(), &q.address);
    let ask = || {
        let s = line.stream()?;
        s.send(&q.frame)?;
        let answer = s.recv(None)?;
        s.close();
        answer.ok_or_else(|| rpc::broken("closed"))
    };
    ask().map_err(|e| e.to_string())
}

#[test]
fn with_a_server() {
    rpc::connect_later();
    let (dir, boss) = (Dir::new("later-server"), boss());
    let (url, ticket, _running) = serve(&dir.0.join("server"), &boss);
    let anna = App::create(&dir.0.join("one"), "Our team", "Anna/Team", "anna-pass").unwrap();
    anna.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    let link = anna.invite(None, 1, None).unwrap();
    App::ask_to_join(&dir.0.join("two"), &link, "Ben/Team", "ben-pass", "Phone").unwrap();
    anna.admit_everyone().unwrap();
    let ben = App::enter(&dir.0.join("two"), "ben-pass", None).unwrap().unwrap();
    // More than one page and one batch.
    let mine: Vec<String> = (0..300).map(|i| note(&anna, &format!("A{i:04}"))).collect();
    let file = anna.add_file("notes", &mine[0], "a.txt", "text/plain", &[7; 700_000]).unwrap();
    (0..20).for_each(|i| _ = note(&ben, &format!("B{i:04}")));

    let me = Arc::new(Loopback::default());
    let bring = |q: &Question| over(&me, q);
    anna.set_server(Some(&ticket)).unwrap();
    ben.set_server(Some(&ticket)).unwrap();
    let (done, asked) = go_on(&anna, anna.start_sync(&["notes"]).unwrap(), &bring);
    let done = done.unwrap();
    assert!(done.sent > 300 && done.refused == 0, "{done:?}");
    let count = |asked: &Asked, m: &str| asked.iter().filter(|a| *a == m).count();
    assert_eq!((count(&asked, "requestChallenge"), count(&asked, "getServerInfo")), (2, 1), "{asked:?}");
    // Each batch goes once.
    assert!((3..=6).contains(&count(&asked, "putEntries")), "{asked:?}");
    assert!(asked.len() < 100, "{}: {asked:?}", asked.len());

    let (done, asked) = go_on(&ben, ben.start_sync(&["notes"]).unwrap(), &bring);
    let done = done.unwrap();
    assert!(done.received > 300 && done.sent >= 20, "{done:?}");
    assert!(asked.len() < 100, "{}: {asked:?}", asked.len());
    assert_eq!((titles(&ben).len(), ben.file("notes", &mine[0], &file).unwrap()), (320, vec![7; 700_000]));
    let (done, _) = go_on(&anna, anna.start_sync(&[]).unwrap(), &bring);
    assert!(done.unwrap().received >= 20);
    assert_eq!(titles(&anna), titles(&ben));
    // Nothing new.
    let (done, asked) = go_on(&anna, anna.start_sync(&[]).unwrap(), &bring);
    assert_eq!((done.unwrap(), count(&asked, "putEntries")), (Synced::default(), 0));

    // One database only.
    note(&anna, "One more");
    let docs = |sending| Part { files: false, sending };
    let (done, _) = go_on(&anna, anna.start_sync_of(With::Server(&ticket), "notes", docs(false), docs(true)).unwrap(), &bring);
    assert!(done.unwrap().sent > 0);
    let (done, _) = go_on(&ben, ben.start_sync_of(With::Server(&ticket), "notes", docs(false), docs(false)).unwrap(), &bring);
    assert!(done.unwrap().received > 0 && titles(&ben).last().is_some_and(|t| t == "One more"));

    // It breaks off somewhere, again and again, and the next sync goes on.
    (0..30).for_each(|i| _ = note(&anna, &format!("C{i:04}")));
    for at in 1..30 {
        let n = std::cell::Cell::new(0);
        let (done, _) = go_on(&anna, anna.start_sync(&[]).unwrap(), &|q| {
            n.set(n.get() + 1);
            if n.get() == at {
                Err("gone".into())
            } else {
                over(&me, q)
            }
        });
        if done.is_ok() {
            assert!(at > 5, "{at}");
            break;
        }
    }
    go_on(&anna, anna.start_sync(&[]).unwrap(), &bring).0.unwrap();
    go_on(&ben, ben.start_sync(&[]).unwrap(), &bring).0.unwrap();
    assert_eq!((titles(&ben).len(), titles(&ben)), (351, titles(&anna)));

    // What is not a sync says so and has done nothing.
    let e = anna.sync(&[]).unwrap_err();
    assert!(e.root_cause().to_string().contains("only be used for a sync"), "{e:#}");
}

#[test]
fn between_devices() {
    let (dir, boss) = (Dir::new("later-devices"), boss());
    let (url, _, running) = serve(&dir.0.join("server"), &boss);
    let anna = App::create(&dir.0.join("one"), "Our team", "Anna/Team", "anna-pass").unwrap();
    anna.publish(&url, Some((&serde_json::to_string(&boss).unwrap(), "boss-pass"))).unwrap();
    let link = anna.invite(None, 1, None).unwrap();
    App::ask_to_join(&dir.0.join("two"), &link, "Ben/Team", "ben-pass", "Phone").unwrap();
    anna.admit_everyone().unwrap();
    let ben = App::enter(&dir.0.join("two"), "ben-pass", None).unwrap().unwrap();
    let (a, b) = ("a".repeat(64), "b".repeat(64));
    anna.start_direct_later(&a, "Anna's browser").unwrap();
    ben.start_direct_later(&b, "Ben's phone").unwrap();
    for app in [&anna, &ben, &anna] {
        app.sync(&[]).unwrap();
    }
    drop(running);
    let d = ben.devices().unwrap().remove(0);
    assert_eq!((d.id.as_str(), d.label.as_str(), d.is_nearby), (a.as_str(), "Anna's browser", false));

    (0..260).for_each(|i| _ = note(&anna, &format!("A{i:04}")));
    (0..30).for_each(|i| _ = note(&ben, &format!("B{i:04}")));
    let to_anna = |q: &Question| {
        assert_eq!(q.address, format!("iroh:{a}"));
        anna.reply_to_device(&b, &q.frame).map_err(|e| e.to_string())
    };
    let (done, asked) = go_on(&ben, ben.start_sync_device(&a, &["notes"]).unwrap(), &to_anna);
    let done = done.unwrap();
    assert!(done.received == 260 && done.sent == 30 && done.refused == 0, "{done:?}");
    assert!(asked.len() < 80, "{}: {asked:?}", asked.len());
    let all: HashSet<String> = titles(&anna).into_iter().collect();
    assert_eq!((all.len(), titles(&anna)), (290, titles(&ben)));

    // Only who belongs to the tenant, and only as long as this device wants it.
    let ask = json!({ "id": 5, "method": "store.getStoreHead", "args": [], "ctx": { "tenantId": anna.tenant().id(), "dbId": "notes" } });
    let said = |peer: &str| serde_json::from_slice::<Value>(&anna.reply_to_device(peer, ask.to_string().as_bytes()).unwrap()).unwrap();
    assert_eq!((&said(&b)["ok"], &said(&b)["id"]), (&json!(true), &json!(5)));
    let no = said(&"c".repeat(64));
    assert_eq!((&no["ok"], &no["status"]), (&json!(false), &json!(403)));
    assert!(ben.start_sync_device(&"c".repeat(64), &[]).is_err());
    anna.stop_direct();
    assert!(anna.reply_to_device(&b, ask.to_string().as_bytes()).is_err());
    let (done, _) = go_on(&ben, ben.start_sync_device(&a, &[]).unwrap(), &to_anna);
    assert!(done.unwrap_err().to_string().contains("not connected directly"));
}
