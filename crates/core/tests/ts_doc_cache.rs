//! Documents that were read before. Counterpart of the TypeScript suites DocCacheL2,
//! DocCacheL2Delta, DocCacheBackgroundWarmer, DBCache and TenantCacheKeyGuard.
mod common;
use anyhow::Result;
use common::*;
use mindoodb_core::cache::*;
use mindoodb_core::db::Db;
use mindoodb_core::lock::Mutex;
use mindoodb_core::summary::UpdateOptions;
use mindoodb_core::Tenant;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// Notes what is asked for and what is written.
#[derive(Default)]
struct Watched {
    inner: MemoryCache,
    gets: Mutex<Vec<String>>,
    batches: Mutex<Vec<usize>>,
    puts: Mutex<HashMap<String, usize>>,
}
impl Watched {
    fn reset(&self) {
        self.gets.lock().unwrap().clear();
        self.batches.lock().unwrap().clear();
        self.puts.lock().unwrap().clear();
    }
    /// Records of documents that were read or written.
    fn reads(&self) -> usize {
        self.batches.lock().unwrap().iter().sum()
    }
    fn writes(&self) -> usize {
        self.puts.lock().unwrap().len()
    }
    fn names(&self, kind: &str) -> Vec<String> {
        let mut all = self.inner.list(kind, "").unwrap();
        all.sort();
        all
    }
    fn bytes(&self, kind: &str, id: &str) -> Vec<u8> {
        self.inner.get(kind, id).unwrap().unwrap()
    }
}
impl CacheStore for Watched {
    fn get(&self, kind: &str, id: &str) -> Result<Option<Vec<u8>>> {
        self.gets.lock().unwrap().push(kind.into());
        self.inner.get(kind, id)
    }
    fn get_many(&self, kind: &str, ids: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        self.batches.lock().unwrap().push(ids.len());
        self.inner.get_many(kind, ids)
    }
    fn put(&self, kind: &str, id: &str, value: &[u8]) -> Result<()> {
        if kind == "doc" {
            *self.puts.lock().unwrap().entry(id.into()).or_default() += 1;
        }
        self.inner.put(kind, id, value)
    }
    fn delete(&self, kind: &str, id: &str) -> Result<()> {
        self.inner.delete(kind, id)
    }
    fn list(&self, kind: &str, prefix: &str) -> Result<Vec<String>> {
        self.inner.list(kind, prefix)
    }
    fn clear(&self) -> Result<()> {
        self.inner.clear()
    }
}

fn with_docs(max_docs: usize) -> (Tenant, Arc<Watched>) {
    let (t, store) = (tenant(), Arc::new(Watched::default()));
    t.set_doc_cache(DocCacheConfig { max_docs, ..Default::default() });
    t.set_cache_store(Some(store.clone()));
    (t, store)
}
/// The documents that were in memory are gone.
fn restart(t: &Tenant, store: &Arc<Watched>) {
    store.reset();
    t.set_cache_store(Some(store.clone()));
}
/// Each written twice.
fn create(db: &Db, n: usize) -> Vec<String> {
    let one = |i| {
        let mut d = db.create(None, &[]).unwrap();
        db.change(&mut d, &[("idx", json!(i))]).unwrap();
        d.id
    };
    (0..n).map(one).collect()
}
fn value(db: &Db, id: &str, field: &str) -> Value {
    db.get(id).unwrap().get(field).unwrap().unwrap()
}
fn set(db: &Db, id: &str, field: &str, v: Value) {
    db.change(&mut db.get(id).unwrap(), &[(field, v)]).unwrap();
}
/// From the cache as it was, from it with something new, from all entries.
fn how(db: &Db) -> (u64, u64, u64) {
    let s = db.doc_cache_stats();
    (s.restored, s.caught_up, s.replayed)
}

// ts: DocCacheL2 › returns a fresh L2 hit without re-materializing the doc
#[test]
fn as_it_was() {
    let (t, store) = with_docs(4);
    let db = t.open_db("freshhit").unwrap();
    let id = &create(&db, 1)[0];
    value(&db, id, "idx");
    t.save_caches().unwrap();
    restart(&t, &store);
    assert_eq!(value(&db, id, "idx"), json!(0));
    assert_eq!((how(&db), db.doc_cache_stats().docs), ((1, 0, 0), 1));
    // And from memory from now on.
    assert_eq!(value(&db, id, "idx"), json!(0));
    assert_eq!((how(&db), db.doc_cache_stats().hits), ((1, 0, 0), 1));
}

