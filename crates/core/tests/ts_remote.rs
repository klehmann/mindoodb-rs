//! Stores behind a link, and moving to other stores. Ported from
//! `RpcContentAddressedStore.test.ts`, `RpcStoreTenantIntegration.test.ts` and `StoreMigration.test.ts`.
use anyhow::Result;
use mindoodb_core::entry::Entry;
use mindoodb_core::lock::Mutex;
use mindoodb_core::sqlite::Key;
use mindoodb_core::store::{Host, Link, MemoryStores, MovedStores, RemoteStores, SqliteStores, Store, Stores};
use mindoodb_core::tenant::Kind;
use mindoodb_core::{path, Tenant};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};

mod common;
use common::*;

fn entry(doc: &str, id: &str, size: usize, after: &[&str], file: Option<&str>) -> Entry {
    let mut meta = json!({
        "entryType": if file.is_some() { "attachment_chunk" } else { "doc_change" }, "id": id, "contentHash": format!("hash-{id}"),
        "docId": doc, "dependencyIds": after, "createdAt": 1000, "createdByPublicKey": "test-public-key", "decryptionKeyId": "default",
        "signature": "AQID", "originalSize": size, "encryptedSize": size,
    });
    if let Some(f) = file {
        meta["attachmentId"] = json!(f);
    }
    Entry { meta: serde_json::from_value(meta).unwrap(), data: (0..size).map(|i| ((i * 7 + id.len()) % 256) as u8).collect() }
}

/// The host has a thread of its own, like a process that answers one request after the other.
type Request = (Vec<u8>, mpsc::Sender<Vec<u8>>);
struct Pipe {
    requests: Mutex<mpsc::Sender<Request>>,
    calls: AtomicUsize,
    fails_at: AtomicUsize,
}
impl Pipe {
    fn to(host: Host) -> Arc<Self> {
        let (send, requests) = mpsc::channel::<Request>();
        std::thread::spawn(move || requests.iter().for_each(|(q, back)| back.send(host.answer(&q)).unwrap()));
        Arc::new(Self { requests: Mutex::new(send), calls: Default::default(), fails_at: usize::MAX.into() })
    }
}
impl Link for Pipe {
    fn call(&self, request: &[u8]) -> Result<Vec<u8>> {
        let n = self.calls.fetch_add(1, Ordering::Relaxed);
        anyhow::ensure!(n != self.fails_at.load(Ordering::Relaxed), "disk full");
        let (send, answer) = mpsc::channel();
        self.requests.lock().unwrap().send((request.to_vec(), send))?;
        Ok(answer.recv()?)
    }
}
fn stores(dir: &Dir) -> (RemoteStores, Arc<Pipe>) {
    let dir = dir.0.clone();
    let pipe = Pipe::to(Host::new(move |scope| Ok(Box::new(SqliteStores::plain(dir.join(scope))))));
    (RemoteStores::connect(pipe.clone(), "tenant-test").unwrap(), pipe)
}
fn open(s: &RemoteStores, db: &str, kind: Kind) -> Store {
    Store::new(s.open(db, kind).unwrap()).unwrap()
}
fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}
fn ids(all: &[&str]) -> Vec<String> {
    all.iter().map(|s| s.to_string()).collect()
}

// ts: RpcContentAddressedStore › deletes one attachment's chunks on %s
// Instead of an older server that lacks the method: both sides are of one version, see below.
#[test]
fn deletes_the_chunks_of_one_file() {
    let dir = Dir::new("remote-file");
    let mut s = open(&stores(&dir).0, "db1", Kind::Attachments);
    let chunk = |doc, file, id, after: &[&str]| entry(doc, id, 16, after, Some(file));
    let all = [
        chunk("doc-a", "att1", "doc-a_a_att1_1", &[]),
        chunk("doc-a", "att1", "doc-a_a_att1_2", &["doc-a_a_att1_1"]),
        chunk("doc-a", "att2", "doc-a_a_att2_1", &[]),
        chunk("doc-b", "att1", "doc-b_a_att1_1", &[]),
    ];
    s.put(&all).unwrap();
    assert_eq!(s.delete_attachment("doc-a", "att1").unwrap(), 2);
    assert_eq!(sorted(s.all_ids().unwrap()), ["doc-a_a_att2_1", "doc-b_a_att1_1"]);
    assert_eq!(s.delete_attachment("doc-a", "att1").unwrap(), 0);
}

