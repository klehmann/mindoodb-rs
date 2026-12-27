//! Sessions without a server. With one, the tests of the Kotlin client say more.
use mindoodb_jvm::{Code, Root, Session, Tell};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Duration;

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("mindoodb-jvm-{name}-{}", mindoodb_core::ids::object_id()));
        Self(dir)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}
type Told = Receiver<(String, String, Value)>;
fn open(root: &Root, tenant: &str, user: &str, password: &str, dbs: &[&str]) -> anyhow::Result<(Session, Told)> {
    let (to, told) = channel();
    let to = std::sync::Mutex::new(to);
    let tell: Arc<Tell> = Arc::new(move |id: &str, event: &str, v: Value| _ = to.lock().unwrap().send((id.into(), event.into(), v)));
    let p = json!({ "tenantId": tenant, "userId": user, "password": password, "databases": dbs });
    Ok((root.open(&p, tell)?, told))
}
fn tenant(root: &Root, id: &str) -> Value {
    let p = json!({
        "tenantId": id, "tenantLabel": "Test", "adminName": "cn=admin", "adminPassword": "root", "userName": "cn=alice",
        "userPassword": "pw", "databases": ["notes"],
    });
    root.call("tenant.create", &p).unwrap()
}
fn code(r: anyhow::Result<impl Sized>) -> Code {
    Code::of(&r.err().expect("this has to fail"))
}
fn next(told: &Told, event: &str) -> Value {
    loop {
        let (_, e, v) = told.recv_timeout(Duration::from_secs(20)).expect(event);
        if e == event {
            return v;
        }
    }
}