// ts: DocCacheL2 › applies only the missing deltas on a stale L2 hit
#[test]
fn with_something_new() {
    let (t, store) = with_docs(4);
    let db = t.open_db("stalehit").unwrap();
    let id = &create(&db, 1)[0];
    value(&db, id, "idx");
    t.save_caches().unwrap();
    set(&db, id, "idx", json!("v2"));
    db.delete(id).unwrap();
    db.undelete(id).unwrap();
    restart(&t, &store);
    assert_eq!(value(&db, id, "idx"), json!("v2"));
    assert_eq!(how(&db), (1, 1, 0));
    // The next one is spared that.
    t.save_caches().unwrap();
    restart(&t, &store);
    assert_eq!((value(&db, id, "idx"), how(&db)), (json!("v2"), (1, 0, 0)));
}

// ts: DocCacheL2 › undeletes many documents after a restart
#[test]
fn many_back_after_a_restart() {
    let (t, store) = with_docs(4);
    let db = t.open_db("bulkundelete").unwrap();
    let ids = create(&db, 140);
    let all: Vec<&str> = ids.iter().map(String::as_str).collect();
    db.delete_all(&all).unwrap();
    t.save_caches().unwrap();
    restart(&t, &store);
    let done = db.undelete_all(&all).unwrap();
    assert_eq!((done.changed, done.skipped), (ids.clone(), vec![]));
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(value(&db, id, "idx"), json!(i));
    }
}

// ts: DocCacheL2 › falls through to full materialization when there is no L2 record
#[test]
fn never_written() {
    let (t, store) = with_docs(4);
    let db = t.open_db("l2miss").unwrap();
    let id = &create(&db, 1)[0];
    restart(&t, &store);
    assert_eq!((value(&db, id, "idx"), how(&db)), (json!(0), (0, 0, 1)));
}

// ts: DocCacheL2 › flushes dirty docs through L2 when L1 has to evict
#[test]
fn only_a_few_in_memory() {
    let (t, store) = with_docs(3);
    let db = t.open_db("evictpressure").unwrap();
    let ids = create(&db, 8);
    let check = || {
        for (i, id) in ids.iter().enumerate() {
            assert_eq!(value(&db, id, "idx"), json!(i));
        }
        assert_eq!(db.doc_cache_stats().docs, 3);
    };
    check();
    assert_eq!(store.writes(), 5);
    restart(&t, &store);
    check();
    assert_eq!(how(&db), (5, 0, 3));
    // The memory counts, too.
    let max_bytes = db.doc_cache_stats().bytes / 3 + 100;
    t.set_doc_cache(DocCacheConfig { max_bytes, ..Default::default() });
    ids.iter().for_each(|id| _ = db.get(id).unwrap());
    assert_eq!(db.doc_cache_stats().docs, 1);
}

// ts: DocCacheL2 › persists each evicted doc once while loads run concurrently
#[test]
fn each_is_written_once() {
    let (t, store) = with_docs(4);
    let db = t.open_db("evictconcurrent").unwrap();
    let ids = create(&db, 60);
    restart(&t, &store);
    std::thread::scope(|s| {
        for part in ids.chunks(10) {
            let db = &db;
            s.spawn(move || part.iter().for_each(|id| _ = db.get(id).unwrap()));
        }
    });
    assert!(db.doc_cache_stats().docs <= 4);
    assert_eq!((store.writes(), store.puts.lock().unwrap().values().max().copied()), (56, Some(1)));
}

// ts: SyncFastPaths › concurrent loads of one document materialize it once
#[test]
fn read_once_for_all() {
    let (t, store) = with_docs(4);
    let db = t.open_db("notes").unwrap();
    let id = &create(&db, 1)[0];
    restart(&t, &store);
    std::thread::scope(|s| (0..8).for_each(|_| _ = s.spawn(|| assert_eq!(value(&db, id, "idx"), json!(0)))));
    assert_eq!((how(&db), db.doc_cache_stats().hits), ((0, 0, 1), 7));
}

