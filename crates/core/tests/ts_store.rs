//! Ported from ContentAddressedStore, SqliteContentAddressedStore and the
//! mechanism part of SqliteSchema.
use mindoodb_core::bloom::{Bloom, BloomSummary};
use mindoodb_core::schema::{add_column, migrate, SchemaTooNew, Step};
use mindoodb_core::store::{is_missing_dependency, purge, MemoryBackend, MissingDependency, Purged, ScanFilter, Sizes, Stats};
use mindoodb_core::{now_ms, Entry, Store};
use rusqlite::Connection;
use serde_json::{json, Value};

const DATA: [u8; 5] = [10, 20, 30, 40, 50];

fn typed(doc: &str, id: &str, content: &str, deps: &[&str], kind: &str, at: i64) -> Entry {
    let meta = json!({
        "entryType": kind, "id": id, "contentHash": content, "docId": doc, "dependencyIds": deps, "createdAt": at,
        "createdByPublicKey": "test-public-key", "decryptionKeyId": "default", "signature": "AQIDBA==",
        "originalSize": 4, "encryptedSize": 5
    });
    Entry { meta: serde_json::from_value(meta).unwrap(), data: DATA.to_vec() }
}
fn entry(doc: &str, id: &str, content: &str) -> Entry {
    typed(doc, id, content, &[], "doc_change", now_ms())
}
fn linked(id: &str, deps: &[&str], kind: &str) -> Entry {
    typed("doc1", id, &format!("c{id}"), deps, kind, now_ms())
}
fn store(entries: &[Entry]) -> Store {
    let mut s = Store::in_memory().unwrap();
    s.put(entries).unwrap();
    s
}
fn strings(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| s.to_string()).collect()
}
fn ids<'a>(metas: impl IntoIterator<Item = &'a mindoodb_core::EntryMeta>) -> Vec<&'a str> {
    metas.into_iter().map(|m| m.id.as_str()).collect()
}
fn only(doc: &str) -> ScanFilter {
    ScanFilter { doc_id: Some(doc.into()), ..Default::default() }
}