#[test]
fn documents_and_what_is_told_about_them() {
    let dir = Dir::new("docs");
    let root = Root::new(&dir.0);
    let t = tenant(&root, "tenant-a");
    assert_eq!((t["userId"].as_str(), t["adminUserId"].as_str()), (Some("cn=alice"), Some("cn=admin")));
    assert!(root.call("tenant.create", &json!({ "tenantId": "x" })).is_err());
    // What is in a directory is never overwritten.
    let again = |id: &str| {
        let p = json!({ "tenantId": id, "adminName": "cn=a", "adminPassword": "a", "userName": "cn=alice", "userPassword": "pw" });
        code(root.call("tenant.create", &p))
    };
    assert_eq!(again("tenant-a"), Code::BadRequest);
    let lost = tenant(&root, "lost")["envDir"].as_str().unwrap().to_string();
    std::fs::remove_file(format!("{lost}/account.json")).unwrap();
    assert_eq!(again("lost"), Code::BadRequest);
    assert!(Path::new(&lost).join("data").exists());
    assert_eq!(code(open(&root, "tenant-a", "cn=alice", "wrong", &["notes"])), Code::NotAuthorized);
    assert_eq!(code(open(&root, "tenant-a", "cn=bob", "pw", &["notes"])), Code::NotAuthorized);
    let (s, told) = open(&root, "tenant-a", "cn=alice", "pw", &["notes"]).unwrap();
    // The same person a second time, with what is open already.
    assert_eq!(code(open(&root, "tenant-a", "cn=alice", "wrong", &["notes"])), Code::NotAuthorized);
    let (other, _) = open(&root, "tenant-a", "cn=alice", "pw", &["notes"]).unwrap();

    let call = |m: &str, p: Value| s.call(m, &p).unwrap_or_else(|e| panic!("{m}: {e:#}"));
    call("db.liveQuery.start", json!({ "db": "notes", "subscriptionId": "q", "query": { "fields": ["title"] } }));
    assert_eq!(next(&told, "query-result")["rows"], json!([]));
    call("changes.iterateSince", json!({ "db": "notes", "subscriptionId": "c", "cursor": null }));
    next(&told, "caught-up");
    let d = call(
        "documents.create",
        json!({ "db": "notes", "options": { "id": "note_1", "initialValues": { "title": "One", "n": 1,
        "state": { "$mindoo": "atomic", "value": "open" }, "hits": { "$mindoo": "counter", "value": 2 }, "tags": ["a", "b"] } } }),
    );
    assert_eq!((d["id"].as_str(), d["data"]["title"].as_str()), (Some("note_1"), Some("One")));
    // In either order.
    let (mut row, mut change) = (false, false);
    while !(row && change) {
        let (_, e, v) = told.recv_timeout(Duration::from_secs(20)).unwrap();
        row |= e == "query-result" && v["rows"][0]["fields"]["title"] == "One";
        change |= e == "change" && v["doc"]["data"]["title"] == "One";
    }
    let got = call("documents.get", json!({ "db": "notes", "docId": "note_1", "options": { "fieldTypes": true } }));
    assert_eq!(got["fieldTypes"], json!({ "/state": "atomic", "/hits": "counter" }));
    let base = got["heads"].clone();
    let ops = json!([
        { "op": "textSplice", "path": ["title"], "index": 3, "deleteCount": 0, "insert": "!" }, { "op": "increment", "path": ["hits"], "delta": 3 },
        { "op": "listInsert", "path": ["tags"], "index": 1, "values": ["x"] }, { "op": "merge", "value": { "m": true } }, { "op": "unset", "path": ["n"] },
    ]);
    let r = call("documents.update", json!({ "db": "notes", "docId": "note_1", "baseHeads": base, "operations": ops }));
    assert_eq!(r["conflictExpected"], false);
    let r = call(
        "documents.update",
        json!({ "db": "notes", "docId": "note_1", "baseHeads": base, "operations": [{ "op": "set", "path": ["late"], "value": 1 }] }),
    );
    assert_eq!(r["conflictExpected"], true);
    let now = other.call("documents.get", &json!({ "db": "notes", "docId": "note_1" })).unwrap()["data"].clone();
    assert_eq!((&now["title"], &now["hits"], &now["tags"]), (&json!("One!"), &json!(5), &json!(["a", "x", "b"])));
    assert_eq!((&now["m"], &now["late"], now.get("n")), (&json!(true), &json!(1), None));
    let wrong = |ops: Value| code(s.call("documents.update", &json!({ "db": "notes", "docId": "note_1", "operations": ops })));
    assert_eq!(wrong(json!([{ "op": "fly" }])), Code::BadRequest);

    assert_eq!(call("documents.listHistory", json!({ "db": "notes", "docId": "note_1" }))["history"].as_array().unwrap().len(), 4);
    let deleted = json!({ "db": "notes", "docId": "note_1" });
    call("documents.delete", deleted.clone());
    assert_eq!(code(s.call("documents.get", &deleted)), Code::NotFound);
    assert_eq!(call("documents.listDeleted", json!({ "db": "notes" }))["ids"], json!(["note_1"]));
    call("documents.undelete", deleted.clone());
    call("documents.get", deleted);
    assert_eq!(code(s.call("documents.list", &json!({ "db": "others" }))), Code::BadRequest);
    assert_eq!(code(s.call("fly", &json!({}))), Code::BadRequest);
    assert_eq!(code(s.call("db.query", &json!({ "db": "notes", "query": { "text": { "query": "x" } } }))), Code::FulltextNotEnabled);
    assert_eq!(code(s.call("session.refresh", &json!({}))), Code::BadRequest);

    s.close();
    assert_eq!(code(s.call("session.listDatabases", &json!({}))), Code::SessionClosed);
    // Not of the other session.
    other.call("documents.list", &json!({ "db": "notes" })).unwrap();
    // The threads of the subscriptions end as well, and with them everything is let go.
    assert_eq!(root.open_count(), 1);
    drop((s, other));
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while root.open_count() > 0 {
        assert!(std::time::Instant::now() < until, "something still holds it");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn pages_of_changes() {
    let dir = Dir::new("changes");
    let root = Root::new(&dir.0);
    tenant(&root, "t");
    let (s, _told) = open(&root, "t", "cn=alice", "pw", &["notes"]).unwrap();
    let new = |prefix: &str| s.call("documents.create", &json!({ "db": "notes", "options": { "idPrefix": prefix } })).unwrap();
    for i in 0..5 {
        new(if i % 2 == 0 { "inv" } else { "other" });
    }
    let read = |cursor: &Value, prefix: Option<&str>| {
        s.call("changes.read", &json!({ "db": "notes", "cursor": cursor, "limit": 2, "idPrefix": prefix, "metadataOnly": true })).unwrap()
    };
    for (prefix, n) in [(None, 5), (Some("inv"), 3)] {
        let (mut at, mut found) = (Value::Null, 0);
        loop {
            let page = read(&at, prefix);
            found += page["changes"].as_array().unwrap().len();
            at = page["cursor"].clone();
            if page["done"] == true {
                break;
            }
        }
        assert_eq!(found, n);
        assert_eq!(s.call("changes.count", &json!({ "db": "notes", "cursor": at, "idPrefix": prefix })).unwrap()["count"], 0);
        assert_eq!(s.call("changes.count", &json!({ "db": "notes", "idPrefix": prefix })).unwrap()["count"], n);
    }
    // One that the former client gave out means nothing here.
    assert_eq!(read(&json!({ "changeSeq": 4, "docId": "x" }), None)["done"], false);
}

#[test]
fn views_and_navigators() {
    let dir = Dir::new("views");
    let root = Root::new(&dir.0);
    tenant(&root, "t");
    let (s, told) = open(&root, "t", "cn=alice", "pw", &["notes"]).unwrap();
    let call = |m: &str, p: Value| s.call(m, &p).unwrap_or_else(|e| panic!("{m}: {e:#}"));
    let add =
        |kind: &str, n: i64| call("documents.create", json!({ "db": "notes", "options": { "initialValues": { "kind": kind, "n": n } } }));
    for n in 1..=3 {
        add("a", n);
    }
    add("b", 9);
    let definition = json!({ "columns": [
        { "name": "kind", "title": "Kind", "isCategory": true, "sorting": "ascending" },
        { "name": "n", "title": "N", "sorting": "descending", "totalMode": "sum" },
    ] });
    let nav = call("view.openNavigator", json!({ "db": "notes", "definition": definition, "navigatorOptions": { "expandAll": true } }))
        ["navigatorId"]
        .clone();
    let go = |m: &str, args: Value| call("nav.call", json!({ "navigatorId": nav, "method": m, "args": args }))["result"].clone();
    let all = go("readForward", json!([]));
    assert_eq!(all.as_array().unwrap().len(), 6);
    assert_eq!((&all[0]["categoryValue"], &all[0]["columnValues"]["n"], &all[0]["descendantCount"]), (&json!("a"), &json!(6), &json!(3)));
    assert_eq!((&all[1]["position"], &all[1]["columnValues"]["n"]), (&json!("1.1"), &json!(3)));
    assert_eq!(go("readForward", json!([2, 1])).as_array().unwrap()[..], all.as_array().unwrap()[1..3]);
    assert_eq!(go("readBackward", json!([1]))[0], all[5]);
    let (origin, id) = (all[1]["origin"].clone(), all[1]["docId"].clone());
    go("select", json!([origin, id, true]));
    assert_eq!((go("isSelected", json!([origin, id])), go("isSelected", json!([origin, all[2]["docId"]]))), (json!(true), json!(false)));
    assert_eq!(go("readSelected", json!([])).as_array().unwrap().len(), 2);
    go("collapsePos", json!(["1"]));
    assert_eq!(go("readForward", json!([])).as_array().unwrap().len(), 3);
    assert_eq!(go("gotoPos", json!(["2.1"]))["columnValues"]["n"], 9);
    assert_eq!(go("gotoNext", json!([])), Value::Null);

    call("nav.subscribe", json!({ "navigatorId": nav, "subscriptionId": "v" }));
    add("c", 1);
    next(&told, "view-changed");
    assert_eq!(go("readForward", json!([])).as_array().unwrap().len(), 5);
    call("nav.dispose", json!({ "navigatorId": nav }));
    assert_eq!(code(s.call("nav.call", &json!({ "navigatorId": nav, "method": "gotoFirst" }))), Code::NotFound);
}

#[test]
fn files() {
    let dir = Dir::new("files");
    let root = Root::new(&dir.0);
    tenant(&root, "t");
    let (s, _told) = open(&root, "t", "cn=alice", "pw", &["notes"]).unwrap();
    let doc = s.call("documents.create", &json!({ "db": "notes" })).unwrap()["id"].clone();
    let bytes: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
    let p = json!({ "db": "notes", "docId": doc, "fileName": "a.bin", "mimeType": "application/x" });
    let w = s.write(&p).unwrap();
    bytes.chunks(64 * 1024).for_each(|c| w.write(c.into()).unwrap());
    let done = w.finish().unwrap();
    assert_eq!((&done["attachment"]["size"], done["heads"].as_array().unwrap().len()), (&json!(700_000), 1));
    let dropped = s.write(&json!({ "db": "notes", "docId": doc, "fileName": "b.bin" })).unwrap();
    dropped.write(vec![1]).unwrap();
    dropped.cancel();
    assert_eq!(s.call("attachments.list", &p).unwrap()["attachments"], json!([done["attachment"]]));
    let read = |from: u64| {
        let r = s.read(&json!({ "db": "notes", "docId": doc, "fileName": "a.bin", "startOffset": from })).unwrap();
        std::iter::from_fn(|| r.next().unwrap()).flatten().collect::<Vec<u8>>()
    };
    assert!(read(0) == bytes && read(300_001) == bytes[300_001..]);
    assert_eq!(code(s.read(&json!({ "db": "notes", "docId": doc, "fileName": "none" }))), Code::NotFound);
    s.call("attachments.remove", &p).unwrap();
    assert_eq!(s.call("attachments.list", &p).unwrap()["attachments"], json!([]));
}

#[test]
fn joining_without_a_server() {
    let dir = Dir::new("join");
    let root = Root::new(&dir.0);
    let made = tenant(&root, "tenant-join");
    let (s, _told) = open(&root, "tenant-join", "cn=alice", "pw", &["notes"]).unwrap();
    s.call("keybag.createDocKey", &json!({ "keyId": "secret" })).unwrap();
    let bob = root.call("identity.createUser", &json!({ "username": "cn=bob", "password": "bob" })).unwrap()["identity"].clone();
    let request = root.call("identity.createJoinRequest", &json!({ "identity": bob, "label": "Laptop" })).unwrap()["joinRequest"].clone();
    let info = s.call("tenant.inspectJoinRequest", &json!({ "joinRequest": request })).unwrap();
    assert_eq!((&info["username"], &info["hasUserKey"], &info["directoryUser"]["exists"]), (&json!("cn=bob"), &json!(true), &json!(false)));
    let approve = |password: &str, more: Value| {
        let mut p = json!({ "joinRequest": request, "adminPassword": password });
        p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        s.call("tenant.approveJoinRequest", &p)
    };
    assert_eq!(code(approve("wrong", json!({}))), Code::NotAuthorized);
    assert_eq!(code(s.call("tenant.approveJoinRequest", &json!({ "joinRequest": "mdb://x", "adminPassword": "root" }))), Code::BadRequest);
    let key = &made["adminIdentity"]["userSigningKeyPair"]["privateKey"];
    let r = approve("root", json!({ "adminSigningKey": key, "sharedDocKeyIds": ["default", "secret"] })).unwrap();
    assert_eq!(r["pushed"], json!([]));
    let info = s.call("tenant.inspectJoinRequest", &json!({ "joinRequest": request })).unwrap();
    assert_eq!(
        (&info["directoryUser"]["deviceAlreadyGranted"], &info["directoryUser"]["devices"][0]["label"]),
        (&json!(true), &json!("Laptop"))
    );
    let join = json!({ "joinResponse": r["joinResponse"], "user": bob, "password": "bob", "databases": [] });
    assert_eq!(root.call("identity.joinTenant", &join).unwrap()["tenantId"], "tenant-join");
    assert_eq!(code(root.call("identity.joinTenant", &join)), Code::BadRequest);
    let (b, _told) = open(&root, "tenant-join", "cn=bob", "bob", &[]).unwrap();
    let keys = b.call("keybag.listKeys", &json!({})).unwrap()["keys"].to_string();
    assert!(keys.contains("$publicinfos"), "{keys}");
    assert_eq!(code(b.call("tenant.setLabel", &json!({ "label": "Mine", "adminPassword": "bob" }))), Code::NotAuthorized);
    s.call("tenant.setLabel", &json!({ "label": "New", "adminPassword": "root" })).unwrap();
    assert_eq!(s.call("tenant.getLabel", &json!({})).unwrap()["label"], "New");
}

/// `fixtures/former` was made by the Node process, see `make.mjs` there. Its keys are for this only.
#[test]
fn what_the_node_process_kept_goes_on() {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for e in std::fs::read_dir(from).unwrap().map(Result::unwrap) {
            if e.path().is_dir() {
                copy(&e.path(), &to.join(e.file_name()))
            } else {
                _ = std::fs::copy(e.path(), to.join(e.file_name())).unwrap()
            }
        }
    }
    fn files(dir: &Path, out: &mut Vec<(PathBuf, u64)>) {
        for e in std::fs::read_dir(dir).unwrap().map(Result::unwrap) {
            if e.path().is_dir() {
                files(&e.path(), out)
            } else {
                out.push((e.path(), e.metadata().unwrap().len()))
            }
        }
        out.sort();
    }
    let dir = Dir::new("former");
    copy(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/former/data"), &dir.0);
    let root = Root::new(&dir.0);
    let mut before = vec![];
    files(&dir.0, &mut before);
    assert_eq!(code(open(&root, "tenant-old", "cn=alice", "wrong", &["notes"])), Code::NotAuthorized);
    for _ in 0..2 {
        let (s, _told) = open(&root, "tenant-old", "cn=alice", "alice-pw", &["notes"]).unwrap();
        let ids = s.call("documents.list", &json!({ "db": "notes" })).unwrap()["ids"].clone();
        assert_eq!(ids, json!(["note_1", "note_2"]));
        let p = json!({ "db": "notes", "docId": "note_1", "fileName": "hello.txt" });
        let d = s.call("documents.get", &p).unwrap();
        assert_eq!((&d["data"]["title"], &d["attachments"][0]["fileName"]), (&json!("Kept"), &json!("hello.txt")));
        assert_eq!(s.read(&p).unwrap().next().unwrap().unwrap(), b"hello from before");
        assert_eq!(s.call("documents.get", &json!({ "db": "notes", "docId": "note_2" })).unwrap()["data"]["title"], "Secret");
        // The administrator came along.
        s.call("tenant.setLabel", &json!({ "label": "Still here", "adminPassword": "admin-pw" })).unwrap();
    }
    let mut after = vec![];
    files(&dir.0, &mut after);
    assert!(before.iter().all(|f| after.contains(f)), "nothing of the old files changes");
    assert!(!after.iter().any(|(f, _)| f.to_string_lossy().contains("taking-over")));
}