// ts: DocCacheL2 › keeps documents of a scan iteration out of L2 (persistLoadedDocuments: false)
// ts: DocCacheL2 › still persists a document a regular read shares with a running scan load
// ts: DocCacheL2 › persists a scanned document once the app reads it regularly
#[test]
fn whoever_reads_all_leaves_no_trace() {
    let (t, store) = with_docs(4);
    let db = t.open_db("scanpass").unwrap();
    let ids = create(&db, 30);
    restart(&t, &store);
    db.summary().unwrap().update().unwrap();
    assert_eq!(db.summary().unwrap().len().unwrap(), 30);
    t.save_caches().unwrap();
    assert_eq!((how(&db), db.doc_cache_stats().docs, store.writes()), ((0, 0, 30), 0, 0));
    db.get(&ids[3]).unwrap();
    t.save_caches().unwrap();
    assert_eq!(store.names("doc"), [format!("{T}/scanpass/{}", ids[3])]);
}

// ts: DocCacheL2 › with restoreToL2=true leaves L1 empty and uses getMany
// ts: DocCacheL2 › skips L2 reads on a cold cache (no records known)
#[test]
fn nothing_is_read_before_it_is_needed() {
    let (t, store) = with_docs(64);
    let db = t.open_db("restore").unwrap();
    let ids = create(&db, 5);
    ids.iter().for_each(|id| _ = db.get(id).unwrap());
    t.save_caches().unwrap();
    restart(&t, &store);
    assert_eq!((db.doc_cache_stats().docs, store.reads()), (0, 0));
    assert_eq!(value(&db, &ids[2], "idx"), json!(2));
    assert_eq!((db.doc_cache_stats().docs, store.reads()), (1, 1));
    // Without any records nobody asks for them one by one.
    store.clear().unwrap();
    restart(&t, &store);
    ids.iter().for_each(|id| _ = db.get(id).unwrap());
    assert_eq!((how(&db), store.reads()), ((0, 0, 5), 0));
}

// ts: DocCacheL2 › eager restore uses batched getMany on the cache store
// ts: DocCacheL2 › eager restore honours documentCacheConfig.restoreBatchSize
// ts: DocCacheL2 › reads the L2 records of a prefetch window in one batch
#[test]
fn many_at_once() {
    let (t, store) = with_docs(64);
    let db = t.open_db("batches").unwrap();
    create(&db, 20).iter().for_each(|id| _ = db.get(id).unwrap());
    t.save_caches().unwrap();
    restart(&t, &store);
    db.summary().unwrap().update_with(&UpdateOptions { batch: 7, progress: None, until: None }).unwrap();
    assert_eq!(how(&db), (20, 0, 0));
    assert_eq!(*store.batches.lock().unwrap(), [7, 7, 6]);
}

/// What was put in front of the saved document: its length and JSON.
fn rewrite(store: &Watched, key: &str, change: impl Fn(Vec<u8>) -> Vec<u8>) {
    let v = store.bytes("doc", key);
    store.inner.put("doc", key, &change(v)).unwrap();
}

// ts: DocCacheL2 › skips legacy v1 doc cache records on restore
// ts: DocCacheL2 › still finds L2 records of an older checkpoint that does not track them
#[test]
fn what_does_not_fit() {
    let (t, store) = with_docs(4);
    let db = t.open_db("odd").unwrap();
    let ids = create(&db, 2);
    ids.iter().for_each(|id| _ = db.get(id).unwrap());
    t.save_caches().unwrap();
    // The list of the records is gone.
    let [places] = &store.names("db-meta")[..] else { panic!() };
    store.delete("db-meta", places).unwrap();
    restart(&t, &store);
    ids.iter().for_each(|id| _ = db.get(id).unwrap());
    assert_eq!(how(&db), (2, 0, 0));
    // One cannot be read, the other belongs to another document.
    let key = |i: usize| format!("{T}/odd/{}", ids[i]);
    let other = store.bytes("doc", &key(1));
    rewrite(&store, &key(1), |v| v[..v.len() / 2].to_vec());
    rewrite(&store, &key(0), |_| other.clone());
    restart(&t, &store);
    assert_eq!((value(&db, &ids[0], "idx"), value(&db, &ids[1], "idx")), (json!(0), json!(1)));
    assert_eq!(how(&db), (0, 0, 2));
}

// ---- large documents

