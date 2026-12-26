//! Copying what a database held at a time by the clock of the server: the same as
//! `open_db_by` shows. Ported from CopyDocumentTrustedTime.
mod common;
#[path = "common/crew.rs"]
mod crew;
use common::*;
use mindoodb_core::copy::{CopyOptions, Selector};
use mindoodb_core::crypto::Witness;
use mindoodb_core::db::Db;
use mindoodb_core::doc::{Document, Gone};
use mindoodb_core::rights::Rule;
use mindoodb_core::time::TimeBasis::{self, Author, Trusted};
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{clock, Identity, Tenant};
use serde_json::{json, Value};
use std::cell::Cell;

/// 2026-01-01
const T0: i64 = 1_767_225_600_000;
const MIN: i64 = 60_000;
const BEN: &str = "CN=ben/OU=sales/O=testtenant";

fn admin() -> &'static Identity {
    &people().admin_key
}
fn at(at: i64, basis: TimeBasis) -> CopyOptions<'static> {
    CopyOptions { at: Some(at), basis, ..Default::default() }
}
struct Lab {
    t: Tenant,
    ben: Identity,
    now: Cell<i64>,
}
impl Drop for Lab {
    fn drop(&mut self) {
        clock::fix(None);
    }
}
impl Lab {
    fn new() -> Self {
        clock::fix(Some(T0));
        let ben = PrivateUserId { username: BEN.into(), ..crew::identity(1) };
        let lab = Self { t: tenant(), ben: ben.unlock(PW).unwrap(), now: Cell::new(T0) };
        lab.t.trust_witness(admin(), &Witness::from_seed(&[7; 32]).unwrap().public_pem, None).unwrap();
        lab.t.register_user(admin(), &ben.to_public(), None).unwrap();
        lab.settle();
        lab
    }
    fn pass(&self) {
        self.now.set(self.now.get() + MIN);
        clock::fix(Some(self.now.get()));
    }
    /// A moment between what was received before and after it.
    fn pause(&self) -> i64 {
        let cutoff = self.now.get();
        self.pass();
        cutoff
    }
    fn settle(&self) {
        stamp(&self.t, "directory", self.now.get());
        self.pass();
    }
    fn receive(&self) {
        stamp(&self.t, "deals", self.now.get());
        self.pass();
    }
    /// Without a look at the rules first.
    fn db(&self) -> Db<'_> {
        self.t.open_db("deals").unwrap().without_precheck()
    }
    fn target(&self) -> Db<'_> {
        self.t.open_db("copies").unwrap()
    }
    fn deal(&self, stage: &str) -> String {
        let id = self.db().create(None, &[("stage", json!(stage))]).unwrap().id;
        self.receive();
        id
    }
    /// Ben's device says it is `clock_says`.
    fn ben_writes(&self, id: &str, stage: &str, clock_says: i64) {
        clock::fix(Some(clock_says));
        let db = self.db();
        db.edit_with(&self.ben, &mut db.get(id).unwrap(), |d| d.set("stage", stage)).unwrap();
        clock::fix(Some(self.now.get()));
    }
    fn copy(&self, id: &str, o: &CopyOptions) -> anyhow::Result<Document> {
        let copied = self.db().copy_doc(id, &self.target(), o)?;
        self.target().get(&copied.doc_id)
    }
    fn stage(&self, id: &str, o: &CopyOptions) -> Value {
        self.copy(id, o).unwrap().to_json().unwrap()["stage"].clone()
    }
    fn past(&self, id: &str, at: i64) -> Value {
        self.t.open_db_by("deals", at, Trusted).unwrap().get(id).unwrap().to_json().unwrap()["stage"].clone()
    }
}

// ts: CopyDocumentTrustedTime › leaves out an entry its author backdated
#[test]
fn backdated() {
    let lab = Lab::new();
    let id = lab.deal("lead");
    lab.pass();
    let cutoff = lab.pause();
    lab.ben_writes(&id, "poisoned", cutoff - MIN);
    lab.receive();
    assert_eq!(lab.stage(&id, &at(cutoff, Author)), "poisoned");
    let copy = lab.copy(&id, &at(cutoff, Trusted)).unwrap().to_json().unwrap();
    assert_eq!(copy["stage"], "lead");
    let from = &copy["_provenance"];
    assert_eq!((&from["sourceAtTimestamp"], &from["sourceTimeBasis"]), (&json!(cutoff), &json!("trusted")));
    assert_eq!(lab.db().get(&id).unwrap().to_json().unwrap()["stage"], "poisoned");
}

// ts: CopyDocumentTrustedTime › takes an entry witnessed in time although its author's clock ran ahead, and no un-witnessed one
#[test]
fn received_in_time() {
    let lab = Lab::new();
    let id = lab.deal("lead");
    lab.ben_writes(&id, "early", lab.now.get() + 100 * MIN);
    lab.receive();
    let cutoff = lab.pause();
    lab.ben_writes(&id, "offline", cutoff - MIN);
    assert_eq!(lab.stage(&id, &at(cutoff, Trusted)), "early");
}