// ts: ContentAddressedStore › should store and retrieve entries by id
// ts: SqliteContentAddressedStore › stores and retrieves entries by id
#[test]
fn put_and_get() {
    let s = store(&[entry("doc1", "id1", "content1")]);
    let got = s.get(&strings(&["id1"])).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!((got[0].meta.id.as_str(), &got[0].data[..]), ("id1", &DATA[..]));
}
// ts: ContentAddressedStore › should return empty array for non-existent ids
#[test]
fn unknown_ids_give_nothing() {
    assert!(store(&[]).get(&strings(&["nope"])).unwrap().is_empty());
}
// ts: ContentAddressedStore › should check which ids exist with hasEntries
#[test]
fn which_ids_exist() {
    let s = store(&[entry("doc1", "id1", "c1"), entry("doc1", "id2", "c2")]);
    let present = s.present(&strings(&["id1", "id2", "id3"])).unwrap();
    assert_eq!(present, strings(&["id1", "id2"]).into_iter().collect());
    assert_eq!(s.missing(&strings(&["id1", "id3"])).unwrap(), ["id3"]);
}
// ts: ContentAddressedStore › should get all entry ids
#[test]
fn all_ids() {
    assert_eq!(store(&[entry("doc1", "id1", "c1"), entry("doc2", "id2", "c2")]).all_ids().unwrap(), ["id1", "id2"]);
}
// ts: ContentAddressedStore › should deduplicate entries with same contentHash
// ts: SqliteContentAddressedStore › deduplicates content by hash
#[test]
fn equal_content_is_stored_once() {
    let s = store(&[entry("doc1", "id1", "same"), entry("doc2", "id2", "same")]);
    let got = s.get(&strings(&["id1", "id2"])).unwrap();
    assert_eq!((got[0].meta.doc_id.as_str(), got[1].meta.doc_id.as_str()), ("doc1", "doc2"));
    assert_eq!(got[0].data, got[1].data);
    assert_eq!(s.stats().unwrap(), Stats { entries: 2, contents: 1, docs: 2 });
}
// ts: ContentAddressedStore › should not overwrite entry with same id
#[test]
fn first_entry_wins() {
    let mut s = store(&[entry("doc1", "id1", "content1")]);
    assert_eq!(s.put(&[entry("doc1", "id1", "content2")]).unwrap(), 0);
    assert_eq!(s.get(&strings(&["id1"])).unwrap()[0].meta.content_hash, "content1");
    assert_eq!(s.stats().unwrap().contents, 1);
}
// ts: ContentAddressedStore › should handle entries with different contentHash independently
#[test]
fn different_content() {
    assert_eq!(
        store(&[entry("doc1", "id1", "c1"), entry("doc1", "id2", "c2")]).stats().unwrap(),
        Stats { entries: 2, contents: 2, docs: 1 }
    );
}
// ts: ContentAddressedStore › should find new entries for specific document
#[test]
fn entries_of_a_document() {
    let s = store(&[entry("doc1", "id1", "c1"), entry("doc1", "id2", "c2"), entry("doc2", "id3", "c3")]);
    // Rust has no list of known ids here: a caller continues behind its cursor.
    let first = s.scan_filtered(None, 1, &only("doc1")).unwrap();
    assert_eq!(ids(&s.scan_filtered(first.next.as_ref(), 10, &only("doc1")).unwrap().entries), ["id2"]);
    assert_eq!(ids(&s.doc_metas("doc2").unwrap()), ["id3"]);
}
// ts: ContentAddressedStore › should find all new entries across documents
#[test]
fn entries_across_documents() {
    let s = store(&[entry("doc1", "id1", "c1"), entry("doc2", "id2", "c2")]);
    let (_, cursor) = s.scan(None, 1).unwrap();
    assert_eq!(ids(&s.scan(cursor.as_ref(), 10).unwrap().0), ["id2"]);
}
// ts: ContentAddressedStore › should scan entries in stable order with cursor pagination
// ts: SqliteContentAddressedStore › scanEntriesSince and store head
#[test]
fn scan_in_pages() {
    let s = store(&[entry("doc1", "id1", "c1"), entry("doc1", "id2", "c2"), entry("doc2", "id3", "c3")]);
    assert_eq!(s.max_order(), 3);
    let one = s.scan_filtered(None, 2, &ScanFilter::default()).unwrap();
    assert_eq!((ids(&one.entries), one.more), (vec!["id1", "id2"], true));
    let two = s.scan_filtered(one.next.as_ref(), 2, &ScanFilter::default()).unwrap();
    assert_eq!((ids(&two.entries), two.more), (vec!["id3"], false));
}
// ts: ContentAddressedStore › should support doc filter in cursor scan
#[test]
fn scan_one_document() {
    let s = store(&[entry("docA", "id1", "c1"), entry("docB", "id2", "c2"), entry("docA", "id3", "c3")]);
    assert_eq!(ids(&s.scan_filtered(None, 100, &only("docA")).unwrap().entries), ["id1", "id3"]);
}
// ts: ContentAddressedStore › should paginate doc-filtered scan with cursor in (receiptOrder, id) order
#[test]
fn scan_one_document_in_pages() {
    let all: Vec<Entry> = ["docA", "docB", "docA", "docA", "docB"]
        .iter()
        .enumerate()
        .map(|(i, d)| entry(d, &format!("id{}", i + 1), &format!("c{i}")))
        .collect();
    let s = store(&all);
    let one = s.scan_filtered(None, 2, &only("docA")).unwrap();
    assert_eq!((ids(&one.entries), one.more), (vec!["id1", "id3"], true));
    let two = s.scan_filtered(one.next.as_ref(), 2, &only("docA")).unwrap();
    assert_eq!((ids(&two.entries), two.more), (vec!["id4"], false));
    let three = s.scan_filtered(two.next.as_ref(), 2, &only("docA")).unwrap();
    assert_eq!((three.entries.len(), three.more), (0, false));
    assert_eq!(three.next, two.next);
}
// ts: ContentAddressedStore › should combine doc filter with entryTypes and date range filters
#[test]
fn scan_with_all_filters() {
    let s = store(&[
        typed("docA", "id1", "c1", &[], "doc_create", 1000),
        typed("docA", "id2", "c2", &[], "doc_change", 1010),
        typed("docA", "id3", "c3", &[], "doc_change", 2000),
        typed("docB", "id4", "c4", &[], "doc_change", 1010),
    ]);
    let mut f = ScanFilter { entry_types: strings(&["doc_change"]), created_until: Some(1500), ..only("docA") };
    let page = s.scan_filtered(None, 100, &f).unwrap();
    assert_eq!((ids(&page.entries), page.more), (vec!["id2"], false));
    // From is inclusive, until is not.
    (f.created_from, f.created_until) = (Some(1010), Some(2000));
    assert_eq!(ids(&s.scan_filtered(None, 100, &f).unwrap().entries), ["id2"]);
}
// ts: ContentAddressedStore › should include known IDs in bloom summary
#[test]
fn bloom_knows_the_ids() {
    let sum = store(&[entry("doc1", "id1", "c1"), entry("doc2", "id2", "c2")]).bloom().unwrap();
    assert_eq!((sum.version.as_str(), sum.total_ids), ("bloom-v1", 2));
    let b = Bloom::from_summary(sum).unwrap();
    assert!(b.might_contain("id1") && b.might_contain("id2") && !b.might_contain("something else"));
}
/// tests/bloom.json comes from the TypeScript code (interop/vectors.cjs).
#[test]
fn bloom_equals_typescript() {
    let cases: Vec<Value> = serde_json::from_str(include_str!("bloom.json")).unwrap();
    for c in cases {
        let list: Vec<String> = serde_json::from_value(c["ids"].clone()).unwrap();
        let mut b = Bloom::new(list.len() as u64);
        list.iter().for_each(|i| b.insert(i));
        assert_eq!(serde_json::to_value(b.into_summary()).unwrap(), c["summary"]);
    }
}
#[test]
fn damaged_bloom_is_an_error() {
    let good = store(&[]).bloom().unwrap();
    let damage: [fn(&mut BloomSummary); 3] = [|b| b.bit_count = 0, |b| b.bit_count = 1 << 40, |b| b.hash_count = u64::MAX];
    for f in damage {
        let mut bad = good.clone();
        f(&mut bad);
        assert!(Bloom::from_summary(bad).is_err());
    }
}
// ts: ContentAddressedStore › should remove all entries for a document
#[test]
fn purge_removes_one_document() {
    let mut s = store(&[entry("doc1", "id1", "c1"), entry("doc1", "id2", "c2"), entry("doc2", "id3", "c3")]);
    assert_eq!(s.purge_doc("doc1").unwrap(), 2);
    assert_eq!(s.all_ids().unwrap(), ["id3"]);
}
// ts: ContentAddressedStore › should clean up orphaned content after purge
#[test]
fn purge_keeps_shared_content() {
    let mut s = store(&[entry("doc1", "id1", "unique"), entry("doc2", "id2", "shared"), entry("doc1", "id3", "shared")]);
    assert_eq!(s.stats().unwrap(), Stats { entries: 3, contents: 2, docs: 2 });
    s.purge_doc("doc1").unwrap();
    assert_eq!(s.stats().unwrap(), Stats { entries: 1, contents: 1, docs: 1 });
    assert_eq!(s.get(&strings(&["id2"])).unwrap()[0].data, DATA);
}
// ts: ContentAddressedStore › should resolve dependency chain
#[test]
fn dependencies_oldest_first() {
    let s = store(&[linked("id1", &[], "doc_create"), linked("id2", &["id1"], "doc_change"), linked("id3", &["id2"], "doc_change")]);
    assert_eq!(s.resolve("id3", None, None).unwrap(), ["id1", "id2", "id3"]);
}
// ts: ContentAddressedStore › should stop at specified entry type
#[test]
fn dependencies_stop_at_a_snapshot() {
    let s = store(&[linked("id1", &[], "doc_create"), linked("id2", &["id1"], "doc_snapshot"), linked("id3", &["id2"], "doc_change")]);
    assert_eq!(s.resolve("id3", Some("doc_snapshot"), None).unwrap(), ["id2", "id3"]);
}
// ts: ContentAddressedStore › throws with details when an entry in the middle of the chain is missing
#[test]
fn gap_in_the_dependencies() {
    let s = store(&[linked("id1", &[], "doc_create"), linked("id3", &["id2"], "doc_change")]);
    let e = s.resolve("id3", None, None).unwrap_err();
    assert!(is_missing_dependency(&e) && e.to_string().contains("id2"));
    let want = MissingDependency { start: "id3".into(), missing: "id2".into(), referenced_by: Some("id3".into()), depth: 1, resolved: 1 };
    assert_eq!(e.downcast_ref(), Some(&want));
}
// ts: ContentAddressedStore › throws when the start entry itself is missing
#[test]
fn missing_start() {
    let e = store(&[]).resolve("nope", None, None).unwrap_err();
    let want = MissingDependency { start: "nope".into(), missing: "nope".into(), referenced_by: None, depth: 0, resolved: 0 };
    assert_eq!(e.downcast_ref(), Some(&want));
}
// ts: ContentAddressedStore › does not count entries behind a stop entry or beyond maxDepth as missing
#[test]
fn unreached_gaps_do_not_count() {
    let s = store(&[linked("id2", &["id1"], "doc_snapshot"), linked("id3", &["id2"], "doc_change")]);
    assert_eq!(s.resolve("id3", Some("doc_snapshot"), None).unwrap(), ["id2", "id3"]);
    assert_eq!(s.resolve("id3", None, Some(1)).unwrap(), ["id2", "id3"]);
}
// ts: ContentAddressedStore › recognises the error by its message after a network hop
#[test]
fn missing_dependency_by_message() {
    let e = MissingDependency { start: "y".into(), missing: "x".into(), referenced_by: Some("y".into()), depth: 1, resolved: 1 };
    let text = "Missing dependency: entry x (referenced by y, 1 hop(s) from y, 1 entries resolved before it) is not in the store";
    assert_eq!(e.to_string(), text);
    assert!(is_missing_dependency(&anyhow::anyhow!(text)));
    assert!(!is_missing_dependency(&anyhow::anyhow!("something else")));
}