/// 400 KB that cannot be made smaller.
fn bulky() -> Value {
    json!((0..300).map(|_| mindoodb_core::crypto::b64(&mindoodb_core::crypto::random::<1000>())).collect::<String>())
}
fn large(t: &Tenant, db: &Db) -> String {
    let id = db.create(None, &[("body", bulky()), ("counter", json!(0)), ("items", json!([]))]).unwrap().id;
    db.get(&id).unwrap();
    t.save_caches().unwrap();
    id
}
fn edit(t: &Tenant, db: &Db, id: &str, i: usize) {
    db.edit(&mut db.get(id).unwrap(), |d| d.set("counter", json!(i))).unwrap();
    db.get(id).unwrap();
    t.save_caches().unwrap();
}
fn state(db: &Db, id: &str) -> (Vec<String>, Value) {
    let mut d = db.get(id).unwrap();
    (d.heads(), d.to_json().unwrap())
}

// ts: DocCacheL2Delta › writes deltas for a large document and reads them back identically
#[test]
fn only_what_was_added() {
    let (t, store) = with_docs(4);
    let db = t.open_db("deltas").unwrap();
    let id = large(&t, &db);
    let key = format!("{T}/deltas/{id}");
    let base = store.bytes("doc", &key);
    (1..=10).for_each(|i| edit(&t, &db, &id, i));
    assert!(store.bytes("doc", &key) == base);
    let deltas = store.names("docdelta");
    assert_eq!((deltas.len(), db.doc_cache_stats().written_deltas), (10, 10));
    assert!(deltas.iter().all(|d| d.starts_with(&format!("{key}#")) && store.bytes("docdelta", d).len() < 2000));
    let before = state(&db, &id);
    restart(&t, &store);
    assert!(state(&db, &id) == before);
    assert_eq!(how(&db), (1, 0, 0));
    // It goes on where it was.
    edit(&t, &db, &id, 11);
    assert_eq!((store.names("docdelta").len(), store.writes()), (11, 0));
    restart(&t, &store);
    assert_eq!((value(&db, &id, "counter"), how(&db)), (json!(11), (1, 0, 0)));
}

// ts: DocCacheL2Delta › compacts a long chain into a new base and drops the old deltas
// ts: DocCacheL2Delta › ignores deltas of an older base (crash during compaction)
#[test]
fn after_many_changes() {
    let (t, store) = with_docs(4);
    let db = t.open_db("compact").unwrap();
    let id = large(&t, &db);
    let key = format!("{T}/compact/{id}");
    let base = store.bytes("doc", &key);
    (1..=32).for_each(|i| edit(&t, &db, &id, i));
    let old: Vec<(String, Vec<u8>)> = store.names("docdelta").into_iter().map(|d| (d.clone(), store.bytes("docdelta", &d))).collect();
    assert_eq!(old.len(), 32);
    edit(&t, &db, &id, 33);
    assert!(store.bytes("doc", &key) != base);
    assert!(store.names("docdelta").is_empty());
    let before = state(&db, &id);
    // As if it had ended before they were deleted.
    old.iter().for_each(|(d, bytes)| store.put("docdelta", d, bytes).unwrap());
    restart(&t, &store);
    assert!(state(&db, &id) == before);
    assert_eq!(how(&db), (1, 0, 0));
    edit(&t, &db, &id, 34);
    // Again a new one: nothing can follow a chain with something else in it.
    assert!(store.names("docdelta").is_empty());
    edit(&t, &db, &id, 35);
    assert_eq!(store.names("docdelta"), [format!("{key}#1")]);
    restart(&t, &store);
    assert_eq!((value(&db, &id, "counter"), how(&db)), (json!(35), (1, 0, 0)));
}

// ts: DocCacheL2Delta › ignores a delta written after the last checkpoint (crash) and catches up from the store
// ts: DocCacheL2Delta › drops deltas the checkpoint does not list (older MindooDB wrote the checkpoint)
#[test]
fn without_the_last_list() {
    let (t, store) = with_docs(4);
    let db = t.open_db("crash").unwrap();
    let id = large(&t, &db);
    edit(&t, &db, &id, 1);
    let [places] = &store.names("db-meta")[..] else { panic!() };
    let list = store.bytes("db-meta", places);
    edit(&t, &db, &id, 2);
    let before = state(&db, &id);
    store.put("db-meta", places, &list).unwrap();
    restart(&t, &store);
    assert!(state(&db, &id) == before);
    store.delete("db-meta", places).unwrap();
    restart(&t, &store);
    assert!(state(&db, &id) == before);
}

