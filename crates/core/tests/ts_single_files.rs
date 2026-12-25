//! Taking over stores of single files, as older Node servers have them. Ported from
//! `ServerSqliteStore.test.ts`; where that server goes on with the files, this one reports it.
use mindoodb_core::store::Cursor;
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

/// The Node server goes on with the files then. This one has no such store: it says what is
/// wrong and leaves them as they are.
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