fn branched() -> Store {
    let mut s = linked("s", &["b"], "doc_snapshot");
    s.meta.extra.insert("snapshotHeadEntryIds".into(), json!(["b"]));
    s.meta.extra.insert("snapshotHeadHashes".into(), json!(["hb"]));
    store(&[
        linked("a", &[], "doc_create"),
        linked("b", &["a"], "doc_change"),
        linked("c", &["a"], "doc_change"),
        linked("d", &["b", "c"], "doc_change"),
        s,
    ])
}
// ts: ContentAddressedStore › should select snapshot by causal coverage and replay only uncovered entries
// ts: SqliteContentAddressedStore › materialization planning matches in-memory store
#[test]
fn plan_uses_the_snapshot() {
    let p = branched().plan("doc1").unwrap();
    assert_eq!((p.snapshot.as_deref(), p.apply), (Some("s"), strings(&["c", "d"])));
}
// ts: ContentAddressedStore › should provide batch plans for multiple docs
#[test]
fn plans_for_several_documents() {
    let s = store(&[typed("doc1", "d1a", "h1", &[], "doc_create", 1), typed("doc2", "d2a", "h2", &[], "doc_create", 1)]);
    for (doc, id) in [("doc1", "d1a"), ("doc2", "d2a")] {
        let p = s.plan(doc).unwrap();
        assert_eq!((p.doc_id.as_str(), p.snapshot, p.apply), (doc, None, strings(&[id])));
    }
}