// ts: DocCacheL2Delta › stops at an unreadable delta and loads the rest from the store
#[test]
fn a_torn_delta() {
    let (t, store) = with_docs(4);
    let db = t.open_db("torn").unwrap();
    let id = large(&t, &db);
    (1..=3).for_each(|i| edit(&t, &db, &id, i));
    let before = state(&db, &id);
    let second = &store.names("docdelta")[1];
    let bytes = store.bytes("docdelta", second);
    store.put("docdelta", second, &bytes[..bytes.len() / 2]).unwrap();
    restart(&t, &store);
    assert!(state(&db, &id) == before);
    assert_eq!(how(&db), (1, 1, 0));
}

// ts: DocCacheL2Delta › keeps writing small documents in full
#[test]
fn small_ones_as_a_whole() {
    let (t, store) = with_docs(4);
    let db = t.open_db("small").unwrap();
    let id = &create(&db, 1)[0];
    (1..=3).for_each(|i| edit(&t, &db, id, i));
    assert_eq!((store.names("docdelta").len(), db.doc_cache_stats().written), (0, 3));
    restart(&t, &store);
    assert_eq!(value(&db, id, "counter"), json!(3));
}

// ---- in advance

fn warm(db: &Db, batch: usize) -> Warming {
    db.warm_documents(&UpdateOptions { batch, progress: None, until: None }).unwrap()
}
fn done(n: usize) -> Warming {
    Warming { processed: n, total: n, phase: WarmingPhase::Done }
}

// ts: DocCacheBackgroundWarmer › populates fresh L2 records without exceeding L1 maxEntries
// ts: DocCacheBackgroundWarmer › getBackgroundWarmerProgress returns null before any pass and a live snapshot once the warmer ran
// ts: DocCacheBackgroundWarmer › skips docs whose L2 record is already current without loading them
#[test]
fn all_in_advance() {
    let (t, store) = with_docs(4);
    let db = t.open_db("warm").unwrap();
    let ids = create(&db, 12);
    restart(&t, &store);
    assert_eq!(db.warming(), None);
    assert_eq!((warm(&db, 3), db.warming()), (done(12), Some(done(12))));
    assert_eq!((store.names("doc").len(), db.doc_cache_stats().docs), (12, 4));
    restart(&t, &store);
    assert_eq!((warm(&db, 3), store.reads(), how(&db)), (done(0), 0, (0, 0, 0)));
    ids.iter().enumerate().for_each(|(i, id)| assert_eq!(value(&db, id, "idx"), json!(i)));
    assert_eq!(how(&db), (12, 0, 0));
}

// ts: DocCacheBackgroundWarmer › stopBackgroundWarmer cancels an in-flight warmer
// ts: DocCacheBackgroundWarmer › onProgress emits phase=cancelled when stopBackgroundWarmer aborts the pass
// ts: DocCacheBackgroundWarmer › onProgress callback receives warming snapshots and terminates with phase=done
#[test]
fn stopped_on_the_way() {
    let (t, store) = with_docs(4);
    let db = t.open_db("warmstop").unwrap();
    create(&db, 10);
    restart(&t, &store);
    let seen = RefCell::new(vec![]);
    let until = Cell::new(2);
    let progress = |p: mindoodb_core::summary::Progress| {
        assert_eq!(db.warming().unwrap().phase, WarmingPhase::Warming);
        seen.borrow_mut().push((p.processed, p.total));
        seen.borrow().len() < until.get()
    };
    let run = || db.warm_documents(&UpdateOptions { batch: 2, progress: Some(&progress), until: None }).unwrap();
    let stopped = Warming { processed: 4, total: 10, phase: WarmingPhase::Cancelled };
    assert_eq!((run(), db.warming()), (stopped, Some(stopped)));
    assert_eq!(*seen.borrow(), [(2, 10), (4, 10)]);
    // What it did stays.
    until.set(100);
    seen.borrow_mut().clear();
    assert_eq!((run(), db.warming()), (done(6), Some(done(6))));
    assert_eq!(*seen.borrow(), [(2, 6), (4, 6), (6, 6)]);
}

