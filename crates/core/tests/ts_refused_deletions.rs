//! A deletion or restoration that the access rules refuse has no effect on any list: ids,
//! queries, totals, the feed and the words of a database agree with its documents.
//! Ported from RefusedDeletionLists (TypeScript: "lists and refused deletions").
mod common;
#[path = "common/crew.rs"]
mod crew;
use common::*;
use mindoodb_core::crypto::Witness;
use mindoodb_core::db::Db;
use mindoodb_core::fulltext::TextConfig;
use mindoodb_core::query::{Aggregate, Query, QueryOptions, Total, TotalOp};
use mindoodb_core::rights::Rule;
use mindoodb_core::time::TimeBasis;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{clock, Identity, Tenant};
use serde_json::json;
use std::collections::HashMap;

/// 2026-01-01
const T0: i64 = 1_767_225_600_000;
const MIN: i64 = 60_000;
const HERE: [&str; 2] = ["kept", "refused"];
const GONE: [&str; 2] = ["deleted", "restore refused"];

fn admin() -> &'static Identity {
    &people().admin_key
}
struct Lab {
    t: Tenant,
    now: i64,
    names: HashMap<String, &'static str>,
    cutoff: i64,
}
impl Drop for Lab {
    fn drop(&mut self) {
        clock::fix(None);
    }
}
impl Lab {
    fn new() -> Self {
        clock::fix(Some(T0));
        let ben = PrivateUserId { username: "CN=ben/OU=sales/O=testtenant".into(), ..crew::identity(1) };
        let key = ben.unlock(PW).unwrap();
        let mut lab = Self { t: tenant(), now: T0, names: HashMap::new(), cutoff: 0 };
        lab.t.trust_witness(admin(), &Witness::from_seed(&[7; 32]).unwrap().public_pem, None).unwrap();
        lab.t.register_user(admin(), &ben.to_public(), None).unwrap();
        lab.t.set_policy(admin(), None, &[]).unwrap();
        lab.t.set_policy(admin(), Some("deals"), &[("denyDocDelete", json!(true)), ("denyDocUndelete", json!(true))]).unwrap();
        for op in ["doc_delete", "doc_undelete"] {
            let rule = Rule { id: &format!("author-{op}"), op, db: "deals", pseudo: &["$author"], ..Default::default() };
            lab.t.set_rule(admin(), &rule).unwrap();
        }
        lab.settle("directory");
        let ids = [HERE[0], HERE[1], GONE[0], GONE[1]].map(|stage| {
            let id = lab.t.open_db("deals").unwrap().create(None, &[("stage", json!(stage))]).unwrap().id;
            lab.names.insert(id.clone(), stage);
            lab.settle("deals");
            id
        });
        {
            let db = lab.t.open_db("deals").unwrap().without_precheck();
            db.delete_as(&key, &ids[1]).unwrap();
            db.delete(&ids[2]).unwrap();
            db.delete(&ids[3]).unwrap();
        }
        lab.settle("deals");
        lab.t.open_db("deals").unwrap().without_precheck().undelete_as(&key, &ids[3]).unwrap();
        lab.settle("deals");
        lab.cutoff = lab.now;
        lab.pass();
        lab
    }
    fn pass(&mut self) {
        self.now += MIN;
        clock::fix(Some(self.now));
    }
    fn settle(&mut self, db: &str) {
        stamp(&self.t, db, self.now);
        self.pass();
    }
    /// Every list has the same documents.
    fn agrees(&self, db: &Db) {
        let names = |ids: Vec<String>| {
            let mut all: Vec<&str> = ids.iter().filter_map(|id| self.names.get(id).copied()).collect();
            all.sort_unstable();
            all
        };
        assert_eq!(names(db.doc_ids(&[]).unwrap()), HERE, "ids");
        assert_eq!(names(db.deleted_doc_ids(&[]).unwrap()), GONE, "deleted ids");
        assert_eq!(names(self.names.keys().filter(|id| db.get(id).is_ok()).cloned().collect()), HERE, "documents");
        let query = Query::default().fields(&["stage"]);
        let ids = |r: mindoodb_core::query::QueryResult| r.rows.into_iter().map(|r| r.doc_id).collect();
        assert_eq!(names(ids(db.query(&query).unwrap())), HERE, "query");
        assert_eq!(names(ids(db.query_with(&query, &QueryOptions { full_scan: true, ..Default::default() }).unwrap())), HERE, "full scan");
        let totals = [("n".to_string(), Total::of(TotalOp::Count, "stage"))].into();
        let groups = db.aggregate(&Aggregate { group_by: vec!["stage".into()], totals, ..Default::default() }).unwrap().groups;
        let mut keys: Vec<String> = groups.iter().filter_map(|g| g.key[0].as_str().map(String::from)).collect();
        keys.sort_unstable();
        assert_eq!(keys, HERE, "totals");
        let feed = db.changes_since(0).unwrap().map(Result::unwrap).filter(|c| !c.deleted).map(|c| c.doc_id).collect();
        assert_eq!(names(feed), HERE, "feed");
        let words = db.fulltext_with(TextConfig { enabled: true, ..Default::default() }).unwrap();
        let hits = |word: &str| names(words.search(&word.into(), None).unwrap().hits.into_iter().map(|h| h.doc_id).collect());
        assert_eq!((hits("refused"), hits("kept"), hits("deleted")), (vec!["refused"], vec!["kept"], vec![]), "words");
    }
}

// ts: RefusedDeletionLists › agree with the documents in time travel (%s clock)
#[test]
fn in_the_past() {
    let lab = Lab::new();
    for basis in [TimeBasis::Trusted, TimeBasis::Author] {
        lab.agrees(&lab.t.open_db_by("deals", lab.cutoff, basis).unwrap());
    }
}

// ts: RefusedDeletionLists › agree with the documents on another device
#[test]
fn on_another_device() {
    let lab = Lab::new();
    lab.agrees(&lab.t.open_db("deals").unwrap());
    let device = second_device(&lab.t);
    stamp(&device, "directory", lab.now);
    let deals = device.open_db("deals").unwrap();
    pull(&deals, &lab.t.open_db("deals").unwrap());
    lab.agrees(&deals);
    let mut log: Vec<&str> = deals.quarantine_log().unwrap().iter().map(|q| lab.names[&q.doc_id]).collect();
    log.sort_unstable();
    assert_eq!(log, ["refused", "restore refused"]);
}
