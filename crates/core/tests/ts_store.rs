//! Ported from ContentAddressedStore, SqliteContentAddressedStore and the
//! mechanism part of SqliteSchema.
use mindoodb_core::bloom::{Bloom, BloomSummary};
use mindoodb_core::schema::{add_column, migrate, SchemaTooNew, Step};
use mindoodb_core::store::{is_missing_dependency, MissingDependency, ScanFilter, Stats};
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