/// A store file that is removed at the end.
struct File(std::path::PathBuf);
impl File {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("mdb-test-{}.db", mindoodb_core::ids::uuid_v4())))
    }
    fn open(&self) -> Store {
        Store::open(&self.0).unwrap()
    }
}
impl Drop for File {
    fn drop(&mut self) {
        for end in ["", "-wal", "-shm"] {
            let mut p = self.0.clone().into_os_string();
            p.push(end);
            let _ = std::fs::remove_file(p);
        }
    }
}
// ts: SqliteContentAddressedStore › persists ten document entries across reopen
// ts: SqliteContentAddressedStore › survives reopen on the same backend
#[test]
fn entries_survive_reopening() {
    let f = File::new();
    let all: Vec<Entry> = (0..10).map(|i| entry(&format!("doc-{i}"), &format!("id-{i}"), &format!("content-{i}"))).collect();
    let mut first = f.open();
    first.put(&all).unwrap();
    let epoch = first.epoch.clone();
    drop(first);
    let s = f.open();
    let got = s.get(&all.iter().map(|e| e.meta.id.clone()).collect::<Vec<_>>()).unwrap();
    assert!(got.iter().map(|e| &e.meta.doc_id).eq(all.iter().map(|e| &e.meta.doc_id)));
    assert_eq!((s.epoch.clone(), s.max_order()), (epoch, 10));
}
// ts: SqliteContentAddressedStore › applyWitnessReceipts reorders the scan cursor
#[test]
fn receipt_moves_the_entry_to_the_end() {
    let mut s = store(&[entry("doc1", "id1", "c1"), entry("doc1", "id2", "c2")]);
    let (_, cursor) = s.scan(None, 10).unwrap();
    let mut r = s.get_meta("id1").unwrap().unwrap();
    (r.received_at, r.received_by_public_key) = (Some(99), Some("server".into()));
    s.apply_receipts(&[r.clone()]).unwrap();
    let m = s.get_meta("id1").unwrap().unwrap();
    assert_eq!((m.received_at, m.receipt_order), (Some(99), Some(3)));
    assert_eq!(ids(&s.scan(cursor.as_ref(), 10).unwrap().0), ["id1"]);
    // The same receipt again changes nothing.
    s.apply_receipts(&[r]).unwrap();
    assert_eq!(s.max_order(), 3);
}
// ts: SqliteContentAddressedStore › factory creates isolated doc and attachment stores
#[test]
fn stores_are_separate() {
    let (docs, attachments) = (File::new(), File::new());
    docs.open().put(&[entry("doc1", "id1", "c1")]).unwrap();
    assert!(attachments.open().all_ids().unwrap().is_empty());
    assert_eq!(docs.open().all_ids().unwrap(), ["id1"]);
}