// ts: RpcContentAddressedStore › round-trips entries with payloads and binary metadata
#[test]
fn entries_come_back_as_they_were() {
    let dir = Dir::new("remote-entries");
    let mut s = open(&stores(&dir).0, "db1", Kind::Docs);
    let all = [entry("doc-a", "a1", 20, &[], None), entry("doc-a", "a2", 0, &["a1"], None), entry("doc-b", "b1", 300, &[], None)];
    s.put(&all).unwrap();
    let got = s.get(&ids(&["b1", "missing", "a1", "a2"])).unwrap();
    assert_eq!(got.iter().map(|e| &e.meta.id).collect::<Vec<_>>(), ["b1", "a1", "a2"]);
    for g in &got {
        let e = all.iter().find(|e| e.meta.id == g.meta.id).unwrap();
        assert_eq!((&g.data, &g.meta.signature, &g.meta.dependency_ids), (&e.data, &e.meta.signature, &e.meta.dependency_ids));
    }
}

// ts: RpcContentAddressedStore › forwards queries and optional methods
#[test]
fn questions_reach_the_host() {
    let dir = Dir::new("remote-questions");
    let (at, _) = stores(&dir);
    let (mut s, files) = (open(&at, "db1", Kind::Docs), open(&at, "db1", Kind::Attachments));
    s.put(&[entry("doc-a", "a1", 8, &[], None), entry("doc-a", "a2", 8, &["a1"], None), entry("doc-b", "b1", 8, &[], None)]).unwrap();
    assert_eq!(sorted(s.present(&ids(&["a1", "x", "b1"])).unwrap().into_iter().collect()), ["a1", "b1"]);
    assert_eq!(s.doc_metas("doc-a").unwrap().iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["a1", "a2"]);
    assert_eq!(sorted(s.all_ids().unwrap()), ["a1", "a2", "b1"]);
    assert_eq!(s.resolve("a2", None, None).unwrap(), ["a1", "a2"]);
    let page = s.scan_filtered(None, 2, &Default::default()).unwrap();
    assert_eq!((page.entries.len(), page.more, s.max_order()), (2, true, 3));
    assert!(files.all_ids().unwrap().is_empty());
    s.delete(&ids(&["b1"])).unwrap();
    assert!(s.present(&ids(&["b1"])).unwrap().is_empty());
    let epoch = s.epoch.clone();
    s.clear().unwrap();
    assert!(s.all_ids().unwrap().is_empty() && s.epoch != epoch);
}

// ts: RpcContentAddressedStore › keeps stores apart per scope and database
#[test]
fn databases_and_scopes_are_apart() {
    let dir = Dir::new("remote-apart");
    let (at, pipe) = stores(&dir);
    let other = RemoteStores::connect(pipe, "other").unwrap();
    let mut a = open(&at, "db1", Kind::Docs);
    a.put(&[entry("doc-a", "a1", 8, &[], None)]).unwrap();
    assert!(open(&at, "db2", Kind::Docs).all_ids().unwrap().is_empty());
    assert!(!other.has("db1", Kind::Docs));
    assert!(open(&other, "db1", Kind::Docs).all_ids().unwrap().is_empty());
    assert_eq!(at.db_ids().unwrap().into_iter().collect::<Vec<_>>(), ["db1", "db2"]);
    // Whoever opens the same one sees the same.
    assert_eq!((open(&at, "db1", Kind::Docs).all_ids().unwrap(), a.epoch.clone()), (ids(&["a1"]), open(&at, "db1", Kind::Docs).epoch));
    at.remove("db1").unwrap();
    assert!(!at.has("db1", Kind::Docs) && other.has("db1", Kind::Docs));
}

// ts: RpcContentAddressedStore › puts a batch with one call and skips entries already stored
#[test]
fn a_batch_is_one_call() {
    let dir = Dir::new("remote-batch");
    let (at, pipe) = stores(&dir);
    let mut s = open(&at, "db1", Kind::Docs);
    let all: Vec<Entry> = (0..200).map(|i| entry(&format!("doc-{}", i % 5), &format!("e{i}"), 64, &[], None)).collect();
    let before = pipe.calls.load(Ordering::Relaxed);
    assert_eq!(s.put(&all).unwrap(), 200);
    assert_eq!(pipe.calls.load(Ordering::Relaxed) - before, 1);
    assert_eq!(s.put(&all[..10]).unwrap(), 0);
    assert_eq!(s.all_ids().unwrap().len(), 200);
}