// ts: DocCacheBackgroundWarmer › startBackgroundWarmer is single-flight while running
// ts: DocCacheBackgroundWarmer › a foreground getDocument cooperates with a running warmer
#[test]
fn while_others_read() {
    let (t, store) = with_docs(4);
    let db = t.open_db("warmcoexist").unwrap();
    let ids = create(&db, 6);
    restart(&t, &store);
    let (at, go) = (std::sync::Barrier::new(2), std::sync::Barrier::new(2));
    std::thread::scope(|s| {
        let first = s.spawn(|| {
            let once = Cell::new(true);
            let progress = |_: mindoodb_core::summary::Progress| {
                if once.replace(false) {
                    at.wait();
                    go.wait();
                }
                true
            };
            db.warm_documents(&UpdateOptions { batch: 1, progress: Some(&progress), until: None }).unwrap()
        });
        at.wait();
        assert_eq!(value(&db, &ids[3], "idx"), json!(3));
        // The second one waits for the first.
        let second = s.spawn(|| warm(&db, 1));
        go.wait();
        assert_eq!((first.join().unwrap().phase, second.join().unwrap().phase), (WarmingPhase::Done, WarmingPhase::Done));
    });
    assert_eq!(db.doc_cache_stats().replayed, 6);
}

// ts: DocCacheBackgroundWarmer › syncStoreChanges never starts the warmer implicitly
#[test]
fn never_on_its_own() {
    let (t, _) = with_docs(4);
    let db = t.open_db("warmaftersync").unwrap();
    create(&db, 3);
    db.summary().unwrap().update().unwrap();
    t.save_caches().unwrap();
    db.doc_ids(&[]).unwrap();
    assert_eq!(db.warming(), None);
}

// ts: DocCacheBackgroundWarmer › checks the record header once for docs with unknown L2 state (legacy checkpoint)
#[test]
fn without_the_list_of_records() {
    let (t, store) = with_docs(4);
    let db = t.open_db("warmlegacy").unwrap();
    create(&db, 12);
    warm(&db, 5);
    let [places] = &store.names("db-meta")[..] else { panic!() };
    store.delete("db-meta", places).unwrap();
    restart(&t, &store);
    assert_eq!((warm(&db, 5), how(&db), store.writes()), (done(12), (12, 0, 0), 0));
    restart(&t, &store);
    assert_eq!(warm(&db, 5), done(0));
}

// ts: DocCacheBackgroundWarmer › still loads docs whose L2 record is stale
#[test]
fn only_what_changed() {
    let (t, store) = with_docs(4);
    let db = t.open_db("warmstale").unwrap();
    let ids = create(&db, 6);
    warm(&db, 5);
    set(&db, &ids[0], "idx", json!(100));
    restart(&t, &store);
    assert_eq!((warm(&db, 5), how(&db), store.writes()), (done(1), (1, 1, 0), 1));
    assert_eq!(value(&db, &ids[0], "idx"), json!(100));
}

// ts: DocCacheBackgroundWarmer › lets the summary catch up first and does not load its docs a second time
#[test]
fn also_for_the_summary() {
    let (t, store) = with_docs(4);
    let db = t.open_db("warmsummary").unwrap();
    create(&db, 12);
    let summary = db.summary().unwrap();
    summary.config().unwrap();
    restart(&t, &store);
    assert_eq!(warm(&db, 5), done(12));
    summary.update().unwrap();
    assert_eq!((summary.len().unwrap(), how(&db)), (12, (0, 0, 12)));
}

// ---- the order of the documents

fn places(db: &Db) -> Vec<(String, i64)> {
    db.store().changed_docs(0, None).unwrap()
}

// ts: DocCacheBackgroundWarmer › syncStoreChanges does not re-sequence uncached, locally written docs
// ts: DocCacheBackgroundWarmer › keeps changeSeqs of locally written docs across a restart
#[test]
fn reading_moves_nothing() {
    let dir = Dir::new("places");
    let before;
    {
        let t = open_in(Some(dir.0.clone()));
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        t.set_doc_cache(DocCacheConfig { max_docs: 2, ..Default::default() });
        let db = t.open_db("localseq").unwrap();
        let ids = create(&db, 8);
        db.delete(&ids[7]).unwrap();
        before = places(&db);
        warm(&db, 5);
        db.summary().unwrap().update().unwrap();
        assert_eq!(places(&db), before);
        t.save_caches().unwrap();
    }
    let t = open_in(Some(dir.0.clone()));
    assert_eq!(places(&t.open_db("localseq").unwrap()), before);
}

// ---- in a file

fn on_disk(dir: &Dir) -> Tenant {
    open_in(Some(dir.0.clone()))
}