fn log(db: &Connection, n: i64) -> anyhow::Result<()> {
    db.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS log(n); INSERT INTO log VALUES({n}); CREATE TABLE IF NOT EXISTS t{n}(x INTEGER)"
    ))?;
    Ok(())
}
/// The first `count` steps, of which `breaking` is one that older code cannot follow.
fn steps(count: usize, breaking: usize) -> Vec<Step> {
    let run: [fn(&Connection) -> anyhow::Result<()>; 5] = [|d| log(d, 1), |d| log(d, 2), |d| log(d, 3), |d| log(d, 4), |d| log(d, 5)];
    run.into_iter().take(count).enumerate().map(|(i, run)| Step { breaking: i + 1 == breaking, run }).collect()
}
/// Steps that ran since the last call.
fn ran(db: &Connection) -> Vec<i64> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS log(n)").unwrap();
    let out = db.prepare("SELECT n FROM log ORDER BY rowid").unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
    db.execute_batch("DELETE FROM log").unwrap();
    out
}
fn row(db: &Connection, table: &str) -> (i64, i64) {
    db.query_row(&format!("SELECT version, min_reader FROM {table}"), [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
}
// ts: SqliteSchema › runs every step once and then only new ones
#[test]
fn schema_steps_run_once() {
    let db = Connection::open_in_memory().unwrap();
    for (count, want, version) in [(2, vec![1, 2], 2), (2, vec![], 2), (4, vec![3, 4], 4)] {
        migrate(&db, "", "part", &steps(count, 0), None).unwrap();
        assert_eq!((ran(&db), row(&db, "mindoodb_schema")), (want, (version, 1)));
    }
}
// ts: SqliteSchema › lets older code use a file with newer additive steps
#[test]
fn older_code_reads_additive_steps() {
    let db = Connection::open_in_memory().unwrap();
    migrate(&db, "", "part", &steps(5, 0), None).unwrap();
    ran(&db);
    migrate(&db, "", "part", &steps(3, 0), None).unwrap();
    assert_eq!((ran(&db), row(&db, "mindoodb_schema")), (vec![], (5, 1)));
}
// ts: SqliteSchema › refuses a store, and resets a cache, written by code older code cannot follow
#[test]
fn too_new_store_stays_and_cache_is_reset() {
    let db = Connection::open_in_memory().unwrap();
    migrate(&db, "", "store", &steps(4, 3), None).unwrap();
    db.execute_batch("INSERT INTO t1 VALUES(42)").unwrap();
    let e = migrate(&db, "", "store", &steps(2, 0), None).unwrap_err();
    assert_eq!(e.downcast_ref::<SchemaTooNew>().unwrap().min_reader, 3);
    assert_eq!(db.query_row("SELECT x FROM t1", [], |r| r.get::<_, i64>(0)).unwrap(), 42);
    assert_eq!(row(&db, "mindoodb_schema"), (4, 3));

    migrate(&db, "c_", "cache", &steps(4, 4), None).unwrap();
    ran(&db);
    migrate(&db, "c_", "cache", &steps(2, 0), Some(|d| Ok(d.execute_batch("INSERT INTO log VALUES(-1)")?))).unwrap();
    assert_eq!((ran(&db), row(&db, "c_mindoodb_schema")), (vec![-1, 1, 2], (2, 1)));
}
// ts: SqliteSchema › adds a column only once
#[test]
fn column_is_added_once() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE t (a INTEGER)").unwrap();
    for _ in 0..2 {
        add_column(&db, "t", "b", "INTEGER NOT NULL DEFAULT 7").unwrap();
    }
    db.execute_batch("INSERT INTO t (a) VALUES (1)").unwrap();
    assert_eq!(db.query_row("SELECT a, b FROM t", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap(), (1, 7));
}

/// A store directory that is removed at the end.
struct Dir(std::path::PathBuf);
impl Dir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("mdb-test-{}", mindoodb_core::ids::uuid_v4())))
    }
    fn open(&self) -> Store {
        Store::open_dir(&self.0).unwrap()
    }
    fn blobs(&self) -> Vec<std::path::PathBuf> {
        fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                if e.path().is_dir() {
                    walk(&e.path(), out)
                } else {
                    out.push(e.path())
                }
            }
        }
        let mut out = vec![];
        walk(&self.0.join("blobs"), &mut out);
        out
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn many(count: usize) -> Vec<Entry> {
    (0..count)
        .map(|i| {
            let mut e = entry(&format!("doc{}", i % 7), &format!("doc{}_d_{i}", i % 7), &format!("c0ffee{i:08x}"));
            e.data = (0..if i % 10 == 0 { 100 * 1024 } else { 40 }).map(|j| ((i * 31 + j) % 251) as u8).collect();
            if i % 3 != 0 {
                e.meta.received_at = Some(1_700_000_100_000 + i as i64);
                e.meta.received_by_public_key = Some("witness-key".into());
                e.meta.received_date_signature = Some("BwgJ".into());
            }
            e
        })
        .collect()
}
fn assert_holds(s: &Store, want: &[Entry]) {
    assert_eq!(s.count().unwrap(), want.len() as i64);
    let got = s.get(&want.iter().map(|e| e.meta.id.clone()).collect::<Vec<_>>()).unwrap();
    assert_eq!(got.len(), want.len());
    for (a, b) in got.iter().zip(want) {
        assert!(a.data == b.data, "{}", b.meta.id);
        assert_eq!(
            (&a.meta.signature, a.meta.received_at, &a.meta.received_date_signature),
            (&b.meta.signature, b.meta.received_at, &b.meta.received_date_signature)
        );
    }
}
// ts: ServerSqliteStore › keeps large payloads as blob files and small ones inline, across reopen
#[test]
fn large_payloads_are_files() {
    let d = Dir::new();
    d.open().put(&many(30)).unwrap();
    assert_eq!(d.blobs().len(), 3);
    assert!(d.blobs().contains(&d.0.join("blobs/c0/ff/c0ffee00000014")));
    assert_holds(&d.open(), &many(30));
}
#[test]
fn payload_files_go_with_their_last_entry() {
    let d = Dir::new();
    let mut s = d.open();
    let (mut a, mut b) = (entry("doc1", "id1", "c0ffee01"), entry("doc2", "id2", "c0ffee01"));
    (a.data, b.data) = (vec![7; 70_000], vec![7; 70_000]);
    s.put(&[a, b]).unwrap();
    s.purge_doc("doc1").unwrap();
    assert_eq!(d.blobs().len(), 1);
    assert_eq!(s.get(&strings(&["id2"])).unwrap()[0].data.len(), 70_000);
    s.purge_doc("doc2").unwrap();
    assert!(d.blobs().is_empty());
}
#[test]
fn missing_payload_file_is_an_error() {
    let d = Dir::new();
    d.open().put(&many(1)).unwrap();
    std::fs::remove_file(&d.blobs()[0]).unwrap();
    assert!(d.open().get(&strings(&["doc0_d_0"])).is_err());
}
#[test]
fn store_with_payload_files_needs_its_directory() {
    let d = Dir::new();
    d.open();
    assert!(Store::open(d.0.join("store.db")).is_ok());
    d.open().put(&many(1)).unwrap();
    assert!(Store::open(d.0.join("store.db")).is_err());
}
#[test]
fn content_hash_cannot_leave_the_directory() {
    let mut e = entry("doc1", "id1", "../../../../evil");
    e.data = vec![1; 70_000];
    let d = Dir::new();
    assert!(d.open().put(&[e]).is_err());
    assert_eq!(d.open().count().unwrap(), 0);
}
// ts: IndexedDbStoreBytes › tracks content-addressed bytes with deduplicated content payloads
// ts: IndexedDbStoreBytes › shrinks content-addressed bytes after purging document history
#[test]
fn how_much_the_store_takes_up() {
    let d = Dir::new();
    let sized = |doc: &str, id: &str, content: &str, bytes: usize| {
        let mut e = entry(doc, id, content);
        (e.data, e.meta.encrypted_size) = (vec![7; bytes], bytes as _);
        e
    };
    let all = [sized("doc1", "e1", "alone", 70_000), sized("doc1", "e2", "shared", 3), sized("doc2", "é3", "shared", 3)];
    let memory = Store::new(Box::new(MemoryBackend::default())).unwrap();
    for mut s in [d.open(), Store::in_memory().unwrap(), memory] {
        s.put(&all).unwrap();
        let described = |s: &Store| s.scan(None, 10).unwrap().0.iter().map(|m| serde_json::to_string(m).unwrap().len() as u64).sum();
        assert_eq!(s.sizes().unwrap(), Sizes { contents: 70_003, descriptions: described(&s) });
        s.purge_doc("doc1").unwrap();
        assert_eq!(s.sizes().unwrap(), Sizes { contents: 3, descriptions: described(&s) });
    }
}
// ts: ServerSqliteStore › resumes an interrupted move from its checkpoint
#[test]
fn copy_goes_on_after_an_interruption() {
    let (from, to) = (Dir::new(), Dir::new());
    let source = &mut from.open();
    source.put(&many(90)).unwrap();
    let mut at = None;
    let mut batches = 0;
    let killed = to.open().copy_from(source, None, 20, |c| {
        at = Some(c.clone());
        batches += 1;
        if batches == 2 {
            anyhow::bail!("killed")
        } else {
            Ok(())
        }
    });
    assert_eq!(killed.unwrap_err().to_string(), "killed");
    let mut target = to.open();
    assert_eq!(target.count().unwrap(), 40);
    assert_eq!(target.copy_from(source, at, 20, |_| Ok(())).unwrap(), 50);
    assert_holds(&target, &many(90));
    assert_eq!(target.all_ids().unwrap(), source.all_ids().unwrap());
}

