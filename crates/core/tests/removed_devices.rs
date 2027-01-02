//! What somebody wrote stays valid after their device was removed, also where a rule asks for
//! their name, and for devices that have never seen the tenant before. What the device writes
//! after that does not count.
mod common;
#[path = "common/crew.rs"]
mod crew;
use common::*;
use mindoodb_core::crypto::Witness;
use mindoodb_core::db::NewDoc;
use mindoodb_core::people::UserChange;
use mindoodb_core::rights::Rule;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{clock, Identity, Tenant};
use serde_json::json;

const T0: i64 = 1_767_225_600_000;
const BEN: &str = "CN=ben/O=testtenant";

struct Lab {
    t: Tenant,
    ben: PrivateUserId,
    key: Identity,
    now: i64,
}
impl Drop for Lab {
    fn drop(&mut self) {
        clock::fix(None);
    }
}
impl Lab {
    /// Everybody has to write their own name into `by`.
    fn new() -> Self {
        clock::fix(Some(T0));
        let ben = PrivateUserId { username: BEN.into(), ..crew::identity(1) };
        let mut lab = Self { t: tenant(), key: ben.unlock(PW).unwrap(), ben, now: T0 };
        lab.t.trust_witness(admin(), &Witness::from_seed(&[7; 32]).unwrap().public_pem, None).unwrap();
        lab.t.register_user(admin(), &lab.ben.to_public(), None).unwrap();
        lab.t.set_policy(admin(), None, &[]).unwrap();
        let other = json!([{ "key": "by", "op": "notEquals", "value": "${user.username}", "when": "after" }]);
        for op in ["doc_create", "doc_change"] {
            let rule = Rule { id: op, op, db: "deals", deny: true, pseudo: &["$everyone"], fields: Some(&other), ..Default::default() };
            lab.t.set_rule(admin(), &rule).unwrap();
        }
        lab.settle("directory");
        lab
    }
    /// A server receives what was written, and time goes on.
    fn settle(&mut self, db: &str) {
        stamp(&self.t, db, self.now);
        self.now += 60_000;
        clock::fix(Some(self.now));
    }
    fn ben_creates(&mut self, by: &str) -> String {
        let values = json!({ "by": by, "stage": "lead" }).as_object().unwrap().clone();
        let db = self.t.open_db("deals").unwrap().without_precheck();
        let id = db.create_doc(NewDoc { signer: Some(&self.key), values, ..Default::default() }).unwrap().id;
        self.settle("deals");
        id
    }
    fn ben_changes(&mut self, id: &str, stage: &str) {
        let db = self.t.open_db("deals").unwrap().without_precheck();
        db.edit_with(&self.key, &mut db.get(id).unwrap(), |d| d.set("stage", stage)).unwrap();
        self.settle("deals");
    }
    fn change(&mut self, c: &UserChange) {
        self.t.update_user(admin(), BEN, c).unwrap();
        self.settle("directory");
    }
    /// On the device that saw everything, and on one that starts now.
    fn stages(&self, id: &str) -> [Option<String>; 2] {
        let new = second_device(&self.t);
        for db in ["directory", "deals"] {
            pull(&new.open_db(db).unwrap(), &self.t.open_db(db).unwrap());
        }
        [&self.t, &new].map(|t| {
            let doc = t.open_db("deals").unwrap().find(id).unwrap()?;
            doc.get("stage").unwrap()?.as_str().map(String::from)
        })
    }
}
fn admin() -> &'static Identity {
    &people().admin_key
}
fn both(stage: &str) -> [Option<String>; 2] {
    [Some(stage.into()), Some(stage.into())]
}

#[test]
fn what_it_wrote_before_stays() {
    let mut lab = Lab::new();
    let id = lab.ben_creates(BEN);
    lab.ben_changes(&id, "won");
    let forged = lab.ben_creates("CN=anna/O=testtenant");
    assert_eq!((lab.stages(&id), lab.stages(&forged)), (both("won"), [None, None]));
    let key = lab.key.signing_public_pem.clone();
    lab.change(&UserChange { revoke: &[&key], ..Default::default() });
    assert_eq!((lab.stages(&id), lab.stages(&forged)), (both("won"), [None, None]));
}

#[test]
fn what_it_writes_afterwards_does_not_count() {
    let mut lab = Lab::new();
    let id = lab.ben_creates(BEN);
    lab.t.revoke_user(admin(), BEN, None).unwrap();
    lab.settle("directory");
    lab.ben_changes(&id, "lost");
    let late = lab.ben_creates(BEN);
    assert_eq!((lab.stages(&id), lab.stages(&late)), (both("lead"), [None, None]));
}

#[test]
fn let_in_again() {
    let mut lab = Lab::new();
    let id = lab.ben_creates(BEN);
    let key = lab.key.signing_public_pem.clone();
    lab.change(&UserChange { revoke: &[&key], ..Default::default() });
    let between = lab.ben_creates(BEN);
    lab.change(&UserChange { restore: &[&key], ..Default::default() });
    lab.ben_changes(&id, "won");
    assert_eq!((lab.stages(&id), lab.stages(&between)), (both("won"), [None, None]));
}

/// The same device under another name: each entry is judged by the name of its time.
#[test]
fn under_another_name() {
    const NEW: &str = "CN=benjamin/O=testtenant";
    let mut lab = Lab::new();
    let old = lab.ben_creates(BEN);
    lab.t.revoke_user(admin(), BEN, None).unwrap();
    lab.settle("directory");
    let renamed = PrivateUserId { username: NEW.into(), ..lab.ben.clone() };
    lab.t.register_user(admin(), &renamed.to_public(), None).unwrap();
    lab.settle("directory");
    let (new, stale) = (lab.ben_creates(NEW), lab.ben_creates(BEN));
    assert_eq!((lab.stages(&old), lab.stages(&new), lab.stages(&stale)), (both("lead"), both("lead"), [None, None]));
    lab.t.revoke_user(admin(), NEW, None).unwrap();
    lab.settle("directory");
    assert_eq!((lab.stages(&old), lab.stages(&new), lab.stages(&stale)), (both("lead"), both("lead"), [None, None]));
}
