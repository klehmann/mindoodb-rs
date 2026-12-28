//! Times, sizes and places that no honest program writes. Whoever writes an entry chooses
//! what is in it, and it is signed all the same: it may be refused, but nothing may panic.
mod common;
use common::*;
use mindoodb_core::activity::{ActivityQuery, ActivityRules};
use mindoodb_core::conflicts::Search;
use mindoodb_core::db::Db;
use mindoodb_core::query::{CompareAt, Query};
use mindoodb_core::tenant::Kind;
use mindoodb_core::time::TimeBasis;
use mindoodb_core::timeline::*;
use mindoodb_core::transfer::{self, Options};
use mindoodb_core::view::{Column, Order};
use mindoodb_core::{Entry, Tenant};
use serde_json::json;
use std::panic::{catch_unwind, AssertUnwindSafe};

const DB: &str = "notes";
const NUMBERS: [i64; 9] = [i64::MIN, i64::MIN + 1, -8_640_000_000_000_001, -1, 0, 8_640_000_000_000_001, 1 << 53, i64::MAX - 1, i64::MAX];

fn all(t: &Tenant, kind: Kind) -> Vec<Entry> {
    let store = t.store(DB, kind).unwrap();
    let store = store.lock().unwrap();
    store.get(&store.all_ids().unwrap()).unwrap()
}
/// What a colleague wrote: two versions of a document with a file, and another one deleted.
fn colleague(t: &Tenant) -> (Tenant, String) {
    let b = second_device(t);
    let id = {
        let db = b.open_db(DB).unwrap();
        let mut doc = db.create(None, &[("stage", json!("lead")), ("title", json!("absurd"))]).unwrap();
        db.edit(&mut doc, |d| d.add_attachment("a.txt", "text/plain", &b"hello"[..]).map(|_| ())).unwrap();
        db.change(&mut doc, &[("stage", json!("won"))]).unwrap();
        let gone = db.create(None, &[("stage", json!("lead"))]).unwrap();
        db.delete(&gone.id).unwrap();
        doc.id
    };
    (b, id)
}
/// What a program does with a database. Each step by itself, so that one that fails does not hide others.
fn use_all(t: &Tenant, id: &str, n: i64, what: &str, bad: &mut Vec<String>) {
    let db: Db = t.open_db(DB).unwrap();
    let mut step = |name: &str, f: &dyn Fn(&Db)| {
        if catch_unwind(AssertUnwindSafe(|| f(&db))).is_err() {
            bad.push(format!("{what} = {n}: {name}"));
        }
    };
    step("get", &|db| _ = db.get(id).and_then(|d| d.to_json()));
    step("list", &|db| _ = (db.list(&[]), db.unreadable(&[]), db.deleted_doc_ids(&[])));
    step("history", &|db| _ = db.history(id).map(|h| h.count()));
    step("history page", &|db| _ = db.history_page(id, 0, 10, true));
    step("graph", &|db| _ = db.graph(id, None));
    step("conflicts", &|db| _ = db.conflicts(id, &Search { open: true, ..Default::default() }));
    step("query", &|db| _ = db.query(&Query::default()));
    step("search", &|db| _ = db.search("absurd"));
    step("view", &|db| _ = db.view([Column::sorted("stage", Order::Ascending)]).and_then(|mut v| v.update()));
    for at in [n, n.saturating_add(1), 1_767_225_600_000] {
        step("get_at", &|db| _ = (db.get_at(id, at), db.doc_ids_at(at)));
        step("as of", &|db| _ = db.query(&Query::default().as_of(at)));
        step("compare", &|db| _ = (db.compare_at(&CompareAt::of(at, None)), db.compare_at(&CompareAt::of(i64::MIN, Some(at)))));
        step("revisions", &|db| {
            _ = (db.revisions_since(at).map(|r| r.count()), db.doc_revisions_since(id, at).map(|r| r.count()));
        });
    }
    for basis in [TimeBasis::Author, TimeBasis::Trusted] {
        step("history index", &|db| {
            for seconds in [0.0, 60.0] {
                let setup = HistoryConfig { enabled: true, coalesce_seconds: seconds, ..HistoryConfig::of(&["stage"], basis) };
                db.set_history_setup(Some(&setup)).unwrap();
                db.history_index().unwrap().update().unwrap();
            }
        });
        for (from, to) in [(0, 1_767_225_600_000), (i64::MIN, i64::MAX), (n.saturating_sub(5), n.saturating_add(5))] {
            let json = json!({ "from": from, "to": to });
            step("history queries", &|db| {
                _ = db.query_history(&HistoryQuery { time: Period::FromTo(from, to), ..Default::default() });
                _ = db.query_history(&HistoryQuery::default());
            });
            step("durations", &|db| {
                if let Ok(q) = serde_json::from_value::<DurationsQuery>(json!({ "field": "stage", "range": json })) {
                    _ = (db.durations(&q), db.transitions(&q));
                }
            });
            step("trend", &|db| {
                for bucket in ["day", "week", "month", "quarter", "year"] {
                    if let Ok(q) = serde_json::from_value::<TrendQuery>(json!({ "range": json, "bucket": bucket, "utcOffsetMinutes": 60 }))
                    {
                        _ = db.trend(&q);
                    }
                }
            });
            step("change stats", &|db| {
                for by in ["_author", "docId", "field", "_runId"] {
                    if let Ok(q) = serde_json::from_value::<ChangeStatsQuery>(json!({ "range": json, "groupBy": by })) {
                        _ = db.change_stats(&q);
                    }
                }
            });
        }
    }
    step("activity", &|db| {
        let rules: ActivityRules = serde_json::from_value(json!({ "subjects": [{ "id": "all", "match": {} }] })).unwrap();
        let feed = db.activity(rules).unwrap();
        feed.update().unwrap();
        feed.query(&ActivityQuery::default()).unwrap();
        feed.prune(n).unwrap();
    });
    step("files", &|db| {
        let Ok(doc) = db.get(id) else { return };
        for f in doc.attachments().unwrap_or_default() {
            _ = db.read_attachment(&doc, &f.attachment_id);
            _ = db.read_attachment_range(&doc, &f.attachment_id, 1, 3);
            _ = db.stream_attachment(&doc, &f.attachment_id, 2).map(|r| r.count());
        }
    });
    step("store", &|db| {
        let store = db.store();
        _ = (store.stats(), store.doc_metas(id), store.count());
    });
    step("sync", &|db| {
        let c = open_in(None);
        copy_directory(t, &c);
        let to = c.open_db(DB).unwrap();
        for kind in [Kind::Docs, Kind::Attachments] {
            let (from, to) = (db.peer(kind).unwrap(), to.peer(kind).unwrap());
            for latest_only in [false, true] {
                _ = transfer::sync(&*from, &*to, &*to, &Options { latest_only, ..Default::default() });
            }
        }
    });
    step("change", &|db| {
        if let Ok(mut doc) = db.get(id) {
            _ = db.change(&mut doc, &[("title", json!("mine"))]);
            _ = db.edit(&mut doc, |d| d.add_attachment("b.txt", "text/plain", &b"more"[..]).map(|_| ()));
        }
    });
    step("delete", &|db| _ = (db.delete(id), db.undelete(id), db.purge(id)));
}

