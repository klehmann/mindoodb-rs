//! Stores for what can be computed again. Counterpart of the TypeScript suite
//! LocalCacheStore.
mod common;
use anyhow::{bail, Result};
use common::*;
use mindoodb_core::cache::*;
use mindoodb_core::clock;
use mindoodb_core::lock::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{mpsc, Arc};

const PASSWORD: &str = "test-password-123";

fn ids(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| id.to_string()).collect()
}
fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}
fn missing(s: &dyn CacheStore) {
    assert_eq!(s.get("doc", "missing").unwrap(), None);
    assert_eq!(s.list("nonexistent", "").unwrap(), ids(&[]));
}
fn put_and_get(s: &dyn CacheStore) {
    s.put("doc", "id1", &[1, 2, 3]).unwrap();
    assert_eq!(s.get("doc", "id1").unwrap(), Some(vec![1, 2, 3]));
    s.put("doc", "id1", &[4]).unwrap();
    assert_eq!(s.get("doc", "id1").unwrap(), Some(vec![4]));
}
fn types_are_apart(s: &dyn CacheStore) {
    s.put("doc", "id1", &[1]).unwrap();
    s.put("vv", "id1", &[2]).unwrap();
    assert_eq!((s.get("doc", "id1").unwrap(), s.get("vv", "id1").unwrap()), (Some(vec![1]), Some(vec![2])));
    assert_eq!(s.get_many("doc", &ids(&["id1"])).unwrap(), [Some(vec![1])]);
    assert_eq!(s.get_many("vv", &ids(&["id1"])).unwrap(), [Some(vec![2])]);
    s.delete("doc", "id1").unwrap();
    s.delete("doc", "never there").unwrap();
    assert_eq!((s.get("doc", "id1").unwrap(), s.get("vv", "id1").unwrap()), (None, Some(vec![2])));
}
fn lists(s: &dyn CacheStore) {
    for (kind, id) in [("doc", "a"), ("doc", "b"), ("vv", "c")] {
        s.put(kind, id, &[1]).unwrap();
    }
    assert_eq!(sorted(s.list("doc", "").unwrap()), ["a", "b"]);
    assert_eq!((s.list("vv", "").unwrap(), s.list("other", "").unwrap()), (ids(&["c"]), ids(&[])));
}
fn clears(s: &dyn CacheStore) {
    s.put("doc", "a", &[1]).unwrap();
    s.put("vv", "b", &[2]).unwrap();
    s.clear().unwrap();
    assert_eq!((s.get("doc", "a").unwrap(), s.get("vv", "b").unwrap(), s.list("doc", "").unwrap()), (None, None, ids(&[])));
    s.put("doc", "a", &[1]).unwrap();
    assert_eq!(s.get("doc", "a").unwrap(), Some(vec![1]));
}
fn many(s: &dyn CacheStore) {
    s.put("doc", "a", &[1]).unwrap();
    s.put("doc", "tenant/store/c", &[3]).unwrap();
    let found = s.get_many("doc", &ids(&["a", "missing", "tenant/store/c", "alsoMissing", "a"])).unwrap();
    assert_eq!(found, [Some(vec![1]), None, Some(vec![3]), None, Some(vec![1])]);
    assert_eq!(s.get_many("doc", &[]).unwrap(), Vec::<Option<Vec<u8>>>::new());
}
fn odd_names(s: &dyn CacheStore) {
    let long = "x/Y".repeat(100);
    let all = ["t/db1/a", "t/db1/b", "t/db10/a", "t/db1x", "t/db2/a", "t/db1/😀", "t/db1/\u{ffff}", "T/DB1/A", "../up", ".", &long];
    for id in all {
        s.put("doc", id, id.as_bytes()).unwrap();
    }
    s.put("docd", "t/db1/a#1", b"delta").unwrap();
    assert_eq!(sorted(s.list("doc", "").unwrap()), sorted(ids(&all)));
    assert_eq!(sorted(s.list("doc", "t/db1/").unwrap()), sorted(ids(&["t/db1/a", "t/db1/b", "t/db1/😀", "t/db1/\u{ffff}"])));
    assert_eq!(s.list("docd", "t/db1/").unwrap(), ["t/db1/a#1"]);
    for id in all {
        assert_eq!(s.get("doc", id).unwrap().unwrap(), id.as_bytes());
    }
}
const ALL: [fn(&dyn CacheStore); 7] = [missing, put_and_get, types_are_apart, lists, clears, many, odd_names];

