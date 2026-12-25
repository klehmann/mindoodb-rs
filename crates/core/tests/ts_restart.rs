//! What is kept beside the entries, and what happens to it when a program ends and starts again.
//! TypeScript has these tests for a cache behind a worker (`SqlRpc.test.ts`) and for the tables of its
//! index (`DocStateTable.test.ts`). Here the entries themselves are the index.
mod common;
use common::*;
use mindoodb_core::cache::{CacheStore, DocCacheConfig, MemoryCache};
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::expr::v;
use mindoodb_core::fulltext::TextConfig;
use mindoodb_core::query::{Query, SortKey};
use mindoodb_core::view::{Column, Order, View};
use mindoodb_core::Tenant;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::Arc;

fn values(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}
fn create(db: &Db, docs: &[(String, Value)]) {
    let new: Vec<NewDoc> = docs.iter().map(|(id, v)| NewDoc { id: Some(id), values: values(v.clone()), ..Default::default() }).collect();
    db.create_docs(&new).unwrap();
}
fn set(db: &Db, id: &str, field: &str, v: Value) {
    db.change(&mut db.get(id).unwrap(), &[(field, v)]).unwrap();
}
fn value(db: &Db, id: &str, field: &str) -> Value {
    db.get(id).unwrap().get(field).unwrap().unwrap()
}
fn open(dir: &Dir) -> Tenant {
    open_in(Some(dir.0.clone()))
}
fn new_in(dir: &Dir) -> Tenant {
    let t = open(dir);
    t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
    t
}
fn found(db: &Db, words: &str) -> usize {
    db.search(words).unwrap().hits.len()
}
fn feed(db: &Db) -> Vec<(String, i64)> {
    db.changes_since(0).unwrap().map(|c| c.unwrap()).map(|c| (c.doc_id, c.cursor)).collect()
}
/// The payloads that were read for it.
fn reads<T>(db: &Db, f: impl FnOnce() -> T) -> (T, u64) {
    let before = db.store().payloads_read();
    let done = f();
    (done, db.store().payloads_read() - before)
}

// ts: SqlRpc › keeps index, summary, full text and documents across a restart
// ts: DocStateTable › keeps the index across a restart and writes only changed rows
#[test]
fn all_of_it_is_there_again() {
    let dir = Dir::new("restart-all");
    let mails: Vec<_> = (0..30)
        .map(|i| {
            let folder = if i % 3 == 0 { "Inbox" } else { "Sent" };
            let about = if i % 2 == 1 { "cats" } else { "dogs" };
            (format!("m_{i}"), json!({ "folder": folder, "subject": format!("Mail number {i} about {about}") }))
        })
        .collect();
    let ask = |db: &Db| {
        let filter = Some(v::eq(v::field("folder"), "Inbox").into());
        json!(db.query(&Query { filter, sort_by: vec![SortKey::up("folder")], limit: Some(5), ..Default::default() }).unwrap())
    };
    let (before, places);
    {
        let t = new_in(&dir);
        let db = t.open_db("mail").unwrap();
        db.fulltext_with(TextConfig::on()).unwrap();
        create(&db, &mails);
        before = ask(&db);
        assert_eq!((before["total"].as_u64(), found(&db, "cats")), (Some(10), 15));
        db.delete("m_29").unwrap();
        assert_eq!((ask(&db)["total"].as_u64(), found(&db, "cats")), (Some(10), 14));
        t.save_caches().unwrap();
        places = feed(&db);
    }
    let sizes = || ["summary", "fulltext"].map(|n| std::fs::metadata(dir.0.join(format!("mail/{n}.cache"))).unwrap().len());
    {
        let t = open(&dir);
        let db = t.open_db("mail").unwrap();
        db.fulltext_with(TextConfig::on()).unwrap();
        let (_, n) = reads(&db, || {
            assert_eq!(feed(&db), places);
            assert_eq!(db.doc_ids(&[]).unwrap().len(), 29);
            assert_eq!(ask(&db), before);
            assert_eq!((found(&db, "dogs"), found(&db, "cats")), (15, 14));
        });
        assert_eq!(n, 0, "nothing was read again");
        assert_eq!(value(&db, "m_7", "subject"), "Mail number 7 about cats");
        // One is changed, and only that one is read.
        let size = sizes();
        set(&db, "m_4", "subject", json!("Mail number 4 about birds"));
        t.save_caches().unwrap();
        assert_eq!((found(&db, "birds"), found(&db, "dogs")), (1, 14));
        t.save_caches().unwrap();
        assert!(sizes().iter().zip(size).all(|(new, old)| *new <= old + 40_000));
    }
    let t = open(&dir);
    let db = t.open_db("mail").unwrap();
    db.fulltext_with(TextConfig::on()).unwrap();
    assert_eq!(value(&db, "m_4", "subject"), "Mail number 4 about birds");
    assert_eq!(feed(&db).last().unwrap().0, "m_4");
    assert_eq!(found(&db, "birds"), 1);
}

