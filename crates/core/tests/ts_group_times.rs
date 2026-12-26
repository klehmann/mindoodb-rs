//! Rules about groups judge an entry with the members at the time that counts for it: who
//! leaves or joins later changes nothing about what a server has seen before.
//! Ported from GroupMembershipAtTrustedTime.
mod common;
#[path = "common/crew.rs"]
mod crew;
use common::*;
use mindoodb_core::crypto::Witness;
use mindoodb_core::rights::Rule;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{clock, Entry, Identity, Tenant};
use serde_json::{json, Value};

/// 2026-01-01
const T0: i64 = 1_767_225_600_000;
const MIN: i64 = 60_000;
const BEN: &str = "CN=ben/OU=sales/O=testtenant";
const HEAD: i64 = i64::MAX;

fn admin() -> &'static Identity {
    &people().admin_key
}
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
    /// Only the group `sales` may change deals.
    fn new() -> Self {
        clock::fix(Some(T0));
        let ben = PrivateUserId { username: BEN.into(), ..crew::identity(1) };
        let mut lab = Self { t: tenant(), key: ben.unlock(PW).unwrap(), ben, now: T0 };
        lab.t.trust_witness(admin(), &Witness::from_seed(&[7; 32]).unwrap().public_pem, None).unwrap();
        lab.t.register_user(admin(), &lab.ben.to_public(), None).unwrap();
        lab.t.set_policy(admin(), None, &[]).unwrap();
        lab.t.set_policy(admin(), Some("deals"), &[("denyDocChange", json!(true))]).unwrap();
        lab.t.set_rule(admin(), &Rule { id: "sales", op: "doc_change", db: "deals", groups: &["sales"], ..Default::default() }).unwrap();
        lab.settle("directory");
        lab
    }
    /// A server receives what was written, and time goes on.
    fn settle(&mut self, db: &str) {
        stamp(&self.t, db, self.now);
        self.now += MIN;
        clock::fix(Some(self.now));
    }
    fn join(&mut self, group: &str, who: &str) {
        self.t.add_to_group(admin(), group, &[who]).unwrap();
        self.settle("directory");
    }
    fn leave(&mut self, group: &str, who: &str) {
        self.t.remove_from_group(admin(), group, &[who]).unwrap();
        self.settle("directory");
    }
    fn deal(&mut self) -> String {
        let id = self.t.open_db("deals").unwrap().create(None, &[("stage", json!("lead"))]).unwrap().id;
        self.settle("deals");
        id
    }
    /// Without a check beforehand.
    fn ben_writes(&self, id: &str, stage: &str) {
        let db = self.t.open_db("deals").unwrap().without_precheck();
        db.edit_with(&self.key, &mut db.get(id).unwrap(), |d| d.set("stage", stage)).unwrap();
    }
    fn stage(&self, id: &str) -> Value {
        stage(&self.t, id)
    }
    fn refused(&self, id: &str) -> usize {
        self.t.open_db("deals").unwrap().get(id).unwrap().refused.len()
    }
    fn may(&self, db: &str, at: i64, doc: &Value) -> bool {
        use mindoodb_core::access::Content;
        let who = self.t.who(&self.key.signing_public_pem, at, false).unwrap();
        let doc = Some(doc);
        self.t.directory().unwrap().rules_at(at).decide("doc_change", db, &who, Content::Known { before: doc, after: doc }).allowed
    }
}
fn stage(t: &Tenant, id: &str) -> Value {
    t.open_db("deals").unwrap().get(id).unwrap().get("stage").unwrap().unwrap()
}

// ts: GroupMembershipAtTrustedTime › keeps an accepted change when its author leaves the group later
#[test]
fn leaves_later() {
    let mut lab = Lab::new();
    lab.join("sales", BEN);
    let id = lab.deal();
    lab.ben_writes(&id, "won");
    lab.settle("deals");
    assert_eq!(lab.stage(&id), "won");
    lab.leave("sales", BEN);
    assert_eq!((lab.stage(&id), lab.refused(&id)), (json!("won"), 0));
}

// ts: GroupMembershipAtTrustedTime › keeps a change rejected when its author joins the group later
#[test]
fn joins_later() {
    let mut lab = Lab::new();
    let id = lab.deal();
    lab.ben_writes(&id, "won");
    lab.settle("deals");
    assert_eq!(lab.stage(&id), "lead");
    lab.join("sales", BEN);
    assert_eq!((lab.stage(&id), lab.refused(&id)), (json!("lead"), 1));
}

// ts: GroupMembershipAtTrustedTime › rejects what is witnessed after the author left, and what is not witnessed yet
#[test]
fn no_server_has_seen_it() {
    let mut lab = Lab::new();
    lab.join("sales", BEN);
    let id = lab.deal();
    // The clock of the device proves nothing.
    lab.ben_writes(&id, "won");
    lab.leave("sales", BEN);
    assert_eq!(lab.stage(&id), "lead");
    lab.settle("deals");
    assert_eq!((lab.stage(&id), lab.refused(&id)), (json!("lead"), 1));
}