#[test]
fn in_entries_of_others() {
    let mut bad = vec![];
    let them = people().other.unlock(PW).unwrap();
    for what in ["createdAt", "sizes", "size of a file", "receivedAt", "receiptOrder"] {
        for n in NUMBERS {
            let t = tenant();
            let (b, id) = colleague(&t);
            let db = t.open_db(DB).unwrap();
            for kind in [Kind::Docs, Kind::Attachments] {
                let mut entries = all(&b, kind);
                for e in &mut entries {
                    let m = &mut e.meta;
                    match what {
                        "createdAt" => m.created_at = n,
                        "sizes" => (m.original_size, m.encrypted_size) = (n, n),
                        "size of a file" => m.attachment_refs.iter_mut().flatten().for_each(|r| r.size = n),
                        "receivedAt" => (m.received_at, m.received_by_public_key) = (Some(n), Some("x".into())),
                        _ => m.receipt_order = Some(n),
                    }
                    e.sign(&them).unwrap();
                }
                let put = catch_unwind(AssertUnwindSafe(|| db.take_from_device(kind, |to| to.put(entries.clone())).map(|_| ())));
                if put.is_err() {
                    bad.push(format!("{what} = {n}: put"));
                }
                // As if an older program had let them in.
                let store = t.store(DB, kind).unwrap();
                _ = store.lock().unwrap_or_else(|e| e.into_inner()).put(&entries);
            }
            drop(db);
            use_all(&t, &id, n, what, &mut bad);
        }
    }
    assert!(bad.is_empty(), "{} panics:\n{}", bad.len(), bad.join("\n"));
}

/// The document names its files, and whoever writes it chooses how.
#[test]
fn in_the_list_of_files() {
    use automerge::{transaction::Transactable, ReadDoc, ROOT};
    let mut bad = vec![];
    let them = people().other.unlock(PW).unwrap();
    for what in ["size", "createdAt"] {
        for n in NUMBERS {
            let t = tenant();
            let (b, id) = colleague(&t);
            for kind in [Kind::Docs, Kind::Attachments] {
                t.store(DB, kind).unwrap().lock().unwrap().put(&all(&b, kind)).unwrap();
            }
            let mut last = all(&b, Kind::Docs);
            last.retain(|e| e.meta.doc_id == id);
            let mut e = last.into_iter().max_by_key(|e| e.meta.receipt_order).unwrap();
            let mut am = automerge::AutoCommit::load(&b.open_db(DB).unwrap().get(&id).unwrap().to_automerge()).unwrap();
            let list = am.get(ROOT, "_attachments").unwrap().unwrap().1;
            let file = am.get(&list, 0).unwrap().unwrap().1;
            am.put(&file, what, n).unwrap();
            am.commit();
            let change = am.get_changes(&[]).pop().unwrap();
            e.data = t.encrypt(change.raw_bytes(), "default").unwrap();
            e.meta.content_hash = mindoodb_core::crypto::sha256_hex(&e.data);
            e.meta.dependency_ids = vec![e.meta.id];
            e.meta.id = format!("{id}_d_1_{}", change.hash());
            e.sign(&them).unwrap();
            t.open_db(DB).unwrap().store().put(&[e]).unwrap();
            if n == -1 {
                let doc = t.open_db(DB).unwrap().get(&id).unwrap().to_json().unwrap();
                assert_eq!(doc["_attachments"][0][what], json!(-1), "the change does not count");
            }
            use_all(&t, &id, n, what, &mut bad);
        }
    }
    assert!(bad.is_empty(), "{} panics:\n{}", bad.len(), bad.join("\n"));
}