/// Saved too early, and the program ended before it was saved again.
// ts: SqlRpc › rebuilds a summary whose table holds only an empty start
#[test]
fn a_summary_that_was_saved_empty() {
    let dir = Dir::new("restart-empty");
    let (file, wal) = (dir.0.join("mail/summary.cache"), dir.0.join("mail/summary.cache-wal"));
    let empty = {
        let t = new_in(&dir);
        let db = t.open_db("mail").unwrap();
        db.summary().unwrap().update().unwrap();
        t.save_caches().unwrap();
        let empty = std::fs::read(&file).unwrap();
        create(&db, &(0..30).map(|i| (format!("n_{i}"), json!({ "folder": "Inbox" }))).collect::<Vec<_>>());
        let s = db.summary().unwrap();
        s.update().unwrap();
        assert_eq!(s.len().unwrap(), 30);
        empty
    };
    std::fs::write(&file, empty).unwrap();
    let _ = std::fs::remove_file(wal);
    for again in [false, true] {
        let t = open(&dir);
        let db = t.open_db("mail").unwrap();
        let s = db.summary().unwrap();
        let (_, n) = reads(&db, || s.update().unwrap());
        assert_eq!((s.len().unwrap(), n == 0), (30, again));
        t.save_caches().unwrap();
    }
}

// ts: SqlRpc › keeps a restored summary in its table while views over it update and build
#[test]
fn views_over_a_summary_from_before() {
    let dir = Dir::new("restart-views");
    fn columns() -> [Column; 2] {
        [Column::category("folder"), Column::sorted("subject", Order::Ascending)]
    }
    let listing = |v: &View| -> Vec<String> {
        let mut n = v.nav();
        n.expand_all();
        let show = |e: Arc<mindoodb_core::view::Entry>| match e.is_category {
            true => format!("[{}] {}", e.value.as_str().unwrap(), e.counts.descendant_documents),
            false => e.text("subject").unwrap_or_default().to_string(),
        };
        let all = n.forward().map(|e| show(e.unwrap())).collect();
        all
    };
    let expected = |docs: &BTreeMap<String, Value>| -> Vec<String> {
        let mut folders: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for d in docs.values() {
            folders.entry(d["folder"].as_str().unwrap()).or_default().push(d["subject"].as_str().unwrap().into());
        }
        let show = |(f, mut subjects): (&str, Vec<String>)| {
            subjects.sort();
            subjects.insert(0, format!("[{f}] {}", subjects.len()));
            subjects
        };
        folders.into_iter().flat_map(show).collect()
    };
    let mail = |folder: &str, subject: &str| json!({ "folder": folder, "subject": subject });
    let mut docs: BTreeMap<String, Value> =
        (0..30).map(|i| (format!("m_{i}"), mail(if i % 3 == 0 { "Inbox" } else { "Sent" }, &format!("Mail {i:02}")))).collect();
    {
        let t = new_in(&dir);
        let db = t.open_db("mail").unwrap();
        create(&db, &docs.clone().into_iter().collect::<Vec<_>>());
        let mut v = View::of(columns()).from(&db).stored(&t.views().unwrap(), "folders", "v1").build().unwrap();
        assert_eq!(v.update().unwrap().added, 30);
        t.save_caches().unwrap();
    }
    let t = open(&dir);
    let db = t.open_db("mail").unwrap();
    let (_, n) = reads(&db, || db.summary().unwrap().update().unwrap());
    assert_eq!(n, 0);
    set(&db, "m_1", "subject", json!("Mail 01 (edited)"));
    set(&db, "m_2", "folder", json!("Archive"));
    db.delete("m_3").unwrap();
    create(&db, &[("m_new".into(), mail("Inbox", "Mail new"))]);
    docs.insert("m_1".into(), mail("Sent", "Mail 01 (edited)"));
    docs.insert("m_2".into(), mail("Archive", "Mail 02"));
    docs.remove("m_3");
    docs.insert("m_new".into(), mail("Inbox", "Mail new"));
    // Only what changed goes into the one that was there, all of it into a new one. Neither reads documents.
    let (_, n) = reads(&db, || {
        for (name, added) in [("folders", 3), ("folders-2", 30)] {
            let mut v = View::of(columns()).from(&db).stored(&t.views().unwrap(), name, "v1").build().unwrap();
            assert_eq!(v.update().unwrap().added, added, "{name}");
            assert_eq!(listing(&v), expected(&docs), "{name}");
        }
    });
    assert_eq!(n, 0);
}