// Rust has one store on disk, SQLite. The tests of the TypeScript file store that
// describe behaviour, not its segment files, run against that.
// ts: BasicOnDiskContentAddressedStore › persists entries across restart
#[test]
fn directory_store_survives_a_restart() {
    let d = Dir::new();
    d.open().put(&[entry("doc1", "id1", "content1")]).unwrap();
    assert_eq!(d.open().get(&strings(&["id1"])).unwrap()[0].data, DATA);
}
// ts: BasicOnDiskContentAddressedStore › the store head never counts an entry readers cannot find yet
#[test]
fn head_never_runs_ahead() {
    // Another connection to the same file reads while this one writes.
    let d = Dir::new();
    let mut s = d.open();
    let reader = Connection::open(d.0.join("store.db")).unwrap();
    std::thread::scope(|t| {
        let writer = t.spawn(|| {
            for i in 0..50 {
                let part: Vec<Entry> = (0..8).map(|j| entry("doc", &format!("id{i}-{j}"), &format!("c{i}-{j}"))).collect();
                s.put(&part).unwrap();
            }
        });
        let sql = "SELECT (SELECT CAST(value AS INTEGER) FROM store_meta WHERE key='nextReceiptOrder'), (SELECT count(*) FROM entries)";
        // Also ends when the writer fails; its panic then fails the test.
        while !writer.is_finished() {
            let (next, found): (Option<i64>, i64) = reader.query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            assert!(next.unwrap_or(1) - 1 <= found, "head {next:?}, found {found}");
        }
    });
    assert_eq!(d.open().max_order(), 400);
}
// ts: BasicOnDiskContentAddressedStore › explicit clearAllLocalData wipes existing data
// ts: BasicOnDiskContentAddressedStore › clearLocalDataOnStartup starts with empty store
#[test]
fn clear_starts_over() {
    let d = Dir::new();
    let mut s = d.open();
    s.put(&many(30)).unwrap();
    let epoch = s.epoch.clone();
    s.clear().unwrap();
    assert!(d.blobs().is_empty());
    for s in [&s, &d.open()] {
        assert_eq!((s.count().unwrap(), s.max_order()), (0, 0));
        assert_ne!(s.epoch, epoch);
    }
    s.put(&many(30)).unwrap();
    assert_holds(&d.open(), &many(30));
}
// ts: BasicOnDiskContentAddressedStore › supports cursor scan pagination
// ts: BasicOnDiskContentAddressedStore › scan pagination remains correct after restart and append
#[test]
fn cursor_outlives_a_restart() {
    let d = Dir::new();
    d.open().put(&[entry("doc1", "id1", "c1"), entry("doc1", "id2", "c2")]).unwrap();
    let one = d.open().scan_filtered(None, 1, &ScanFilter::default()).unwrap();
    assert_eq!((ids(&one.entries), one.more), (vec!["id1"], true));
    let mut s = d.open();
    s.put(&[entry("doc1", "id3", "c3")]).unwrap();
    let two = s.scan_filtered(one.next.as_ref(), 10, &ScanFilter::default()).unwrap();
    assert_eq!((ids(&two.entries), two.more), (vec!["id2", "id3"], false));
}
// ts: BasicOnDiskContentAddressedStore › supports doc-scoped cursor scan with pagination and filters
#[test]
fn scan_one_document_by_date() {
    let e = |doc: &str, id: &str, at| typed(doc, id, id, &[], "doc_change", at);
    let s = store(&[e("docA", "id1", 10), e("docB", "id2", 11), e("docA", "id3", 12), e("docA", "id4", 13)]);
    let one = s.scan_filtered(None, 2, &only("docA")).unwrap();
    assert_eq!((ids(&one.entries), one.more), (vec!["id1", "id3"], true));
    let two = s.scan_filtered(one.next.as_ref(), 2, &only("docA")).unwrap();
    assert_eq!((ids(&two.entries), two.more), (vec!["id4"], false));
    let late = ScanFilter { created_from: Some(11), ..only("docA") };
    assert_eq!(ids(&s.scan_filtered(None, 100, &late).unwrap().entries), ["id3", "id4"]);
}
// ts: BasicOnDiskContentAddressedStore › scan pagination remains correct after purge
#[test]
fn scan_after_a_purge() {
    let mut s = store(&[entry("docA", "id1", "c1"), entry("docB", "id2", "c2"), entry("docA", "id3", "c3")]);
    s.purge_doc("docA").unwrap();
    let page = s.scan_filtered(None, 10, &ScanFilter::default()).unwrap();
    assert_eq!((ids(&page.entries), page.more), (vec!["id2"], false));
}