// ts: DBCache › should write cache entries when a document is created and flushed
// ts: DBCache › should restore a DB from cache instead of full rebuild
// ts: DBCache › should process delta entries after cache restore
// ts: DBCache › should update cache when documents are modified
#[test]
fn after_a_restart() {
    let dir = Dir::new("doc-cache");
    let ids;
    {
        let t = on_disk(&dir);
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let db = t.open_db("contacts").unwrap();
        ids = ["Alice", "Bob"].map(|name| db.create(None, &[("name", json!(name))]).unwrap().id);
        ids.iter().for_each(|id| _ = db.get(id).unwrap());
        t.save_caches().unwrap();
        assert_eq!(db.doc_cache_stats().written, 2);
        set(&db, &ids[1], "name", json!("Bobby"));
    }
    let raw = std::fs::read(dir.0.join("contacts").join("documents.cache")).unwrap();
    assert!(!raw.windows(5).any(|w| w == b"Alice"));
    let t = on_disk(&dir);
    let db = t.open_db("contacts").unwrap();
    let new = db.create(None, &[("name", json!("Diana"))]).unwrap().id;
    assert_eq!([&ids[0], &ids[1], &new].map(|id| value(&db, id, "name")), [json!("Alice"), json!("Bobby"), json!("Diana")]);
    assert_eq!(how(&db), (2, 1, 1));
}

// ts: DBCache › should operate normally when no LocalCacheStore is provided
#[test]
fn without_a_store() {
    let t = tenant();
    let db = t.open_db("testdb").unwrap();
    let id = &create(&db, 1)[0];
    for config in [DocCacheConfig::default(), DocCacheConfig { max_docs: 0, max_bytes: 0, is_stored: false }] {
        t.set_doc_cache(config);
        t.save_caches().unwrap();
        assert_eq!((value(&db, id, "idx"), value(&db, id, "idx")), (json!(0), json!(0)));
        assert_eq!(warm(&db, 5), done(0));
        assert_eq!((db.doc_cache_stats().docs, db.doc_cache_stats().written), (config.max_docs.min(1), 0));
    }
}

// ts: TenantCacheKeyGuard › persists the cache with the supplied cache key
// ts: TenantCacheKeyGuard › salts a password-derived cache key with the user's signing key
#[test]
fn only_for_this_user() {
    let (t, store) = with_docs(4);
    let db = t.open_db("notes").unwrap();
    let id = db.create(None, &[("title", json!("Quarterly report"))]).unwrap().id;
    db.get(&id).unwrap();
    t.save_caches().unwrap();
    let raw = store.bytes("doc", &format!("{T}/notes/{id}"));
    assert!(!raw.windows(9).any(|w| w == b"Quarterly"));
    // Someone else on this device, even with the same password, starts from nothing.
    let b = second_device(&t);
    let other = b.open_db("notes").unwrap();
    pull(&other, &db);
    b.set_cache_store(Some(store.clone()));
    assert_eq!((value(&other, &id, "title"), how(&other)), (json!("Quarterly report"), (0, 0, 1)));
}

// ---- what must not come from the cache

#[test]
fn never_what_does_not_count() {
    let (t, store) = with_docs(4);
    let b = second_device(&t);
    let (db, other) = (t.open_db("crm").unwrap(), b.open_db("crm").unwrap());
    let id = &create(&db, 1)[0];
    pull(&other, &db);
    set(&other, id, "idx", json!("theirs"));
    pull(&db, &other);
    assert_eq!(value(&db, id, "idx"), json!("theirs"));
    t.save_caches().unwrap();
    // Their change is out once they are, whatever was kept.
    t.revoke_user(&people().admin_key, &people().other.username, None).unwrap();
    let now = value(&db, id, "idx");
    restart(&t, &store);
    assert_eq!(value(&db, id, "idx"), now);
    t.set_doc_cache(DocCacheConfig { max_docs: 0, is_stored: false, ..Default::default() });
    assert_eq!(value(&db, id, "idx"), now);
}

#[test]
fn gone_for_good() {
    let (t, store) = with_docs(1);
    let db = t.open_db("crm").unwrap();
    let ids = create(&db, 3);
    warm(&db, 5);
    assert_eq!(store.names("doc").len(), 3);
    db.purge(&ids[0]).unwrap();
    db.purge(&ids[2]).unwrap();
    assert_eq!(store.names("doc"), [format!("{T}/crm/{}", ids[1])]);
    assert!(db.get(&ids[0]).is_err());
    // Without the key nobody can read it, so it does not stay here.
    t.keys().delete(T, "default");
    assert!(db.get(&ids[1]).is_err());
    assert!(store.names("doc").is_empty());
}