/// The first change of a document names what it builds on, also if the document was not in memory any more.
// ts: SqlRpc › keeps only a bounded automerge-hash lookup and loads evicted documents from the store
#[test]
fn changing_documents_that_were_forgotten() {
    let t = tenant();
    t.set_doc_cache(DocCacheConfig { max_docs: 8, is_stored: false, ..Default::default() });
    let db = t.open_db("bounded").unwrap();
    let docs: Vec<_> = (0..40).map(|i| (format!("d_{i}"), json!({ "n": i }))).collect();
    create(&db, &docs);
    for i in 0..20 {
        set(&db, &format!("d_{i}"), "n", json!(i + 1000));
    }
    for i in 0..40 {
        assert_eq!(value(&db, &format!("d_{i}"), "n"), if i < 20 { i + 1000 } else { i });
    }
    for i in 0..20 {
        let entries = db.store().doc_entries(&format!("d_{i}")).unwrap();
        let [.., before, change] = &entries[..] else { panic!("{}", entries.len()) };
        assert_eq!((change.meta.entry_type.as_str(), &change.meta.dependency_ids), ("doc_change", &vec![before.meta.id.clone()]));
    }
}

/// A cache that is slow enough for others to write in the meantime.
#[derive(Default)]
struct Slow {
    inner: MemoryCache,
    puts: AtomicUsize,
}
impl CacheStore for Slow {
    fn get(&self, kind: &str, id: &str) -> anyhow::Result<Option<Vec<u8>>> {
        self.inner.get(kind, id)
    }
    fn get_many(&self, kind: &str, ids: &[String]) -> anyhow::Result<Vec<Option<Vec<u8>>>> {
        self.inner.get_many(kind, ids)
    }
    fn put(&self, kind: &str, id: &str, value: &[u8]) -> anyhow::Result<()> {
        self.puts.fetch_add(1, SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(5));
        self.inner.put(kind, id, value)
    }
    fn delete(&self, kind: &str, id: &str) -> anyhow::Result<()> {
        self.inner.delete(kind, id)
    }
    fn list(&self, kind: &str, prefix: &str) -> anyhow::Result<Vec<String>> {
        self.inner.list(kind, prefix)
    }
    fn clear(&self) -> anyhow::Result<()> {
        self.inner.clear()
    }
}

// ts: SqlRpc › flushes the dirty state of its start while documents keep changing, and keeps the rest for the next flush
#[test]
fn saved_while_others_write() {
    let (t, cache) = (tenant(), Arc::new(Slow::default()));
    t.set_cache_store(Some(cache.clone()));
    let db = t.open_db("busy").unwrap();
    let name = |i: usize| format!("d_{i}");
    create(&db, &(0..20).map(|i| (name(i), json!({ "n": i }))).collect::<Vec<_>>());
    (0..20).for_each(|i| _ = db.get(&name(i)).unwrap());
    std::thread::scope(|s| {
        s.spawn(|| t.save_caches().unwrap());
        while cache.puts.load(SeqCst) < 3 {
            std::thread::yield_now();
        }
        set(&db, &name(19), "n", json!(119));
        set(&db, &name(0), "n", json!(100));
        create(&db, &[("new".into(), json!({ "n": -1 }))]);
    });
    t.save_caches().unwrap();
    // What is saved now is as good as what is in the store.
    let written = cache.puts.load(SeqCst);
    t.save_caches().unwrap();
    assert_eq!(cache.puts.load(SeqCst), written, "nothing was left over");
    t.set_cache_store(Some(cache));
    let expect = |i: usize| match i {
        0 => 100,
        19 => 119,
        i => i,
    };
    (0..20).for_each(|i| assert_eq!(value(&db, &name(i), "n"), expect(i)));
    assert_eq!((value(&db, "new", "n"), db.doc_ids(&[]).unwrap().len()), (json!(-1), 21));
}