// ts: LocalCacheStore › should return null for missing keys
// ts: LocalCacheStore › should put and get values
// ts: LocalCacheStore › should overwrite existing values
// ts: LocalCacheStore › should isolate types
// ts: LocalCacheStore › should delete values
// ts: LocalCacheStore › should list ids by type
// ts: LocalCacheStore › should clear all data
// ts: LocalCacheStore › getMany returns values in input order with nulls for misses
// ts: LocalCacheStore › getMany returns empty array for empty input
// ts: LocalCacheStore › getMany respects type isolation
#[test]
fn in_memory() {
    ALL.iter().for_each(|f| f(&MemoryCache::default()));
}

// ts: LocalCacheStore › should return null for missing keys
// ts: LocalCacheStore › should put and get values
// ts: LocalCacheStore › should handle ids with slashes
// ts: LocalCacheStore › should delete values
// ts: LocalCacheStore › should list ids by type
// ts: LocalCacheStore › should return empty list for missing type directory
// ts: LocalCacheStore › should clear all data
// ts: LocalCacheStore › getMany returns values in input order with nulls for misses
#[test]
fn in_files() {
    for f in ALL {
        let dir = Dir::new("cache");
        f(&DirCache::new(&dir.0));
        // Nothing beside it.
        assert!(!dir.0.with_file_name("up").exists());
    }
}

// ts: LocalCacheStore › puts, overwrites, gets and deletes per type
// ts: LocalCacheStore › getMany keeps the input order across batches, with nulls for misses
// ts: LocalCacheStore › lists ids of a type and of a prefix
#[test]
fn in_sqlite() {
    ALL.iter().for_each(|f| f(&SqliteCache::in_memory().unwrap()));
    let s = SqliteCache::in_memory().unwrap();
    let names: Vec<String> = (0..450).map(|i| format!("id{i}")).collect();
    names.iter().for_each(|id| s.put("doc", id, id.as_bytes()).unwrap());
    let mut asked: Vec<String> = names.iter().rev().cloned().collect();
    asked.insert(201, "x".into());
    let found = s.get_many("doc", &asked).unwrap();
    assert!(found.iter().zip(&asked).all(|(f, id)| f.as_deref() == (id != "x").then_some(id.as_bytes())));
}

// ts: IndexedDbStoreBytes › tracks cache bytes across put overwrite delete and clear
// ts: IndexedDbStoreBytes › sums payload bytes for one LocalCacheStore type
// ts: IndexedDbStoreBytes › getMany batches reads in a single transaction and preserves ordering
// ts: IndexedDbStoreBytes › getMany respects type isolation
#[test]
fn how_much_is_kept() {
    let dir = Dir::new("cache-sizes");
    let all: [Box<dyn CacheStore>; 3] =
        [Box::<MemoryCache>::default(), Box::new(SqliteCache::in_memory().unwrap()), Box::new(DirCache::new(&dir.0))];
    for s in &all {
        let total = |kind| s.sizes(kind, "").unwrap().iter().map(|(_, n)| n).sum::<u64>();
        s.put("doc", "b", &[1, 2, 3]).unwrap();
        assert_eq!(total("doc"), 3);
        s.put("doc", "b", &[1, 2, 3, 4, 5]).unwrap();
        s.put("doc", "a", &[9, 9]).unwrap();
        s.put("text", "acme/main/engine", &[4, 5, 6, 7]).unwrap();
        s.put("text", "acme/notes/engine", &[8]).unwrap();
        s.put("text", "b", &[]).unwrap();
        assert_eq!((total("doc"), total("text"), total("other")), (7, 5, 0));
        assert_eq!(s.sizes("doc", "").unwrap(), [("a".into(), 2), ("b".into(), 5)]);
        assert_eq!(s.sizes("text", "acme/main").unwrap(), [("acme/main/engine".into(), 4)]);
        assert_eq!(s.get_many("doc", &ids(&["b", "x", "a"])).unwrap(), [Some(vec![1, 2, 3, 4, 5]), None, Some(vec![9, 9])]);
        assert_eq!((s.get_many("text", &ids(&["b", "a"])).unwrap(), s.get_many("doc", &[]).unwrap()), (vec![Some(vec![]), None], vec![]));
        s.delete("doc", "b").unwrap();
        assert_eq!(total("doc"), 2);
        s.clear().unwrap();
        assert_eq!((total("doc"), total("text")), (0, 0));
    }
}