#[test]
fn errors_come_back() {
    let host = Host::new(|scope| match scope {
        "mine" => Ok(Box::new(MemoryStores) as Box<dyn Stores>),
        _ => anyhow::bail!("{scope} is not here"),
    });
    let pipe = Pipe::to(host);
    let connect = |scope| RemoteStores::connect(pipe.clone(), scope);
    assert_eq!(connect("yours").err().unwrap().to_string(), "yours is not here");
    let mine = connect("mine").unwrap();
    assert!(!mine.are_durable());
    assert!(mine.open("../elsewhere", Kind::Docs).err().unwrap().to_string().contains("dbId"));
    // Another version is refused before anything else is read.
    let mut q = vec![];
    mindoodb_core::framing::put_json(&mut q, &json!({ "v": 2, "what": "somethingNew" })).unwrap();
    let a: Value = serde_json::from_slice(&pipe.call(&q).unwrap()[4..]).unwrap();
    assert_eq!(a, json!({ "failed": "the other side speaks version 2, this one 1" }));
    assert!(pipe.call(b"nonsense").is_ok());
}

// ts: RpcStoreTenantIntegration › creates, changes and reads documents and attachments
#[test]
fn a_whole_tenant() {
    let (dir, p) = (Dir::new("remote-tenant"), people());
    let (at, pipe) = stores(&dir);
    let open = |at| Tenant::open(T, admin_pem(), &p.me, PW, bag(), None).unwrap().with_stores(Box::new(at));
    let t = open(at);
    t.register_user(&p.admin_key, &p.me.to_public(), None).unwrap();
    let db = t.open_db("notes").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    let bytes = |n: usize, by: usize| (0..n).map(|i| ((i * by) % 251) as u8).collect::<Vec<u8>>();
    let (payload, kept) = (bytes(1_000_000, 31), bytes(3_000, 7));
    let mut file = None;
    db.edit(&mut doc, |d| {
        d.set(path!["title"], "hello")?;
        file = Some(d.add_attachment("data.bin", "application/octet-stream", &payload[..])?);
        Ok(())
    })
    .unwrap();
    let file = file.unwrap();
    for i in 0..20 {
        db.edit(&mut doc, |d| d.set(path!["counter"], i)).unwrap();
    }
    let again = db.get(&doc.id).unwrap();
    assert_eq!((&again.to_json().unwrap()["title"], &again.to_json().unwrap()["counter"]), (&json!("hello"), &json!(19)));
    assert!(db.read_attachment(&again, &file.attachment_id).unwrap() == payload);
    assert!(db.doc_ids(&[]).unwrap().contains(&doc.id));

    // Freeing one file on this device removes exactly its chunks.
    let mut second = None;
    db.edit(&mut doc, |d| {
        second = Some(d.add_attachment("kept.bin", "application/octet-stream", &kept[..])?);
        Ok(())
    })
    .unwrap();
    let second = second.unwrap();
    let docs_before = db.store().count().unwrap();
    let (chain, kept_chain) = {
        let files = db.files_store().unwrap();
        let files = files.lock().unwrap();
        (files.resolve(&file.last_chunk_id, None, None).unwrap(), files.resolve(&second.last_chunk_id, None, None).unwrap())
    };
    assert!(chain.len() > 1);
    {
        let files = db.files_store().unwrap();
        let mut files = files.lock().unwrap();
        assert_eq!(files.delete_attachment(&doc.id, &file.attachment_id).unwrap(), chain.len());
        assert!(files.present(&chain).unwrap().is_empty());
        assert_eq!(files.delete_attachment(&doc.id, &file.attachment_id).unwrap(), 0);
        assert!(files.missing(&kept_chain).unwrap().is_empty());
    }
    assert_eq!(db.store().count().unwrap(), docs_before);
    assert!(db.read_attachment(&db.get(&doc.id).unwrap(), &second.attachment_id).unwrap() == kept);

    // Somebody else with the same stores, at the same time.
    let two = open(RemoteStores::connect(pipe, "tenant-test").unwrap());
    let theirs = two.open_db("notes").unwrap();
    theirs.edit(&mut theirs.get(&doc.id).unwrap(), |d| d.set(path!["title"], "from the other")).unwrap();
    assert_eq!(db.get(&doc.id).unwrap().to_json().unwrap()["title"], "from the other");
}