#[test]
fn copies_can_both_be_changed() {
    let (t, _) = with_docs(4);
    let db = t.open_db("crm").unwrap();
    let id = &create(&db, 1)[0];
    let (mut one, mut two) = (db.get(id).unwrap(), db.get(id).unwrap());
    db.change(&mut one, &[("a", json!(1))]).unwrap();
    db.change(&mut two, &[("b", json!(2))]).unwrap();
    let all: BTreeSet<String> =
        ["a", "b"].iter().filter(|f| db.get(id).unwrap().get(**f).unwrap().is_some()).map(|f| f.to_string()).collect();
    assert_eq!(all.len(), 2);
}

// ---- keys that come and go

// ts: KeyVisibilityReconciliation › hides, reveals, purges, and re-reveals named-key documents and view entries
#[test]
fn with_a_key_and_without() {
    use mindoodb_core::db::NewDoc;
    use mindoodb_core::view::{Column, Order, View};
    let t = tenant();
    let (b, store) = (second_device(&t), Arc::new(Watched::default()));
    b.set_cache_store(Some(store.clone()));
    t.keys().set(T, "project-alpha", vec![9; 32], None).unwrap();
    let (db, reader) = (t.open_db("secrets").unwrap(), b.open_db("secrets").unwrap());
    let values = json!({ "title": "Project Alpha", "department": "Restricted", "rank": 1 }).as_object().unwrap().clone();
    let id = db.create_docs(&[NewDoc { key_id: Some("project-alpha"), values, ..Default::default() }]).unwrap().remove(0).id;
    pull(&reader, &db);
    let columns = vec![Column::category("department"), Column::sorted("rank", Order::Ascending)];
    let mut view = View::of(columns).from(&reader).build().unwrap();
    let mut shown = || {
        view.update().unwrap();
        let mut nav = view.nav().documents_only();
        nav.expand_all();
        let docs: Vec<String> = nav.forward().map(|e| e.unwrap().id.clone()).collect();
        docs
    };
    let hidden = |shown: Vec<String>| {
        assert!(reader.doc_ids(&[]).unwrap().is_empty() && shown.is_empty());
        assert!(why(reader.get(&id)).contains("not found"));
        assert!(store.names("doc").is_empty());
    };
    hidden(shown());
    for _ in 0..2 {
        b.keys().set(T, "project-alpha", vec![9; 32], None).unwrap();
        assert_eq!((reader.doc_ids(&[]).unwrap(), shown()), (vec![id.clone()], vec![id.clone()]));
        assert_eq!(value(&reader, &id, "title"), json!("Project Alpha"));
        b.save_caches().unwrap();
        assert_eq!(store.names("doc").len(), 1);
        b.keys().delete(T, "project-alpha");
        hidden(shown());
    }
}

// ts: KeyVisibilityReconciliation › skips the visibility scan on a warm restart with an unchanged KeyBag
#[test]
fn the_same_keys_as_before() {
    let dir = Dir::new("same-keys");
    let id = {
        let t = on_disk(&dir);
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let db = t.open_db("secrets").unwrap();
        let id = create(&db, 1).remove(0);
        db.summary().unwrap().update().unwrap();
        t.save_caches().unwrap();
        id
    };
    let t = on_disk(&dir);
    let db = t.open_db("secrets").unwrap();
    let summary = db.summary().unwrap();
    summary.update().unwrap();
    // Nothing was read for it.
    assert_eq!((summary.len().unwrap(), how(&db)), (1, (0, 0, 0)));
    t.keys().delete(T, "default");
    summary.update().unwrap();
    assert_eq!((summary.len().unwrap(), db.doc_ids(&[]).unwrap()), (0, vec![]));
    assert!(db.get(&id).is_err());
}

// ts: IterateChangesSince › evicts cold documents when the cache budget is exceeded
#[test]
fn the_oldest_makes_room() {
    let t = tenant();
    t.set_doc_cache(DocCacheConfig { max_docs: 2, is_stored: false, ..Default::default() });
    let db = t.open_db("bounded").unwrap();
    let ids = create(&db, 3);
    t.set_doc_cache(DocCacheConfig { max_docs: 2, is_stored: false, ..Default::default() });
    [0, 1, 2, 0].iter().for_each(|i| _ = db.get(&ids[*i]).unwrap());
    let s = db.doc_cache_stats();
    assert_eq!((s.replayed, s.hits, s.docs), (4, 0, 2));
}