#[test]
fn a_broken_file_is_started_anew() {
    let dir = Dir::new("cache-file");
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("c.cache");
    let keep = |s: &SqliteCache| s.put("doc", "a", &[1]).unwrap();
    keep(&SqliteCache::open(&path).unwrap());
    assert_eq!(SqliteCache::open(&path).unwrap().get("doc", "a").unwrap(), Some(vec![1]));
    std::fs::write(&path, [7; 9000]).unwrap();
    let s = SqliteCache::open(&path).unwrap();
    assert_eq!(s.get("doc", "a").unwrap(), None);
    keep(&s);
}

// ts: LocalCacheStore › should encrypt and decrypt round-trip
// ts: LocalCacheStore › should return null for missing keys
// ts: LocalCacheStore › should pass delete through
// ts: LocalCacheStore › should pass list through
// ts: LocalCacheStore › should handle large data
// ts: LocalCacheStore › getMany decrypts each entry and preserves order/nulls
#[test]
fn encrypted() {
    ALL.iter().for_each(|f| f(&EncryptedCache::with_key(MemoryCache::default(), [5; 32])));
    let s = EncryptedCache::with_password(MemoryCache::default(), PASSWORD, None).unwrap();
    let large: Vec<u8> = (0..100_000).map(|i| (i % 256) as u8).collect();
    s.put("doc", "large", &large).unwrap();
    assert_eq!(s.get("doc", "large").unwrap(), Some(large));
}

// ts: LocalCacheStore › should store encrypted data in inner store (not plaintext)
#[test]
fn what_is_below_is_encrypted() {
    let s = EncryptedCache::with_key(MemoryCache::default(), [5; 32]);
    s.put("doc", "id1", b"hello world").unwrap();
    let raw = s.inner.get("doc", "id1").unwrap().unwrap();
    assert!(raw.len() > 11 && !raw.windows(5).any(|w| w == b"hello"));
    // Something that is too short was never one of them.
    s.inner.put("doc", "id1", &[1, 2]).unwrap();
    assert_eq!(s.get("doc", "id1").unwrap(), None);
}

// ts: LocalCacheStore › should return null when decryption fails (wrong password)
// ts: LocalCacheStore › getMany returns null for entries that fail to decrypt
// ts: LocalCacheStore › derives a different key per salt context
#[test]
fn other_passwords_and_contexts() {
    let inner = Arc::new(MemoryCache::default());
    let with = |password: &str, context: Option<&str>| EncryptedCache::with_password(inner.clone(), password, context).unwrap();
    with(PASSWORD, Some("signing-key-a")).put("doc", "id1", &[7]).unwrap();
    let get = |s: EncryptedCache<_>| (s.get("doc", "id1").unwrap(), s.get_many("doc", &ids(&["id1", "id2"])).unwrap());
    let (nothing, found) = ((None, vec![None, None]), (Some(vec![7]), vec![Some(vec![7]), None]));
    assert_eq!(get(with(PASSWORD, Some("signing-key-a"))), found);
    assert_eq!(get(with(PASSWORD, Some("signing-key-b"))), nothing);
    assert_eq!(get(with(PASSWORD, None)), nothing);
    assert_eq!(get(with("other", Some("signing-key-a"))), nothing);
    let key = EncryptedCache::<MemoryCache>::derive_key(PASSWORD, Some("signing-key-a")).unwrap();
    assert_eq!(get(EncryptedCache::with_key(inner.clone(), key)), found);
}