// ts: CopyDocumentTrustedTime › ends just before the instant, like openDB; the author clock includes it
#[test]
fn the_very_moment() {
    let lab = Lab::new();
    let id = lab.deal("lead");
    let instant = lab.now.get();
    lab.ben_writes(&id, "won", instant);
    lab.receive();
    assert_eq!(lab.past(&id, instant), "lead");
    assert_eq!(lab.stage(&id, &at(instant, Trusted)), "lead");
    assert_eq!(lab.stage(&id, &at(instant + 1, Trusted)), "won");
    assert_eq!(lab.stage(&id, &at(instant, Author)), "won");
}

// ts: CopyDocumentTrustedTime › does not copy a document that did not exist or was deleted then
#[test]
fn not_there() {
    let lab = Lab::new();
    let before = lab.pause();
    let id = lab.deal("lead");
    let alive = lab.pause();
    lab.db().delete(&id).unwrap();
    lab.receive();
    let deleted = lab.pause();
    let why = |t| lab.copy(&id, &at(t, Trusted)).err().unwrap();
    assert!(why(before).to_string().contains(&format!("did not exist at timestamp {before}")));
    assert_eq!(lab.stage(&id, &at(alive, Trusted)), "lead");
    let e = why(deleted);
    assert!(matches!(e.downcast_ref(), Some(Gone::Deleted(d)) if *d == id), "{e:#}");
}

// ts: CopyDocumentTrustedTime › copies only what the access rules accept
#[test]
fn with_rules() {
    let lab = Lab::new();
    lab.t.set_policy(admin(), None, &[]).unwrap();
    lab.settle();
    lab.t.set_policy(admin(), Some("deals"), &[("denyDocChange", json!(true)), ("denyDocDelete", json!(true))]).unwrap();
    lab.settle();
    let rule = Rule { id: "sales", op: "doc_change", db: "deals", groups: &["sales"], ..Default::default() };
    lab.t.set_rule(admin(), &rule).unwrap();
    lab.settle();
    let id = lab.deal("lead");
    lab.ben_writes(&id, "refused", lab.now.get());
    lab.receive();
    let refused = lab.pause();
    lab.t.add_to_group(admin(), "sales", &[BEN]).unwrap();
    lab.settle();
    lab.ben_writes(&id, "accepted", lab.now.get());
    lab.db().delete_as(&lab.ben, &id).unwrap();
    lab.receive();
    let accepted = lab.pause();
    for (cutoff, stage) in [(refused, "lead"), (accepted, "accepted")] {
        assert_eq!(lab.past(&id, cutoff), stage);
        assert_eq!(lab.stage(&id, &at(cutoff, Trusted)), stage);
    }
}

// ts: CopyDocumentTrustedTime › copies the attachments of that state
#[test]
fn with_files() {
    let lab = Lab::new();
    let id = lab.deal("lead");
    let attach = |name: &str, text: &str| {
        let db = lab.db();
        db.edit(&mut db.get(&id).unwrap(), |d| d.add_attachment(name, "text/plain", text.as_bytes()).map(drop)).unwrap();
        lab.receive();
    };
    attach("then.txt", "then");
    let cutoff = lab.pause();
    attach("later.txt", "later");
    let copied = lab.db().copy_doc(&id, &lab.target(), &at(cutoff, Trusted)).unwrap();
    assert_eq!(copied.attachments, 1);
    let copy = lab.target().get(&copied.doc_id).unwrap();
    let files = copy.attachments().unwrap();
    assert_eq!(files.iter().map(|f| f.file_name.as_str()).collect::<Vec<_>>(), ["then.txt"]);
    assert_eq!(lab.target().read_attachment(&copy, &files[0].attachment_id).unwrap(), b"then");
}

// ts: CopyDocumentTrustedTime › works for many documents and is ignored where atTimestamp is
#[test]
fn many_and_ignored() {
    let lab = Lab::new();
    let ids = [lab.deal("a"), lab.deal("b")];
    let cutoff = lab.pause();
    ids.iter().for_each(|id| lab.ben_writes(id, "later", cutoff - 2 * MIN));
    lab.receive();
    let o = at(cutoff, Trusted);
    assert!(lab.db().can_copy_doc(&ids[0], &lab.target(), &o).unwrap().allowed);
    let done = lab.db().copy_docs(&Selector { ids: &[&ids[0], &ids[1]], ..Default::default() }, &lab.target(), &o).unwrap();
    assert!(done.failed.is_empty(), "{:?}", done.failed);
    let target = lab.target();
    let mut stages: Vec<Value> =
        target.doc_ids(&[]).unwrap().iter().map(|id| target.get(id).unwrap().to_json().unwrap()["stage"].clone()).collect();
    stages.sort_by_key(|v| v.to_string());
    assert_eq!(stages, ["a", "b"]);
    // Without a time, and with the whole history, there is nothing to choose.
    assert_eq!(lab.stage(&ids[0], &CopyOptions { basis: Trusted, ..Default::default() }), "later");
    assert_eq!(lab.stage(&ids[0], &CopyOptions { history: true, ..o }), "later");
    assert!(TimeBasis::from_json(&json!("server")).unwrap_err().to_string().contains("use \"author\" or \"trusted\""));
}