// ts: DocCacheBackgroundWarmer › moves the store cursor past indexed local writes on flush
// ts: DocCacheBackgroundWarmer › stops the cursor at the first entry it did not index itself
#[test]
fn only_what_came_from_elsewhere_is_read() {
    let t = tenant();
    let (db, other) = (t.open_db("mine").unwrap(), second_device(&t));
    let s = db.summary().unwrap();
    s.update().unwrap();
    let write =
        |db: &Db, from: usize, n: usize| create(db, &(from..from + n).map(|i| (format!("d_{i}"), json!({ "n": i }))).collect::<Vec<_>>());
    write(&db, 0, 5);
    t.save_caches().unwrap();
    assert_eq!(reads(&db, || s.update().unwrap()).1, 0);
    // One of someone else between two of our own.
    write(&db, 5, 2);
    let theirs = other.open_db("mine").unwrap();
    write(&theirs, 7, 1);
    pull(&db, &theirs);
    write(&db, 8, 2);
    let entries = db.store().doc_entries("d_7").unwrap().len() as u64;
    assert_eq!(reads(&db, || s.update().unwrap()).1, entries);
    assert_eq!(reads(&db, || s.update().unwrap()).1, 0);
    assert_eq!(s.len().unwrap(), 10);
}

/// Who could do what at a time in the past does not depend on when the program was started.
// ts: DirectoryTimeTravelIndex › flush + restore + replay reproduces identical getStateAt answers, cursor, and changeSeq
#[test]
fn rights_of_the_past() {
    let dir = Dir::new("restart-rights");
    let t = new_in(&dir);
    let witness = mindoodb_core::crypto::Witness::from_seed(&[7; 32]).unwrap();
    t.trust_witness(&people().admin_key, &witness.public_pem, None).unwrap();
    // As servers received it, an hour apart.
    let start = mindoodb_core::now_ms();
    let at = |hour: i64| start + hour * 3_600_000;
    stamp(&t, "directory", start);
    for (i, deny) in [false, true, false].into_iter().enumerate() {
        t.set_policy(&people().admin_key, None, &[("denyDocChange", json!(deny))]).unwrap();
        stamp(&t, "directory", at(i as i64 + 1));
    }
    let times = [at(0), at(1), at(2) - 1, at(2), at(3), at(9)];
    let all = |t: &Tenant| times.map(|at| format!("{:?}", t.directory().unwrap().rules_at(at)));
    let before = all(&t);
    drop(t);
    assert_eq!(all(&open(&dir)), before);
    let denies = |r: &String| r.contains("\"denyDocChange\": Bool(true)");
    assert_eq!(before.iter().map(denies).collect::<Vec<_>>(), [false, false, false, true, false, false], "{before:#?}");
    assert!(before[0].contains("default: None") && !before[1].contains("default: None"));
}

// ts: ChangefeedIndex › updates a large index in constant time per change
#[test]
fn a_change_costs_the_same_in_a_large_database() {
    use mindoodb_core::store::Store;
    let entry = |doc: usize, n: usize| {
        let meta = json!({
            "entryType": "doc_change", "id": format!("d{doc}_d_{n}"), "contentHash": format!("{n:08x}"), "docId": format!("d{doc}"), "dependencyIds": [],
            "createdAt": n, "createdByPublicKey": "k", "decryptionKeyId": "default", "signature": "AQ==", "originalSize": 1, "encryptedSize": 1,
        });
        mindoodb_core::Entry { meta: serde_json::from_value(meta).unwrap(), data: vec![1] }
    };
    let docs = 100_000;
    let mut s = Store::in_memory().unwrap();
    for part in 0..docs / 1000 {
        s.put(&(0..1000).map(|i| entry(part * 1000 + i, part * 1000 + i)).collect::<Vec<_>>()).unwrap();
    }
    let changes: Vec<_> = (0..10_000).map(|i| entry((i * 7919) % docs, docs + i)).collect();
    let started = std::time::Instant::now();
    for part in changes.chunks(100) {
        s.put(part).unwrap();
        // Someone follows.
        assert_eq!(s.changed_docs(s.max_order() - part.len() as i64, None).unwrap().len(), part.len());
    }
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
    assert_eq!(s.stats().unwrap().docs as usize, docs);
}