/// Counts how often it is asked.
#[derive(Default)]
struct Asked(MemoryCache, AtomicUsize);
impl CacheStore for Asked {
    fn get(&self, kind: &str, id: &str) -> Result<Option<Vec<u8>>> {
        self.1.fetch_add(1, Relaxed);
        self.0.get(kind, id)
    }
    fn get_many(&self, kind: &str, ids: &[String]) -> Result<Vec<Option<Vec<u8>>>> {
        self.1.fetch_add(1, Relaxed);
        self.0.get_many(kind, ids)
    }
    fn put(&self, kind: &str, id: &str, value: &[u8]) -> Result<()> {
        self.0.put(kind, id, value)
    }
    fn delete(&self, kind: &str, id: &str) -> Result<()> {
        self.0.delete(kind, id)
    }
    fn list(&self, kind: &str, prefix: &str) -> Result<Vec<String>> {
        self.0.list(kind, prefix)
    }
    fn clear(&self) -> Result<()> {
        self.0.clear()
    }
}

// ts: LocalCacheStore › getMany returns empty array for empty input without touching inner store
#[test]
fn nothing_is_asked_for_nothing() {
    let s = EncryptedCache::with_key(Asked::default(), [5; 32]);
    assert!(s.get_many("doc", &[]).unwrap().is_empty());
    assert_eq!(s.inner.1.load(Relaxed), 0);
}

// ts: LocalCacheStore › refuses an empty password, whose key would be the same for everybody
#[test]
fn no_empty_password() {
    assert!(why(EncryptedCache::with_password(MemoryCache::default(), "", None)).contains("empty password"));
    assert!(why(EncryptedCache::<MemoryCache>::derive_key("", None)).contains("empty password"));
}

// ---- writing later

#[derive(Default)]
struct One {
    dirty: AtomicBool,
    fails: AtomicBool,
    flushed: AtomicUsize,
}
impl Cached for One {
    fn is_dirty(&self) -> bool {
        self.dirty.load(Relaxed)
    }
    fn flush(&self, _: &dyn CacheStore) -> Result<()> {
        if self.fails.load(Relaxed) {
            bail!("disk full")
        }
        self.flushed.fetch_add(1, Relaxed);
        self.dirty.store(false, Relaxed);
        Ok(())
    }
}
fn flusher(dirty: &[bool]) -> (Flusher, Vec<Arc<One>>) {
    let f = Flusher::new(Arc::new(MemoryCache::default()));
    let all: Vec<Arc<One>> = dirty.iter().map(|d| Arc::new(One { dirty: (*d).into(), ..Default::default() })).collect();
    all.iter().for_each(|o| f.register(o.clone()));
    (f, all)
}
fn flushed(all: &[Arc<One>]) -> Vec<usize> {
    all.iter().map(|o| o.flushed.load(Relaxed)).collect()
}

// ts: LocalCacheStore › should register and deregister cacheables
// ts: LocalCacheStore › should only flush dirty cacheables
// ts: LocalCacheStore › should flush on deregister if dirty
#[test]
fn only_what_is_dirty() {
    let (f, all) = flusher(&[true, false]);
    f.flush().unwrap();
    f.flush().unwrap();
    assert_eq!(flushed(&all), [1, 0]);
    all.iter().for_each(|o| o.dirty.store(true, Relaxed));
    let first: Arc<dyn Cached> = all[0].clone();
    f.deregister(&first).unwrap();
    assert_eq!(flushed(&all), [2, 0]);
    all[0].dirty.store(true, Relaxed);
    f.flush().unwrap();
    assert_eq!(flushed(&all), [2, 1]);
}

