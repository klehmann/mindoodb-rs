//! Ported from `LargeScaleQuickFixes.test.ts` and `DBCache.test.ts`: the first of many rows, and
//! a run that breaks off.
use anyhow::{ensure, Result};
use mindoodb_core::db::NewDoc;
use mindoodb_core::lock::Mutex;
use mindoodb_core::query::Query;
use mindoodb_core::store::{Host, Link, MemoryStores, RemoteStores};
use mindoodb_core::Tenant;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

mod common;
use common::*;

/// As in TypeScript, so that the numbers are the same.
fn random(mut a: u32) -> impl FnMut() -> f64 {
    move || {
        a = a.wrapping_add(0x6d2b79f5);
        let mut t = (a ^ (a >> 15)).wrapping_mul(a | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        f64::from(t ^ (t >> 14)) / 4294967296.0
    }
}
fn doc(v: Value) -> NewDoc<'static> {
    let values: Map<String, Value> = v.as_object().cloned().unwrap();
    NewDoc { values, ..Default::default() }
}
fn first(t: &Tenant, k: Option<usize>, skip: usize, descending: bool) -> Vec<Value> {
    let mut q = json!({ "sortBy": [{ "field": "key", "direction": if descending { "descending" } else { "ascending" } }], "fields": ["key"], "offset": skip });
    if let Some(k) = k {
        q["limit"] = json!(k);
    }
    let found = t.open_db("many").unwrap().query(&Query::from_json(&q, &|n| t.open_db(n)).unwrap()).unwrap();
    serde_json::to_value(found).unwrap()["rows"].as_array().unwrap().iter().map(|r| json!([r["docId"], r["fields"]["key"]])).collect()
}

// ts: LargeScaleQuickFixes › equals a stable full sort, ties included
// ts: LargeScaleQuickFixes › descending comparator
#[test]
fn the_first_rows_are_those_of_all() {
    let t = tenant();
    let mut next = random(42);
    let docs: Vec<_> = (0..1_000).map(|_| doc(json!({ "key": (next() * 20.0).floor() }))).collect();
    t.open_db("many").unwrap().create_docs(&docs).unwrap();
    for descending in [false, true] {
        let all = first(&t, None, 0, descending);
        assert_eq!(all.len(), 1_000);
        let keys: Vec<f64> = all.iter().map(|r| r[1].as_f64().unwrap()).collect();
        assert!(keys.windows(2).all(|w| if descending { w[0] >= w[1] } else { w[0] <= w[1] }));
        for k in [1, 7, 50, 333, 999, 1_000, 1_200] {
            assert_eq!(first(&t, Some(k), 0, descending), all[..k.min(1_000)], "{k}");
            // Pages do not repeat or lose rows with equal keys.
            assert_eq!(first(&t, Some(k), 40, descending), all[40..(40 + k).min(1_000)], "{k}");
        }
    }
}

/// Breaks when it is told to.
struct Shaky {
    host: Mutex<Host>,
    broken: AtomicBool,
}
impl Link for Shaky {
    fn call(&self, request: &[u8]) -> Result<Vec<u8>> {
        ensure!(!self.broken.load(Ordering::Relaxed), "boom");
        Ok(self.host.lock().unwrap().answer(request))
    }
}

// ts: DBCache › should not commit processedEntryCursor when sync processing fails
#[test]
fn a_broken_run_loses_nothing() {
    let p = people();
    let link = Arc::new(Shaky { host: Mutex::new(Host::new(|_| Ok(Box::new(MemoryStores)))), broken: false.into() });
    let at = RemoteStores::connect(link.clone(), "shaky").unwrap();
    let t = Tenant::open(T, admin_pem(), &p.me, PW, bag(), None).unwrap().with_stores(Box::new(at));
    t.register_user(&p.admin_key, &p.me.to_public(), None).unwrap();
    let db = t.open_db("many").unwrap();
    db.create_docs(&(0..5).map(|i| doc(json!({ "key": i }))).collect::<Vec<_>>()).unwrap();
    assert_eq!(first(&t, None, 0, false).len(), 5);
    db.create_docs(&(5..9).map(|i| doc(json!({ "key": i }))).collect::<Vec<_>>()).unwrap();
    link.broken.store(true, Ordering::Relaxed);
    let q = Query::from_json(&json!({}), &|n| t.open_db(n)).unwrap();
    assert!(why(db.query(&q)).contains("boom"));
    link.broken.store(false, Ordering::Relaxed);
    let keys: Vec<Value> = first(&t, None, 0, false).into_iter().map(|r| r[1].clone()).collect();
    assert_eq!(keys, (0..9).map(|i| json!(i)).collect::<Vec<_>>());
}