// ts: GroupMembershipAtTrustedTime › resolves nested groups, wildcard members and deleted groups at the time of the entry
#[test]
fn groups_of_groups() {
    let mut lab = Lab::new();
    let all = "*/OU=sales/O=testtenant";
    let mut steps = vec![];
    let mut step = |lab: &mut Lab, allowed: bool, change: &dyn Fn(&mut Lab)| {
        steps.push((lab.now, allowed));
        change(lab);
    };
    step(&mut lab, false, &|l| l.join("sales", "north"));
    step(&mut lab, true, &|l| l.join("north", all));
    step(&mut lab, false, &|l| l.leave("north", all));
    step(&mut lab, true, &|l| l.join("north", BEN));
    step(&mut lab, false, &|l| l.leave("sales", "north"));
    step(&mut lab, true, &|l| l.join("sales", BEN));
    step(&mut lab, false, &|l| {
        l.t.delete_group(admin(), "sales").unwrap();
        l.settle("directory");
    });
    for (at, allowed) in steps {
        for at in [at, at + MIN / 2] {
            assert_eq!((at, lab.may("deals", at, &Value::Null)), (at, allowed));
            assert_eq!((at, lab.t.was_allowed_at("doc_change", BEN, "deals", at, None).unwrap().allowed), (at, allowed));
        }
    }
    assert!(!lab.may("deals", HEAD, &Value::Null));
}

// ts: GroupMembershipAtTrustedTime › uses the same memberships for memberOfFieldGroup and the user placeholders
#[test]
fn groups_in_conditions() {
    let mut lab = Lab::new();
    let rules = [
        ("byfield", json!([{ "key": "region", "op": "memberOfFieldGroup", "value": "sales-{value}" }]), json!({ "region": "north" })),
        ("bygroups", json!([{ "key": "editors", "op": "containsAny", "value": "${user.groups}" }]), json!({ "editors": ["sales-north"] })),
        (
            "bynames",
            json!([{ "key": "editors", "op": "containsAny", "value": "${user.usernames}" }]),
            json!({ "editors": ["sales-north"] }),
        ),
    ];
    for (db, fields, _) in &rules {
        lab.t.set_policy(admin(), Some(db), &[("denyDocChange", json!(true))]).unwrap();
        let rule = Rule { id: db, op: "doc_change", db, pseudo: &["$everyone"], fields: Some(fields), ..Default::default() };
        lab.t.set_rule(admin(), &rule).unwrap();
    }
    lab.settle("directory");
    let before = lab.now;
    lab.settle("directory");
    lab.join("sales-north", BEN);
    let member = lab.now;
    lab.settle("directory");
    lab.leave("sales-north", BEN);
    for (db, _, doc) in &rules {
        let allowed = [before, member, lab.now, HEAD].map(|at| lab.may(db, at, doc));
        assert_eq!((*db, allowed), (*db, [false, true, false, false]));
    }
}

// ts: GroupMembershipAtTrustedTime › decides pushes and reads by the current members
#[test]
fn what_somebody_may_do_now() {
    let mut lab = Lab::new();
    lab.join("sales", BEN);
    let id = lab.deal();
    let known = ids(&lab.t, "deals");
    lab.ben_writes(&id, "won");
    let new = entries(&lab.t, "deals").into_iter().find(|e| !known.contains(&e.meta.id)).unwrap();
    lab.t.set_policy(admin(), Some("deals"), &[("denyDocChange", json!(true)), ("denyDocRead", json!(true))]).unwrap();
    lab.t.set_rule(admin(), &Rule { id: "read", op: "doc_read", db: "deals", groups: &["sales"], ..Default::default() }).unwrap();
    let may = |lab: &Lab| {
        let rules = lab.t.directory().unwrap().rules_at(HEAD);
        let write = lab.t.may_write(&rules, &new, "deals", None).unwrap().allowed;
        (write, lab.t.db_access(&lab.key.signing_public_pem, "deals").unwrap().mode == mindoodb_core::personal::Mode::Read)
    };
    assert_eq!(may(&lab), (true, true));
    // Written while Ben was a member, but he is none when it arrives.
    lab.leave("sales", BEN);
    assert_eq!(may(&lab), (false, false));
}

// ts: GroupMembershipAtTrustedTime › reaches the same verdict on every device, whatever order the entries arrive in
#[test]
fn in_any_order() {
    let mut lab = Lab::new();
    let setup = ids(&lab.t, "directory");
    lab.join("sales", BEN);
    let id = lab.deal();
    lab.ben_writes(&id, "won");
    lab.settle("deals");
    lab.leave("sales", BEN);
    lab.ben_writes(&id, "after");
    lab.settle("deals");
    lab.join("sales", BEN);
    let (before, groups): (Vec<Entry>, Vec<Entry>) = entries(&lab.t, "directory").into_iter().partition(|e| setup.contains(&e.meta.id));
    let deals = entries(&lab.t, "deals");
    assert!(groups.len() >= 3);
    for (groups_first, is_backwards) in [(true, false), (false, false), (false, true)] {
        let device = tenant();
        // With looks in between: nothing may be remembered that is not true later.
        let put = |db: &str, all: &[Entry]| {
            let mut all: Vec<&Entry> = all.iter().collect();
            if is_backwards {
                all.reverse();
            }
            for e in all {
                device.open_db(db).unwrap().store().put(std::slice::from_ref(e)).unwrap();
                if ids(&device, "deals").len() == deals.len() {
                    stage(&device, &id);
                }
            }
        };
        put("directory", &before);
        if groups_first {
            put("directory", &groups);
            put("deals", &deals);
        } else {
            put("deals", &deals);
            put("directory", &groups);
        }
        let refused = device.open_db("deals").unwrap().get(&id).unwrap().refused.len();
        assert_eq!((stage(&device, &id), refused), (json!("won"), 1), "{groups_first} {is_backwards}");
    }
}
fn entries(t: &Tenant, db: &str) -> Vec<Entry> {
    let db = t.open_db(db).unwrap();
    let store = db.store();
    store.get(&store.all_ids().unwrap()).unwrap()
}
fn ids(t: &Tenant, db: &str) -> Vec<String> {
    t.open_db(db).unwrap().store().all_ids().unwrap()
}