/// Its first flush waits until the test lets it go on, and may fail then.
#[derive(Default)]
struct Slow {
    version: AtomicUsize,
    known: AtomicUsize,
    written: Mutex<Vec<usize>>,
    gate: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<bool>)>>,
}
impl Cached for Slow {
    fn is_dirty(&self) -> bool {
        self.version.load(Relaxed) != self.known.load(Relaxed)
    }
    fn flush(&self, _: &dyn CacheStore) -> anyhow::Result<()> {
        let version = self.version.load(Relaxed);
        let gate = self.gate.lock().unwrap().take();
        if let Some((started, go_on)) = gate {
            started.send(())?;
            anyhow::ensure!(go_on.recv()?, "version {version} failed");
        }
        self.known.store(version, Relaxed);
        self.written.lock().unwrap().push(version);
        Ok(())
    }
}
/// Changes it while it is written, and lets `others` more ask for a flush meanwhile. What the
/// first one says, and which versions were written.
fn during_a_flush(works: bool, others: usize) -> (anyhow::Result<()>, Vec<usize>) {
    let (f, one) = (Flusher::new(Arc::new(MemoryCache::default())), Arc::new(Slow::default()));
    f.register(one.clone());
    let ((started, is_running), (go_on, gate)) = (mpsc::channel(), mpsc::channel());
    *one.gate.lock().unwrap() = Some((started, gate));
    one.version.store(1, Relaxed);
    let first = std::thread::scope(|s| {
        let first = s.spawn(|| f.flush());
        is_running.recv().unwrap();
        one.version.store(2, Relaxed);
        let late: Vec<_> = (0..others).map(|_| s.spawn(|| f.flush())).collect();
        std::thread::sleep(std::time::Duration::from_millis(30));
        go_on.send(works).unwrap();
        late.into_iter().for_each(|l| l.join().unwrap().unwrap());
        first.join().unwrap()
    });
    let written = one.written.lock().unwrap().clone();
    (first, written)
}

// ts: CacheManagerFlush › dispose during a running flush still persists the state changed since that flush started
#[test]
fn what_changes_during_a_flush_is_written_too() {
    assert_eq!(during_a_flush(true, 1).1, [1, 2]);
}
// ts: CacheManagerFlush › coalesces flushes requested during a run into one follow-up
#[test]
fn many_flushes_become_one() {
    assert_eq!(during_a_flush(true, 3).1, [1, 2]);
}
// ts: SingleFlight › still runs the follow-up when the in-flight run fails
#[test]
fn a_failed_flush_does_not_stop_the_next() {
    let (first, written) = during_a_flush(false, 3);
    assert_eq!((first.unwrap_err().to_string().as_str(), written), ("version 1 failed", vec![2]));
}

// ts: LocalCacheStore › should schedule flush on markDirty
#[test]
fn after_a_while() {
    clock::fix(Some(1000));
    let (mut f, all) = flusher(&[true]);
    f.interval_ms = 50;
    assert_eq!(f.tick().0, None);
    f.mark_dirty();
    clock::fix(Some(1030));
    f.mark_dirty();
    assert_eq!((f.tick().0, flushed(&all)), (Some(1050), vec![0]));
    clock::fix(Some(1050));
    assert_eq!((f.tick().0, flushed(&all)), (None, vec![1]));
    clock::fix(None);
}

// ts: LocalCacheStore › should flush all on dispose
// ts: LocalCacheStore › should handle flush errors gracefully
#[test]
fn one_that_fails() {
    let (f, all) = flusher(&[true, true]);
    all[0].fails.store(true, Relaxed);
    assert_eq!(why(f.flush()), "disk full");
    assert_eq!(flushed(&all), [0, 1]);
    all[0].fails.store(false, Relaxed);
    f.flush().unwrap();
    assert_eq!(flushed(&all), [1, 1]);
}