// ts: StoreMigration › copies source entries into an empty target once
// ts: StoreMigration › continues on the next start
#[test]
fn moving_to_other_stores() {
    let dir = Dir::new("moved");
    let old = || SqliteStores::plain(dir.0.join("old"));
    let moved = || MovedStores { to: Box::new(SqliteStores::encrypted(dir.0.join("new"), Key::new([3; 32]))), from: Box::new(old()) };
    let at = |s: &dyn Stores, kind| Store::new(s.open("db1", kind).unwrap()).unwrap();
    let name = |i| format!("e{i}");
    let all: Vec<Entry> = (0..450).map(|i| entry("doc-1", &name(i), 4, &[], None)).collect();
    let mut source = at(&old(), Kind::Docs);
    source.put(&all).unwrap();
    {
        // An earlier attempt came this far.
        let mut half = at(&*moved().to, Kind::Docs);
        half.put(&all[..200]).unwrap();
        half.set_meta("copiedUpTo", r#"{"receiptOrder":100,"id":"e99"}"#).unwrap();
    }
    let new = at(&moved(), Kind::Docs);
    let order: Vec<String> = new.scan(None, 1000).unwrap().0.into_iter().map(|m| m.id).collect();
    assert_eq!(order, (0..450).map(name).collect::<Vec<_>>());
    assert_eq!(new.get(&ids(&["e7"])).unwrap()[0].data, all[7].data);
    assert!(at(&moved(), Kind::Attachments).all_ids().unwrap().is_empty());
    drop(new);

    // Later the new one is on its own.
    source.put(&[entry("doc-1", "late", 4, &[], None)]).unwrap();
    assert_eq!(at(&moved(), Kind::Docs).count().unwrap(), 450);
    drop(source);
    moved().remove("db1").unwrap();
    assert!(!moved().has("db1", Kind::Docs) && moved().db_ids().unwrap().is_empty());
}

// ts: StoreMigration › continues on the next call when a batch failed
// ts: StoreMigration › is not assumed when an earlier version completed it: deleted entries stay deleted
// ts: StoreMigration › entries deleted after a completed copy stay deleted, a new target is filled again
#[test]
fn moving_that_fails_in_between() {
    let dir = Dir::new("move-fails");
    let name = |i| format!("d{i:03}_x");
    let all: Vec<Entry> = (0..450).map(|i| entry(&format!("d{i:03}"), &name(i), 4, &[], None)).collect();
    let old = || SqliteStores::plain(dir.0.join("old"));
    Store::new(old().open("db1", Kind::Docs).unwrap()).unwrap().put(&all).unwrap();
    let (mut failed, mut n) = (0, 0);
    // At every call on the way, once each.
    loop {
        let (to, pipe) = stores(&Dir::new(&format!("move-fails-{n}")));
        let moved = MovedStores { to: Box::new(to), from: Box::new(old()) };
        let at = pipe.calls.load(Ordering::Relaxed) + n;
        pipe.fails_at.store(at, Ordering::Relaxed);
        // It can do without the answer to one of them.
        if let Err(e) = moved.open("db1", Kind::Docs) {
            assert!(e.to_string().contains("disk full"), "{e}");
            failed += 1;
        }
        let was_last = pipe.calls.load(Ordering::Relaxed) <= at;
        pipe.fails_at.store(usize::MAX, Ordering::Relaxed);
        let mut new = Store::new(moved.open("db1", Kind::Docs).unwrap()).unwrap();
        let there = sorted(new.all_ids().unwrap());
        assert!(there.iter().eq(all.iter().map(|e| &e.meta.id)), "{} entries after a failure at call {n}", there.len());
        if was_last {
            // What is deleted later does not come back.
            for doc in ["d000", "d100", "d449"] {
                assert_eq!(new.purge_doc(doc).unwrap(), 1);
            }
            drop(new);
            assert_eq!(Store::new(moved.open("db1", Kind::Docs).unwrap()).unwrap().count().unwrap(), 447);
            break;
        }
        n += 1;
    }
    assert!(failed > 7, "{failed} of {n}");
}
