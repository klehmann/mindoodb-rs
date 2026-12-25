//! Taking over stores of single files, as older Node servers have them. Ported from
//! `ServerSqliteStore.test.ts`.
//! And going on with such a store as it is.
use mindoodb_core::store::{Cursor, FileBackend, FileStores, SqliteStores, Stores};
use mindoodb_core::tenant::Kind;
use mindoodb_core::{Entry, Store};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

struct Dir(PathBuf);
impl Dir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("mdbrs-files-{}", mindoodb_core::ids::uuid_v4())))
    }
    fn json(&self, name: &str) -> Value {
        serde_json::from_slice(&std::fs::read(self.0.join(name)).unwrap()).unwrap()
    }
    fn has(&self, name: &str) -> bool {
        self.0.join(name).exists()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn entries(n: usize) -> Vec<Entry> {
    let one = |i: usize| {
        let size = if i.is_multiple_of(10) { 100 * 1024 } else { 40 };
        // Not in the order of their names or of the time.
        let mut meta = json!({
            "entryType": "doc_change", "id": format!("doc{}_d_{i}", i % 7), "contentHash": format!("c0ffee{i:08x}"), "docId": format!("doc{}", i % 7),
            "dependencyIds": [], "createdAt": 2000 - i, "createdByPublicKey": "author-key", "decryptionKeyId": "default", "signature": "AQIDBA==",
            "metadataSignature": "BAUG", "originalSize": size, "encryptedSize": size,
        });
        if !i.is_multiple_of(3) {
            meta["receivedAt"] = json!(5000 + i);
            meta["receivedByPublicKey"] = json!("witness-key");
        }
        Entry { meta: serde_json::from_value(meta).unwrap(), data: (0..size).map(|j| ((i * 31 + j) % 251) as u8).collect() }
    };
    (0..n).map(one).collect()
}
fn write_files(dir: &Path, all: &[Entry], are_numbered: bool) {
    for part in ["entries", "content", "metadata-segments"] {
        std::fs::create_dir_all(dir.join(part)).unwrap();
    }
    for (i, e) in all.iter().enumerate() {
        let mut meta = json!(e.meta);
        meta["receiptOrder"] = if are_numbered { json!(i + 1) } else { Value::Null };
        meta.as_object_mut().unwrap().retain(|_, v| !v.is_null());
        std::fs::write(dir.join("entries").join(format!("{}.json", e.meta.id)), meta.to_string()).unwrap();
        std::fs::write(dir.join("content").join(format!("{}.bin", e.meta.content_hash)), &e.data).unwrap();
    }
    std::fs::write(dir.join("entries/half.json.tmp-1"), "{").unwrap();
    std::fs::write(dir.join("metadata-index.json"), "[]").unwrap();
}
fn order(s: &Store) -> Vec<String> {
    s.scan(None, 10_000).unwrap().0.into_iter().map(|m| m.id).collect()
}
fn assert_same(s: &Store, all: &[Entry]) {
    for e in all {
        let got = s.get(std::slice::from_ref(&e.meta.id)).unwrap().remove(0);
        assert!(got.data == e.data);
        let without = |m: &mindoodb_core::EntryMeta| {
            let mut v = json!(m);
            v.as_object_mut().unwrap().remove("receiptOrder");
            v
        };
        assert_eq!(without(&got.meta), without(&e.meta));
    }
}

// ts: ServerSqliteStore › starts a new database directly on sqlite and claims its directory
#[test]
fn a_new_store() {
    let d = Dir::new();
    let mut s = Store::open_dir(&d.0).unwrap();
    s.put(&entries(5)).unwrap();
    assert_eq!((s.count().unwrap(), d.json("store-backend.json")["backend"].as_str(), d.has("entries")), (5, Some("sqlite"), false));
}

// ts: ServerSqliteStore › moves an existing file store into sqlite on first use and keeps receipt order
#[test]
fn moves_the_files() {
    let (d, all) = (Dir::new(), entries(450));
    write_files(&d.0, &all, true);
    let s = Store::open_dir(&d.0).unwrap();
    assert_same(&s, &all);
    assert_eq!(order(&s), all.iter().map(|e| e.meta.id.clone()).collect::<Vec<_>>());
    let marker = d.json("store-backend.json");
    assert_eq!((&marker["backend"], &marker["migratedFrom"], &marker["entries"]), (&json!("sqlite"), &json!("file"), &json!(450)));
    assert!(!d.has("sqlite-migration.json") && !d.has("entries") && !d.has("content"));
    assert!(d.has("legacy-file-store/entries") && d.has("legacy-file-store/metadata-index.json"));
    drop(s);
    let mut again = Store::open_dir(&d.0).unwrap();
    again.put(&entries(451)[450..]).unwrap();
    assert_eq!((again.count().unwrap(), order(&again).last().unwrap().as_str()), (451, "doc2_d_450"));
}

#[test]
fn files_without_numbers_go_by_time() {
    let (d, all) = (Dir::new(), entries(20));
    write_files(&d.0, &all, false);
    assert_eq!(order(&Store::open_dir(&d.0).unwrap()), all.iter().rev().map(|e| e.meta.id.clone()).collect::<Vec<_>>());
}

#[test]
fn goes_on_where_it_was_stopped() {
    let (d, all) = (Dir::new(), entries(300));
    // By the Node server, after two times twenty entries.
    let marker = d.0.join("store-backend.json");
    let mut half = Store::open_dir(&d.0).unwrap();
    half.put(&all[..40]).unwrap();
    let epoch = half.epoch.clone();
    drop(half);
    std::fs::remove_file(&marker).unwrap();
    write_files(&d.0, &all, true);
    let cursor = Cursor { receipt_order: 40, id: all[39].meta.id.clone() };
    std::fs::write(
        d.0.join("sqlite-migration.json"),
        json!({ "attempts": 1, "checkpoint": { "cursor": cursor, "copied": 40 } }).to_string(),
    )
    .unwrap();
    let s = Store::open_dir(&d.0).unwrap();
    assert_same(&s, &all);
    assert_eq!((order(&s).len(), &s.epoch), (300, &epoch));
    drop(s);
    // Or just before the files were put away.
    write_files(&d.0.join("late"), &all[..1], true);
    std::fs::remove_dir_all(d.0.join("legacy-file-store")).unwrap();
    std::fs::rename(d.0.join("late/entries"), d.0.join("entries")).unwrap();
    assert_eq!(Store::open_dir(&d.0).unwrap().count().unwrap(), 300);
    assert!(!d.has("entries"));
}

/// It says what is wrong and leaves the files as they are.
#[test]
fn a_damaged_store_stays_as_it_is() {
    let (d, all) = (Dir::new(), entries(30));
    write_files(&d.0, &all, true);
    let missing = d.0.join("content").join(format!("{}.bin", all[5].meta.content_hash));
    std::fs::remove_file(&missing).unwrap();
    for attempt in 1..=2 {
        let e = format!("{:#}", Store::open_dir(&d.0).err().unwrap());
        assert!(e.contains("nothing was changed") && e.contains(&all[5].meta.id), "{e}");
        assert!(!d.has("store-backend.json") && d.has("entries") && !d.has("legacy-file-store"));
        assert_eq!(d.json("sqlite-migration.json"), json!({ "attempts": attempt, "checkpoint": null }));
    }
    // With the file back everything is there.
    std::fs::write(missing, &all[5].data).unwrap();
    assert_same(&Store::open_dir(&d.0).unwrap(), &all);
}

/// Whoever needs the other entries has them.
// ts: ServerSqliteStore › keeps serving the file store when the move fails, and gives up after the attempt limit
#[test]
fn goes_on_with_the_files_if_they_cannot_be_moved() {
    let (d, all) = (Dir::new(), entries(32));
    let dir = d.0.join("broken/docs");
    write_files(&dir, &all[..30], true);
    let missing = dir.join("content").join(format!("{}.bin", all[5].meta.content_hash));
    std::fs::remove_file(&missing).unwrap();
    let stores = SqliteStores::plain(&d.0);
    let open = || Store::new(stores.open("broken", Kind::Docs).unwrap()).unwrap();
    for attempt in 1..=4 {
        let mut s = open();
        assert_eq!(s.count().unwrap(), 30 + attempt / 2);
        assert_same(&s, &all[6..30]);
        assert!(!d.has("broken/docs/store-backend.json") && !d.has("broken/docs/store.db") && !d.has("broken/docs/blobs"));
        assert_eq!(d.json("broken/docs/sqlite-migration.json")["attempts"], attempt.min(3));
        // New ones go there, too.
        if attempt % 2 == 1 {
            s.put(&all[30 + attempt as usize / 2..][..1]).unwrap();
        }
    }
    assert!(d.has("broken/docs/entries"));
    // The file is back, and someone wants it tried again.
    std::fs::write(missing, &all[5].data).unwrap();
    assert!(!d.has("broken/docs/store.db") && open().count().unwrap() == 32);
    std::fs::remove_file(dir.join("sqlite-migration.json")).unwrap();
    let s = open();
    assert_same(&s, &all);
    assert_eq!((order(&s), d.json("broken/docs/store-backend.json")["entries"].as_i64()), (ids(&all), Some(32)));
    assert!(!d.has("broken/docs/entries") && !d.has("broken/docs/files-index.db"));
}

/// The index and what TypeScript keeps are damaged again and again.
// ts: BasicOnDiskContentAddressedStore.stress › fault-injection loop recovers from stale snapshots and stale segments
#[test]
fn nothing_but_the_files_counts() {
    let (d, all) = (Dir::new(), entries(400));
    let index = d.0.join("files-index.db");
    let mut stale = vec![];
    for (round, part) in all.chunks(40).enumerate() {
        files(&d).put(part).unwrap();
        let now = std::fs::read(&index).unwrap();
        match round % 4 {
            // An index from before.
            0 => _ = stale.is_empty() || std::fs::write(&index, &stale).is_ok(),
            1 => std::fs::write(&index, &now[..now.len() / 2]).unwrap(),
            2 => {
                let mut torn = now.clone();
                let from = torn.len() / 2;
                torn[from..].iter_mut().for_each(|b| *b = !*b);
                std::fs::write(&index, torn).unwrap();
            }
            _ => std::fs::remove_file(&index).unwrap(),
        }
        stale = now;
        std::fs::write(d.0.join("metadata-index.json"), "[]").unwrap();
        std::fs::write(d.0.join("metadata-segments/1.json"), "[").unwrap();
        // Damage inside of it shows when that part is read. Then it is made again the next time.
        for _ in 0..2 {
            let _ = files(&d).scan(None, 10_000);
        }
        let s = files(&d);
        assert_eq!(order(&s), ids(&all[..(round + 1) * 40]), "round {round}");
        assert_same(&s, part);
    }
}

fn files(d: &Dir) -> Store {
    Store::new(Box::new(FileBackend::open(&d.0).unwrap())).unwrap()
}
fn ids(all: &[Entry]) -> Vec<String> {
    all.iter().map(|e| e.meta.id.clone()).collect()
}

/// The files count, whatever became of the index and whoever changed them.
// ts: ChangefeedIndex › loads unsorted entries and inserts out-of-order entries in place
#[test]
// ts: BasicOnDiskContentAddressedStore › rebuilds index on restart when metadata segment is stale
fn goes_on_with_single_files() {
    let (d, all) = (Dir::new(), entries(60));
    write_files(&d.0, &all[..40], true);
    std::fs::write(d.0.join("store-epoch.json"), r#"{"epoch":"of-node"}"#).unwrap();
    let mut s = files(&d);
    assert_same(&s, &all[..40]);
    // Nothing is touched before the first change.
    assert_eq!((order(&s), s.epoch.as_str(), d.has("metadata-index.json")), (ids(&all[..40]), "of-node", true));
    s.put(&all[40..50]).unwrap();
    assert!(!d.has("metadata-index.json") && !d.has("store-backend.json"));
    let written = d.json(&format!("entries/{}.json", all[45].meta.id));
    assert_eq!((&written["receiptOrder"], &written["signature"]), (&json!(46), &json!("AQIDBA==")));
    assert!(std::fs::read(d.0.join(format!("content/{}.bin", all[40].meta.content_hash))).unwrap() == all[40].data);
    drop(s);

    // Someone else deletes one, changes one and writes one.
    let file = |i: usize| d.0.join(format!("entries/{}.json", all[i].meta.id));
    std::fs::remove_file(file(3)).unwrap();
    let mut meta = json!(all[4].meta);
    (meta["receiptOrder"], meta["receivedAt"]) = (json!(51), json!(77));
    std::fs::write(d.0.join("new"), meta.to_string()).unwrap();
    std::fs::rename(d.0.join("new"), file(4)).unwrap();
    let mut meta = json!(all[50].meta);
    meta["receiptOrder"] = json!(52);
    std::fs::write(file(50), meta.to_string()).unwrap();
    std::fs::write(d.0.join(format!("content/{}.bin", all[50].meta.content_hash)), &all[50].data).unwrap();
    let mut expected = ids(&all[..50]);
    let changed = expected.remove(4);
    expected.remove(3);
    expected.extend([changed, all[50].meta.id.clone()]);
    let check = || {
        let mut s = files(&d);
        assert_eq!((order(&s), s.epoch.as_str()), (expected.clone(), "of-node"));
        // Which documents changed, by their last entry. The files come in any order.
        let doc = |id: &String| id.split_once("_d_").unwrap().0.to_string();
        let mut docs: Vec<String> = vec![];
        for d in expected.iter().map(doc) {
            docs.retain(|o| *o != d);
            docs.push(d);
        }
        assert_eq!(s.changed_docs(0, None).unwrap().into_iter().map(|(d, _)| d).collect::<Vec<_>>(), docs);
        let changed = s.get(std::slice::from_ref(&all[4].meta.id)).unwrap().remove(0);
        assert!(changed.meta.received_at == Some(77) && changed.data == all[4].data);
        // The next one gets the next number.
        s.put(&all[51..52]).unwrap();
        assert_eq!(d.json(&format!("entries/{}.json", all[51].meta.id))["receiptOrder"], 53);
        s.delete(std::slice::from_ref(&all[51].meta.id)).unwrap();
        assert!(!file(51).exists() && !d.has(&format!("content/{}.bin", all[51].meta.content_hash)));
    };
    check();
    // Node gives a number again if that entry is gone.
    let mut meta = json!(all[52].meta);
    meta["receiptOrder"] = json!(53);
    std::fs::write(file(52), meta.to_string()).unwrap();
    std::fs::write(d.0.join(format!("content/{}.bin", all[52].meta.content_hash)), &all[52].data).unwrap();
    let mut s = files(&d);
    assert_eq!((order(&s).len(), s.epoch == "of-node"), (expected.len() + 1, false));
    s.delete(std::slice::from_ref(&all[52].meta.id)).unwrap();
    drop(s);
    std::fs::write(d.0.join("store-epoch.json"), r#"{"epoch":"of-node"}"#).unwrap();
    // Without the index, or with one that is damaged.
    std::fs::remove_file(d.0.join("files-index.db")).unwrap();
    check();
    std::fs::write(d.0.join("files-index.db"), vec![7; 20_000]).unwrap();
    check();
    // The numbers mean something else with another epoch.
    std::fs::write(d.0.join("store-epoch.json"), r#"{"epoch":"another"}"#).unwrap();
    assert_eq!((files(&d).epoch.as_str(), order(&files(&d))), ("another", expected));
}

#[test]
fn single_files_without_numbers_get_some() {
    let (d, all) = (Dir::new(), entries(20));
    write_files(&d.0, &all, false);
    std::fs::write(d.0.join("store-epoch.json"), r#"{"epoch":"of-node"}"#).unwrap();
    let s = files(&d);
    assert_eq!(order(&s), all.iter().rev().map(|e| e.meta.id.clone()).collect::<Vec<_>>());
    assert_eq!((s.epoch == "of-node", d.json(&format!("entries/{}.json", all[19].meta.id))["receiptOrder"].as_i64()), (false, Some(1)));
}

/// A directory that is in SQLite stays there.
// ts: ServerSqliteStore › StoreFactory serves sqlite for a moved store even when configured as file
#[test]
fn stores_of_single_files() {
    let (d, all) = (Dir::new(), entries(12));
    Store::open_dir(d.0.join("old/docs")).unwrap().put(&all).unwrap();
    let stores = FileStores::new(&d.0);
    let open = |id: &str| Store::new(stores.open(id, Kind::Docs).unwrap()).unwrap();
    assert_same(&open("old"), &all);
    open("new").put(&all).unwrap();
    assert!(d.has("new/docs/entries") && !d.has("old/docs/entries"));
    assert_eq!(stores.db_ids().unwrap().into_iter().collect::<Vec<_>>(), ["new", "old"]);
    // And can be moved there later.
    let moved = Store::open_dir(d.0.join("new/docs")).unwrap();
    assert_same(&moved, &all);
    assert!(d.has("new/docs/store-backend.json") && !d.has("new/docs/entries"));
}

/// Node and Rust take turns in the same directory.
#[test]
#[ignore = "needs MINDOODB_DIR with a build, and node"]
fn in_turns_with_typescript() {
    let d = Dir::new();
    let store = d.0.join("main/docs");
    let open = || Store::new(Box::new(FileBackend::open(&store).unwrap())).unwrap();
    let all = entries(60);
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../interop/store-file.cjs");
    let node = |expected: &Store| {
        let ids = order(expected);
        let done = std::process::Command::new("node").args([script, "--turn", d.0.to_str().unwrap(), &ids.join(",")]).output().unwrap();
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
        serde_json::from_slice::<Value>(&done.stdout).unwrap()
    };
    let mut s = open();
    for turn in 0..3 {
        s.put(&all[turn * 20..(turn + 1) * 20]).unwrap();
        s.delete(std::slice::from_ref(&all[turn * 20 + 3].meta.id)).unwrap();
        let epoch = s.epoch.clone();
        let (before, last) = (order(&s), s.max_order());
        drop(s);
        // It checks what is there, adds two, gives one a receipt and deletes the first one.
        let answer = node(&open());
        s = open();
        assert_eq!((answer["epoch"].as_str().unwrap(), s.epoch.as_str()), (epoch.as_str(), epoch.as_str()));
        let mut expected = before[1..].to_vec();
        let confirmed = expected.remove(0);
        expected.extend([format!("n_d_{last}a"), format!("n_d_{last}b"), confirmed.clone()]);
        assert_eq!(order(&s), expected);
        let got = s.get(&expected).unwrap();
        assert_eq!(got.last().unwrap().meta.received_at, Some(4711));
        assert!(got
            .iter()
            .filter(|e| e.meta.id.starts_with("n_"))
            .all(|e| mindoodb_core::crypto::sha256_hex(&e.data) == e.meta.content_hash));
    }
}

/// MDB_FILES_DIR: filled by `interop/store-file.cjs --write-files`.
#[test]
#[ignore = "needs MDB_FILES_DIR"]
fn files_of_typescript() {
    let s = Store::open_dir(Path::new(&std::env::var("MDB_FILES_DIR").unwrap()).join("main/docs")).unwrap();
    let got = s.get(&s.all_ids().unwrap()).unwrap();
    assert_eq!((got.len(), got.iter().filter(|e| e.data.len() == 100_000).count()), (30, 3));
    assert!(got.iter().all(|e| mindoodb_core::crypto::sha256_hex(&e.data) == e.meta.content_hash));
    assert_eq!(order(&s), (0..30).map(|i| format!("d_d_{i}")).collect::<Vec<_>>());
}