// ---- DocHistoryPurgeStores: a store in memory, and a directory with payloads in files

fn both_kinds(test: impl Fn(&mut dyn FnMut() -> Store)) {
    test(&mut || Store::in_memory().unwrap());
    test(&mut || Store::new(Box::new(MemoryBackend::default())).unwrap());
    let dirs = std::cell::RefCell::new(vec![]);
    test(&mut || {
        let dir = Dir::new();
        let store = dir.open();
        dirs.borrow_mut().push(dir);
        store
    });
}
/// Large enough to be a file.
fn with_bytes(mut e: Entry, byte: u8) -> Entry {
    e.data = vec![byte; 100_000];
    e
}
fn there(s: &Store, wanted: &[&str]) -> Vec<String> {
    let found = s.present(&strings(wanted)).unwrap();
    wanted.iter().filter(|id| found.contains(**id)).map(|id| id.to_string()).collect()
}

// ts: DocHistoryPurgeStores › purgeDocHistory keeps content another document's entry shares
#[test]
fn purge_keeps_what_others_share() {
    both_kinds(|new| {
        let mut s = new();
        let shared = |doc, id| with_bytes(entry(doc, id, "hash-shared"), 9);
        s.put(&[shared("doc1", "x1"), with_bytes(entry("doc1", "x2", "hash-only-doc1"), 7), shared("doc2", "y1")]).unwrap();
        s.purge_doc("doc1").unwrap();
        assert!(there(&s, &["x1", "x2"]).is_empty());
        assert_eq!(s.get(&strings(&["y1"])).unwrap()[0].data, [9; 100_000]);
    });
}

// ts: DocHistoryPurgeStores › deleteEntriesById removes exactly the listed entries and releases unshared content only
#[test]
fn delete_some_entries() {
    both_kinds(|new| {
        let mut s = new();
        let e2 = with_bytes(entry("doc1", "e2", "hash-e2"), 6);
        let shared = |doc, id| with_bytes(entry(doc, id, "hash-shared"), 5);
        s.put(&[shared("doc1", "e1"), e2.clone(), with_bytes(entry("doc1", "e3", "hash-e3"), 8), shared("doc2", "e4")]).unwrap();
        assert_eq!(s.delete(&strings(&["e1", "e2", "missing"])).unwrap(), 2);
        assert_eq!(ids(&s.doc_metas("doc1").unwrap()), ["e3"]);
        assert_eq!(there(&s, &["e1", "e2", "e3", "e4"]), ["e3", "e4"]);
        assert_eq!(s.get(&strings(&["e4"])).unwrap()[0].data, [5; 100_000]);
        // It can come again, with its content.
        s.put(&[e2]).unwrap();
        assert_eq!(s.get(&strings(&["e2"])).unwrap()[0].data, [6; 100_000]);
    });
}

// ts: DocHistoryPurgeStores › purgeDocumentHistoryFromStores keeps chunks another document's history references
#[test]
fn purge_keeps_chunks_others_use() {
    both_kinds(|new| {
        let (mut docs, mut files) = (new(), new());
        let chunk = |id: &str, deps: &[&str]| typed("doc1", id, &format!("h{id}"), deps, "attachment_chunk", now_ms());
        files.put(&[chunk("c1", &[]), chunk("c2", &["c1"]), chunk("c3", &["c2"]), chunk("d1", &[])]).unwrap();
        let doc = |doc: &str, id: &str, last: &[&str]| {
            let mut e = entry(doc, id, &format!("h{id}"));
            let refs: Vec<Value> = last.iter().map(|l| json!({ "attachmentId": "a", "lastChunkId": l, "size": 100 })).collect();
            e.meta.attachment_refs = serde_json::from_value(json!(refs)).unwrap();
            e
        };
        // doc2 is a copy from before c3 was appended.
        docs.put(&[doc("doc1", "one", &["c3", "d1"]), doc("doc2", "two", &["c2"])]).unwrap();
        assert_eq!(purge(&mut docs, &mut files, "doc1").unwrap(), Purged { entries: 1, chunks: 2, chunks_kept: 2 });
        assert_eq!((there(&docs, &["one", "two"]), there(&files, &["c1", "c2", "c3", "d1"])), (strings(&["two"]), strings(&["c1", "c2"])));
        // Once nobody uses them, purging again takes the rest.
        docs.purge_doc("doc2").unwrap();
        assert_eq!(purge(&mut docs, &mut files, "doc1").unwrap(), Purged { entries: 0, chunks: 2, chunks_kept: 0 });
        assert!(files.all_ids().unwrap().is_empty());
    });
}

/// interop/store-file.cjs fills the directory with TypeScript and reads it again
/// after this test has added to it.
#[test]
#[ignore = "needs MDB_STORE_DIR"]
fn directory_shared_with_typescript() {
    let mut s = Store::open_dir(std::env::var("MDB_STORE_DIR").unwrap()).unwrap();
    let all = s.all_ids().unwrap();
    let hash = mindoodb_core::crypto::sha256_hex;
    let got = s.get(&all).unwrap();
    assert_eq!((got.len(), got.iter().filter(|e| e.data.len() == 100_000).count()), (30, 3));
    assert!(got.iter().all(|e| hash(&e.data) == e.meta.content_hash));
    let mut new = many(10);
    new.iter_mut().for_each(|e| e.meta.content_hash = hash(&e.data));
    s.put(&new).unwrap();
}

