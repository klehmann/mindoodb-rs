//! Reading documents with several threads. Counterpart of the TypeScript suite
//! MaterializationPool.
mod common;
use common::*;
use mindoodb_core::cache::DocCacheConfig;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::fulltext::{TextConfig, TextSearch};
use mindoodb_core::lock::{Mutex, MutexGuard};
use mindoodb_core::parallel::{set_threads, threads};
use mindoodb_core::summary::SummaryEntry;
use mindoodb_core::{value, Tenant};
use serde_json::json;

/// The number of threads counts for the whole process.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}
fn seed(db: &Db, n: usize) -> Vec<String> {
    let new = |i: usize| {
        let values = json!({
            "subject": format!("Subject {i}"), "folder": if i.is_multiple_of(3) { "Inbox" } else { "Archive" }, "n": i,
            "when": value::timestamp(1_767_225_600_000 + i as i64 * 86_400_000), "tags": ["a", format!("t{}", i % 4)],
            "nested": { "owner": format!("owner {}", i % 5), "level": i % 2 },
            "body": "x".repeat(if i.is_multiple_of(7) { 5000 } else { 20 }),
        });
        NewDoc { values: values.as_object().unwrap().clone(), ..Default::default() }
    };
    let ids: Vec<String> = db.create_docs(&(0..n).map(new).collect::<Vec<_>>()).unwrap().into_iter().map(|d| d.id).collect();
    for (i, id) in ids.iter().take(6).enumerate() {
        for step in [1, 2] {
            let folder = if step == 2 { "Projects" } else { "Inbox" };
            db.change(&mut db.get(id).unwrap(), &[("n", json!(i * 100 + step)), ("folder", json!(folder))]).unwrap();
        }
    }
    db.delete(&ids[7]).unwrap();
    ids
}
fn uncached() -> Tenant {
    let t = tenant();
    t.set_doc_cache(DocCacheConfig { max_docs: 0, is_stored: false, ..Default::default() });
    t
}
/// The rows without what differs between two runs.
fn rows(db: &Db) -> Vec<SummaryEntry> {
    db.summary().unwrap().entries().unwrap()
}

// ts: MaterializationPool › builds the same summary without loading documents in this thread (inline pool)
// ts: MaterializationPool › builds the same summary as the main thread
// ts: MaterializationPool › builds the same summary in worker threads
// ts: MaterializationPool › builds the same summary with the Web Worker pool
// ts: MaterializationPool › loads a document in this thread when the pool cannot do it
#[test]
fn the_same_summary() {
    let _one = alone();
    let t = uncached();
    let db = t.open_db("pool").unwrap();
    let ids = seed(&db, 60);
    t.keys().create(T, "lost", None).unwrap();
    let hidden = db.create_doc(NewDoc { key_id: Some("lost"), ..Default::default() }).unwrap().id;
    t.keys().delete(T, "lost");
    let summary = db.summary().unwrap();
    let mut runs = vec![];
    for n in [1, 3, 8] {
        set_threads(Some(n));
        assert_eq!(threads(), n);
        summary.reset().unwrap();
        let before = db.store().payloads_read();
        summary.update().unwrap();
        assert_eq!(db.store().payloads_read() - before, 60 + 12 + 1 + 1, "each content once");
        assert_eq!(summary.unreadable().unwrap().into_iter().map(|(id, _)| id).collect::<Vec<_>>(), std::slice::from_ref(&hidden));
        runs.push(rows(&db).into_iter().map(|e| (e.doc_id, e.last_modified, e.fields)).collect::<Vec<_>>());
    }
    set_threads(None);
    assert!(runs.iter().all(|r| *r == runs[0]) && runs[0].len() == 59);
    for (id, last_modified, fields) in &runs[0] {
        let doc = db.get(id).unwrap();
        assert_eq!(
            (*last_modified, &fields["n"], &fields["folder"]),
            (doc.last_modified, &doc.get("n").unwrap().unwrap(), &doc.get("folder").unwrap().unwrap())
        );
    }
    assert!(!runs[0].iter().any(|r| r.0 == ids[7]));
}

// ts: MaterializationPool › builds the same full-text index in worker threads
#[test]
fn the_same_text_index() {
    let _one = alone();
    let t = uncached();
    let db = t.open_db("pool").unwrap();
    seed(&db, 60);
    let hits = |n: usize| {
        set_threads(Some(n));
        let index = db.fulltext_with(TextConfig::on()).unwrap();
        index.reset().unwrap();
        let of = |q: &str| {
            let found = index.search(&TextSearch::of(q), None).unwrap();
            let mut ids: Vec<String> = found.doc_ids().into_iter().map(String::from).collect();
            ids.sort();
            ids
        };
        ["Subject", "owner", "xxxxxxxxxxxxxxxxxxxx", "Projects"].map(of)
    };
    let (one, many) = (hits(1), hits(6));
    set_threads(None);
    assert_eq!(one, many);
    assert_eq!([one[0].len(), one[3].len()], [59, 6]);
}

/// Others can write while documents are read.
#[test]
fn meanwhile() {
    let _one = alone();
    let t = uncached();
    let db = t.open_db("pool").unwrap();
    let ids = seed(&db, 40);
    set_threads(Some(4));
    let summary = db.summary().unwrap();
    std::thread::scope(|s| {
        s.spawn(|| (0..5).for_each(|_| summary.update().unwrap()));
        ids[10..30].iter().for_each(|id| db.change(&mut db.get(id).unwrap(), &[("n", json!("new"))]).unwrap());
    });
    summary.update().unwrap();
    set_threads(None);
    let new = rows(&db).into_iter().filter(|e| e.fields["n"] == json!("new")).count();
    assert_eq!(new, 20);
}
