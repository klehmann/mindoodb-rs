//! The first sync of a device over HTTP. Prints what it finds, not run with the other tests:
//!
//!   cargo test --release -p mdb-server --test benches -- --ignored --nocapture
//!
//! BENCH_DOCS and BENCH_CHANGES set how much there is. Ported from `InitialSyncBench.test.ts`.
use mindoodb_core::fulltext::TextConfig;
use mindoodb_core::path;
use mindoodb_core::query::Query;
use serde_json::json;
use std::time::Instant;

#[path = "../../core/tests/common/mod.rs"]
mod common;
#[path = "../../core/tests/common/crew.rs"]
mod crew;
#[path = "common/net.rs"]
mod net;
use net::*;

fn number(name: &str, or: usize) -> usize {
    std::env::var(name).map_or(or, |v| v.parse().unwrap())
}
fn timed<T>(what: &str, f: impl FnOnce() -> T) -> T {
    let from = Instant::now();
    let r = f();
    println!("{what:<45} {:>9.1} ms", from.elapsed().as_secs_f64() * 1e3);
    r
}

// ts: InitialSyncBench › `empty replica pulls ${DOCS} docs x ${CHANGES} changes (latency ${LATENCY_MS} ms)`
#[test]
#[ignore]
fn first_sync() {
    let (docs, changes) = (number("BENCH_DOCS", 1000), number("BENCH_CHANGES", 3));
    let net = Net::new();
    let [writer, reader] = ["writer", "reader"].map(|who| net.join(who));
    println!("{docs} documents with {changes} changes each");
    timed("write them", || {
        let db = writer.t.open_db("main").unwrap();
        for i in 0..docs {
            let mut doc = db.create(None, &[]).unwrap();
            for c in 0..changes {
                let text = format!("Doc {i} rev {c}: {}", "Lorem ipsum dolor sit amet, consectetur adipiscing elit. ".repeat(6));
                db.edit(&mut doc, |d| {
                    d.set(path!["title"], format!("Document {i}"))?;
                    d.set(path!["status"], if c % 2 == 0 { "open" } else { "done" })?;
                    d.set(path!["counter"], c)?;
                    d.set(path!["body"], text)
                })
                .unwrap();
            }
        }
    });
    writer.t.open_db("main").unwrap().set_text_setup(Some(&TextConfig { enabled: true, ..Default::default() })).unwrap();
    timed("push", || writer.send("main"));

    let db = reader.t.open_db("main").unwrap();
    let from = Instant::now();
    let got = timed("pull", || reader.pull("main").unwrap());
    assert!(got.transferred > docs * (changes + 1));
    let q = Query::from_json(&json!({ "filter": "v.eq(v.field(\"status\"), \"open\")" }), &|n| reader.t.open_db(n)).unwrap();
    let found = timed("summary and first query", || db.query(&q).unwrap());
    assert_eq!(serde_json::to_value(found).unwrap()["rows"].as_array().unwrap().len(), docs);
    timed("full text index and first search", || assert!(!db.search("Document").unwrap().hits.is_empty()));
    let ids = db.doc_ids(&[]).unwrap();
    timed("read all documents", || ids.iter().for_each(|id| _ = db.get(id).unwrap()));
    println!("all from the start of the pull {:>24.1} ms", from.elapsed().as_secs_f64() * 1e3);
    assert_eq!(ids.len(), docs + 1);
}