/// A file Haven's SQLite made in a browser, encrypted with the key `ab…`: see `interop/haven`.
#[test]
#[ignore = "needs MDB_HAVEN_FILE"]
fn file_of_haven() {
    let key = mindoodb_core::sqlite::Key::new([0xab; 32]);
    let mut s =
        Store::new(Box::new(mindoodb_core::store::SqliteBackend::open(std::env::var("MDB_HAVEN_FILE").unwrap(), Some(&key)).unwrap()))
            .unwrap();
    let got = s.get(&s.all_ids().unwrap()).unwrap();
    assert_eq!((got.len(), got.iter().filter(|e| e.data.len() == 100_000).count()), (30, 3));
    assert!(got.iter().all(|e| mindoodb_core::crypto::sha256_hex(&e.data) == e.meta.content_hash));
    assert_eq!(s.put(&many(10)).unwrap(), 10);
}

// ts: BasicOnDiskContentAddressedStore.stress › high-volume append + restart + cursor scan remains consistent
// ts: BasicOnDiskContentAddressedStore.stress › concurrent writer instances preserve visibility and completeness
#[test]
fn several_writers_at_once() {
    let dir = std::env::temp_dir().join(format!("mdbrs-writers-{}", mindoodb_core::ids::uuid_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    const EACH: usize = 400;
    std::thread::scope(|s| {
        for w in 0..4 {
            let dir = &dir;
            s.spawn(move || {
                let mut store = Store::open_dir(dir).unwrap();
                (0..EACH).for_each(|i| _ = store.put(&[entry(&format!("doc-{w}"), &format!("w{w}-{i}"), &format!("c-{w}-{i}"))]).unwrap());
            });
        }
    });
    let store = Store::open_dir(&dir).unwrap();
    let (mut seen, mut cursor) = (std::collections::HashSet::new(), None);
    loop {
        let page = store.scan(cursor.as_ref(), 256).unwrap();
        if page.0.is_empty() {
            break;
        }
        let last = page.0.last().unwrap();
        cursor = Some(mindoodb_core::store::Cursor { receipt_order: last.receipt_order.unwrap(), id: last.id.clone() });
        seen.extend(page.0.into_iter().map(|m| m.id));
    }
    assert_eq!((seen.len(), store.all_ids().unwrap().len()), (4 * EACH, 4 * EACH));
    drop(store);
    std::fs::remove_dir_all(&dir).unwrap();
}

// ts: CloudflareDurableObjectSql › batches above the bound-parameter limit are split
// SQLite here takes 32,766 values in one statement.
#[test]
fn more_than_one_statement_takes() {
    let all: Vec<Entry> = (0..40_000).map(|i| entry(&format!("doc{}", i % 7), &format!("e{i}"), &format!("c{i}"))).collect();
    let s = store(&all);
    let ids: Vec<String> = all.iter().map(|e| e.meta.id.clone()).collect();
    assert_eq!((s.present(&ids).unwrap().len(), s.get(&ids).unwrap().len()), (40_000, 40_000));
}

// The external storage is the folder with the payload files here.
// ts: CloudflareDurableObjectSql › large payloads go to the external store and come back
#[test]
fn a_large_payload_comes_and_goes() {
    let d = Dir::new();
    let mut s = d.open();
    let big = with_bytes(entry("doc-a", "big", "c0ffee01"), 7);
    s.put(&[big.clone(), entry("doc-a", "small", "c0ffee02")]).unwrap();
    assert_eq!(d.blobs(), [d.0.join("blobs/c0/ff/c0ffee01")]);
    assert_eq!(s.get(&strings(&["big"])).unwrap()[0].data, big.data);
    assert_eq!(s.get(&strings(&["small"])).unwrap()[0].data, DATA);
    s.delete(&strings(&["big"])).unwrap();
    assert!(d.blobs().is_empty());
    assert_eq!(s.all_ids().unwrap(), ["small"]);
}
// ts: CloudflareDurableObjectSql › a batch interrupted by external storage leaves no entry without content
#[test]
fn a_payload_file_that_cannot_be_written() {
    let d = Dir::new();
    let mut s = d.open();
    let big = |id: &str, hash: &str, byte| with_bytes(entry(&format!("doc-{id}"), id, hash), byte);
    s.put(&[big("a", "aa000001", 1)]).unwrap();
    // The folder of the last one cannot be made.
    let in_the_way = d.0.join("blobs/cc");
    std::fs::write(&in_the_way, "").unwrap();
    let batch = [big("b", "bb000001", 2), big("c", "cc000001", 3)];
    assert!(s.put(&batch).is_err());
    let present = there(&s, &["a", "b", "c"]);
    assert_eq!(s.get(&present).unwrap().len(), present.len());
    assert!(!present.contains(&"c".to_string()));
    std::fs::remove_file(&in_the_way).unwrap();
    s.put(&batch).unwrap();
    let all = s.get(&strings(&["a", "b", "c"])).unwrap();
    assert_eq!(all.iter().map(|e| e.data[0]).collect::<Vec<_>>(), [1, 2, 3]);
    let orders: std::collections::BTreeSet<_> = all.iter().map(|e| e.meta.receipt_order.unwrap()).collect();
    assert_eq!(orders.len(), 3);
}
