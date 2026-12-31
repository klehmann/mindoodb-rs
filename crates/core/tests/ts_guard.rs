//! Ported from WriteAccessPrecheck, Tier2Quarantine, Tier2FieldOperators,
//! Tier2QuarantineIncrementalSync, CrmWorkedExample, MaterializationGuard,
//! QuarantineCascade and InboundQuarantineLog, and AuthorGrantLevel.
use mindoodb_core::access::Decision;
use mindoodb_core::crypto::{sha256_hex, Witness};
use mindoodb_core::db::{Db, NewDoc, StoppedInPart};
use mindoodb_core::doc::{Document, Snapshots};
use mindoodb_core::edit::DocumentUpdate;
use mindoodb_core::guard::{AccessDenied, Quarantined};
use mindoodb_core::rights::Rule;
use mindoodb_core::trust::{Reason, HEAD};
use mindoodb_core::{now_ms, Entry, Identity, Tenant};
use serde_json::{json, Value};
use std::sync::OnceLock;

mod common;
#[path = "common/crew.rs"]
mod crew;
use common::*;

struct Lab {
    /// Someone who is neither Alice nor Bob.
    t: Tenant,
    alice: &'static Identity,
    bob: &'static Identity,
    /// How rules and documents name her.
    alice_name: String,
}
fn admin() -> &'static Identity {
    &people().admin_key
}
fn keys() -> &'static (Identity, Identity) {
    static K: OnceLock<(Identity, Identity)> = OnceLock::new();
    K.get_or_init(|| (crew::identity(0).unlock(PW).unwrap(), crew::identity(1).unlock(PW).unwrap()))
}
impl Lab {
    fn new() -> Self {
        let t = tenant();
        for (i, name) in ["CN=alice/O=testtenant", "CN=bob/O=testtenant"].iter().enumerate() {
            let id = mindoodb_core::user::PrivateUserId { username: name.to_string(), ..crew::identity(i) };
            t.register_user(admin(), &id.to_public(), Some("desk")).unwrap();
        }
        let (alice, bob) = keys();
        let alice_name = t.who(&alice.signing_public_pem, HEAD, false).unwrap().username;
        Self { t, alice, bob, alice_name }
    }
    /// Only who is named in `myeditors` may write, only the author may delete.
    fn crm() -> Self {
        let lab = Self::new();
        let deny = ["denyDocCreate", "denyDocChange", "denyDocDelete", "denyDocUndelete"].map(|k| (k, json!(true)));
        lab.t.set_policy(admin(), None, &[]).unwrap();
        lab.t.set_policy(admin(), Some("crm"), &deny).unwrap();
        let editors = |when: &str| json!([{ "key": "myeditors", "op": "containsAny", "value": "${user.usernames}", "when": when }]);
        let (after, before) = (editors("after"), editors("before"));
        lab.rule(Rule {
            id: "crm_create_self_editor",
            op: "doc_create",
            pseudo: &["$everyone"],
            fields: Some(&after),
            ..Default::default()
        });
        lab.rule(Rule {
            id: "crm_change_if_editor",
            op: "doc_change",
            pseudo: &["$everyone"],
            fields: Some(&before),
            ..Default::default()
        });
        lab.rule(Rule { id: "crm_delete_by_author", op: "doc_delete", pseudo: &["$author"], ..Default::default() });
        lab.rule(Rule { id: "crm_undelete_by_author", op: "doc_undelete", pseudo: &["$author"], ..Default::default() });
        lab
    }
    fn rule(&self, r: Rule) {
        self.t.set_rule(admin(), &Rule { db: if r.db.is_empty() { "crm" } else { r.db }, ..r }).unwrap();
    }
    fn db(&self) -> Db<'_> {
        self.t.open_db("crm").unwrap()
    }
    fn contact(&self) -> Document {
        create(&self.db(), self.alice, json!({ "form": "CRMContact", "myeditors": [self.alice_name], "rev": 1 })).unwrap()
    }
    /// What someone sees who gets all of it now.
    fn reader(&self) -> Tenant {
        let r = second_device(&self.t);
        pull(&r.open_db("crm").unwrap(), &self.db());
        r
    }
}
fn new<'a>(who: &'a Identity, values: Value) -> NewDoc<'a> {
    NewDoc { signer: Some(who), values: values.as_object().unwrap().clone(), ..Default::default() }
}
fn create(db: &Db, who: &Identity, values: Value) -> anyhow::Result<Document> {
    db.create_doc(new(who, values))
}
fn set(db: &Db, who: &Identity, id: &str, field: &str, value: Value) -> anyhow::Result<()> {
    let mut doc = db.get(id)?;
    db.edit_with(who, &mut doc, |d| d.set(field, value))
}
fn denied<T>(r: anyhow::Result<T>) -> AccessDenied {
    r.err().expect("must be denied").downcast().expect("AccessDenied")
}
fn field(db: &Db, id: &str, name: &str) -> Value {
    db.get(id).unwrap().get(name).unwrap().unwrap_or(Value::Null)
}
fn newest(db: &Db, id: &str) -> Entry {
    let mut all = db.store().doc_entries(id).unwrap();
    all.sort_by_key(|e| e.meta.receipt_order);
    all.pop().unwrap()
}

// ---- WriteAccessPrecheck.test.ts

// ts: WriteAccessPrecheck › createDocument throws AccessDeniedError when the creator omits themselves from myeditors
// ts: WriteAccessPrecheck › createDocument succeeds when the creator lists themselves (Tier 2 after)
// ts: WriteAccessPrecheck › AccessDeniedError carries the op, dbid, and decision
// ts: WriteAccessPrecheck › bypassAccessControlPrecheck lets an honest call skip the gate (server stays authoritative)
#[test]
fn creating_asks_first() {
    let lab = Lab::crm();
    let db = lab.db();
    let without = || json!({ "form": "CRMContact", "name": "ACME", "myeditors": [] });
    let e = denied(create(&db, lab.alice, without()));
    assert_eq!((e.op.as_str(), e.db.as_str(), e.decision.allowed), ("doc_create", "crm", false));
    assert_eq!(e.to_string(), format!("[ACL] doc_create denied in database \"crm\" [tier1]: {}", e.decision.reason));
    assert_eq!(db.store().all_ids().unwrap().len(), 0, "nothing was stored");
    assert_eq!(lab.contact().get("rev").unwrap(), Some(json!(1)));
    let doc = create(&db.without_precheck(), lab.alice, without()).unwrap();
    // Reading is not fooled by that.
    assert!(db.find(&doc.id).unwrap().is_none());
    // Two entries for a chosen id, and the first one is empty.
    let named = NewDoc { id: Some("acme"), ..new(lab.alice, json!({ "myeditors": [lab.alice_name] })) };
    assert_eq!(denied(db.create_docs(&[named])).op, "doc_create");
}

// ts: WriteAccessPrecheck › changeDoc throws AccessDeniedError for a non-editor and succeeds for an editor
// ts: WriteAccessPrecheck › takes the Tier 2 before-state from the change, not from the mutable document cache
// ts: WriteAccessPrecheck › judges the before-state before the change, so an editor may drop themselves from myeditors
#[test]
fn changing_asks_about_the_state_before() {
    let lab = Lab::crm();
    let (db, mut doc) = (lab.db(), lab.contact());
    let entries = db.store().all_ids().unwrap().len();
    let e = denied(db.edit_with(lab.bob, &mut doc, |d| {
        d.set("rev", 2)?;
        d.set("myeditors", json!([lab.alice_name, "cn=bob/o=testtenant", "*"]))
    }));
    assert_eq!(e.op, "doc_change");
    // The copy in hand is as before, and still good for the next change.
    assert_eq!((doc.get("rev").unwrap(), db.store().all_ids().unwrap().len()), (Some(json!(1)), entries));
    db.edit_with(lab.alice, &mut doc, |d| d.set("rev", 3)).unwrap();
    assert_eq!(field(&db, &doc.id, "rev"), 3);
    // An old copy that says otherwise does not matter.
    let mut old = doc.clone();
    db.edit_with(lab.alice, &mut doc, |d| d.set("myeditors", json!([]))).unwrap();
    assert_eq!(field(&db, &doc.id, "myeditors"), json!([]));
    denied(db.edit_with(lab.alice, &mut old, |d| d.set("rev", 4)));
}

// ts: WriteAccessPrecheck › changeDocs and applyDocumentUpdates check every document before writing any
#[test]
fn changing_many_asks_about_each() {
    let lab = Lab::crm();
    let db = lab.db();
    let mut ids = vec![];
    for n in 0..4 {
        let mut doc = create(&db, lab.alice, json!({ "form": "CRMContact", "myeditors": [lab.alice_name], "rev": 1 })).unwrap();
        // Nobody may change the third one any more.
        if n == 2 {
            db.edit_with(lab.alice, &mut doc, |d| d.set("myeditors", json!([]))).unwrap();
        }
        ids.push(doc.id);
    }
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let revs = || ids.iter().map(|id| field(&db, id, "rev").as_i64().unwrap()).collect::<Vec<_>>();
    let change = |ids: &[&str], part: usize| db.change_all_with(lab.alice, ids, part, |_, d| d.set("rev", 2));

    assert_eq!(denied(change(&ids, 200)).op, "doc_change");
    assert_eq!(revs(), [1, 1, 1, 1]);
    let e = change(&ids, 2).unwrap_err();
    let stopped = e.downcast_ref::<StoppedInPart>().unwrap();
    assert_eq!(stopped.done.changed, ids[..2]);
    assert!(stopped.cause.is::<AccessDenied>());
    assert_eq!(revs(), [2, 2, 1, 1]);
    // An id that comes again is judged by what its first change left.
    denied(db.change_all_with(lab.alice, &[ids[3], ids[3]], 200, |_, d| d.set("myeditors", json!([]))));
    assert_eq!(change(&[ids[0], ids[1], ids[3]], 200).unwrap().changed, [ids[0], ids[1], ids[3]]);
}

// ts: WriteAccessPrecheck › undeleteDocuments checks every document before writing any
#[test]
fn undeleting_many_asks_about_each() {
    let lab = Lab::crm();
    let db = lab.db();
    // Only the author may undelete, and the third one is Bob's.
    let by = |n| if n == 2 { lab.bob } else { lab.alice };
    let bob_name = lab.t.who(&lab.bob.signing_public_pem, HEAD, false).unwrap().username;
    let mut ids = vec![];
    for n in 0..4 {
        ids.push(create(&db, by(n), json!({ "form": "CRMContact", "myeditors": [lab.alice_name, bob_name] })).unwrap().id);
        db.delete_as(by(n), &ids[n]).unwrap();
    }
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let there = || ids.iter().map(|id| db.get(id).is_ok()).collect::<Vec<_>>();
    assert_eq!(denied(db.undelete_all_with(lab.alice, &ids, 200)).op, "doc_undelete");
    assert_eq!(there(), [false; 4]);
    let e = db.undelete_all_with(lab.alice, &ids, 2).unwrap_err();
    assert_eq!(e.downcast_ref::<StoppedInPart>().unwrap().done.changed, ids[..2]);
    assert_eq!(there(), [true, true, false, false]);
}

// ts: WriteAccessPrecheck › deleteDocument is allowed for the creator ($author) and denied for others
// ts: WriteAccessPrecheck › canCreate / canChange / canDelete predict the same verdicts without writing
#[test]
fn deleting_and_asking_only() {
    let lab = Lab::crm();
    let (db, doc) = (lab.db(), lab.contact());
    let rule = |d: Decision| (d.allowed, d.rule);
    let by = |id: &str| (true, Some(id.to_string()));
    assert!(!db.can_create(&new(lab.alice, json!({ "myeditors": [] }))).unwrap().allowed);
    assert_eq!(rule(db.can_create(&new(lab.alice, json!({ "myeditors": [lab.alice_name] }))).unwrap()), by("crm_create_self_editor"));
    let after = json!({ "myeditors": [lab.alice_name], "rev": 9 });
    let (alice, bob) = (Some(lab.alice), Some(lab.bob));
    assert!(!db.can_change(&doc, &after, bob).unwrap().allowed && db.can_change(&doc, &after, alice).unwrap().allowed);
    assert!(!db.can_delete(&doc, bob).unwrap().allowed && !db.can_undelete(&doc, bob).unwrap().allowed);
    assert_eq!(rule(db.can_delete(&doc, alice).unwrap()), by("crm_delete_by_author"));
    assert_eq!(rule(db.can_undelete(&doc, alice).unwrap()), by("crm_undelete_by_author"));
    let open = lab.t.open_db("directory").unwrap().can_delete(&doc, bob).unwrap();
    assert_eq!((open.allowed, open.reason.as_str()), (true, "access control not enforced"));

    assert_eq!(denied(db.delete_as(lab.bob, &doc.id)).op, "doc_delete");
    assert_eq!(denied(db.delete_all(&[&doc.id])).op, "doc_delete");
    db.delete_as(lab.alice, &doc.id).unwrap();
    assert!(why(db.get(&doc.id)).contains("is deleted"));
    assert_eq!(denied(db.undelete_as(lab.bob, &doc.id)).op, "doc_undelete");
    assert!(db.get(&doc.id).is_err());
    db.undelete_as(lab.alice, &doc.id).unwrap();
    assert!(db.get(&doc.id).is_ok());
}

// ---- Tier2Quarantine.test.ts and InboundQuarantineLog.test.ts

// ts: Tier2Quarantine › quarantines a content-rule-violating change on a fresh replica, keeping the document at the last valid state
// ts: Tier2Quarantine › enforces a just-enabled policy on the next local write of an already-used database
#[test]
fn rules_that_come_later() {
    let lab = Lab::new();
    let db = lab.db();
    let doc = create(&db, lab.alice, json!({ "title": "Acme", "myeditors": [lab.alice_name], "v": 1 })).unwrap();
    set(&db, lab.bob, &doc.id, "note", json!("nobody minds")).unwrap();
    lab.t.set_policy(admin(), None, &[]).unwrap();
    lab.t.set_policy(admin(), Some("crm"), &[("denyDocChange", json!(true))]).unwrap();
    denied(set(&db, lab.bob, &doc.id, "v", json!(2)));
    let editors = json!([{ "key": "myeditors", "op": "contains", "value": "${user.username}", "when": "before" }]);
    lab.rule(Rule { id: "crm-editors-may-change", op: "doc_change", pseudo: &["$everyone"], fields: Some(&editors), ..Default::default() });
    set(&db, lab.alice, &doc.id, "v", json!(2)).unwrap();
    set(&db.without_precheck(), lab.bob, &doc.id, "v", json!(99)).unwrap();
    let reader = lab.reader();
    let theirs = reader.open_db("crm").unwrap();
    assert_eq!(field(&theirs, &doc.id, "v"), 2);
    let log = theirs.quarantine_log().unwrap();
    assert!(log.iter().all(|r| r.entry_type == "doc_change" && r.doc_id == doc.id && r.dbid == "crm"));
    assert_eq!(
        log.last().map(|r| (r.reason, r.entry_id.as_str())),
        Some((Reason::Tier1RecheckDenied, newest(&db, &doc.id).meta.id.as_str()))
    );
}

/// Archived contacts must not be changed, but one was.
fn archived() -> (Lab, String) {
    let lab = Lab::new();
    let db = lab.db();
    let doc = create(&db, lab.alice, json!({ "title": "Beta", "status": "open", "v": 1 })).unwrap();
    lab.t.set_policy(admin(), None, &[]).unwrap();
    let archived = json!([{ "key": "status", "op": "equals", "value": "archived", "when": "before" }]);
    let no_edit = Rule { id: "crm-no-edit-archived", op: "doc_change", deny: true, pseudo: &["$everyone"], ..Default::default() };
    lab.rule(Rule { fields: Some(&archived), ..no_edit });
    set(&db, lab.alice, &doc.id, "status", json!("archived")).unwrap();
    assert_eq!(denied(set(&db, lab.alice, &doc.id, "v", json!(2))).decision.rule.as_deref(), Some("crm-no-edit-archived"));
    set(&db.without_precheck(), lab.alice, &doc.id, "v", json!(2)).unwrap();
    (lab, doc.id)
}

// ts: Tier2Quarantine › quarantines a change matched by an explicit Tier 2 deny rule
// ts: InboundQuarantineLog › does not grow when the same document is materialized again
// ts: InboundQuarantineLog › leaves the stored record untouched when the verdict is unchanged
// ts: InboundQuarantineLog › survives a restart through the metadata checkpoint
#[test]
fn log_of_what_is_left_out() {
    let (lab, id) = archived();
    lab.t.register_user(admin(), &people().other.to_public(), None).unwrap();
    let dir = Dir::new("quarantine");
    let open = || Tenant::open(T, admin_pem(), &people().other, PW, bag(), Some(dir.0.clone())).unwrap();
    let first: Vec<Quarantined> = {
        let reader = open();
        copy_directory(&lab.t, &reader);
        let db = reader.open_db("crm").unwrap();
        pull(&db, &lab.db());
        assert_eq!((field(&db, &id, "status"), field(&db, &id, "v")), (json!("archived"), json!(1)));
        let log = db.quarantine_log().unwrap();
        assert_eq!(log.iter().map(|r| (r.reason, r.doc_id.as_str())).collect::<Vec<_>>(), [(Reason::Tier2Denied, id.as_str())]);
        assert_eq!(log[0].detail, "denied by rule crm-no-edit-archived");
        std::thread::sleep(std::time::Duration::from_millis(5));
        // Also from listings and histories, and asking for an earlier state changes nothing.
        db.get(&id).unwrap();
        db.list(&[]).unwrap();
        assert_eq!(db.history(&id).unwrap().count(), 2);
        db.get_at(&id, 1).unwrap();
        assert_eq!(db.quarantine_log().unwrap(), log);
        log
    };
    let again = open();
    let db = again.open_db("crm").unwrap();
    assert_eq!(db.quarantine_log().unwrap(), first);
    assert_eq!(field(&db, &id, "v"), 1);
    assert_eq!(db.quarantine_log().unwrap(), first);
    db.purge(&id).unwrap();
    assert!(db.quarantine_log().unwrap().is_empty());
}

// ts: InboundQuarantineLog › retires a record once the entry becomes acceptable
#[test]
fn acceptable_after_all() {
    let (lab, id) = archived();
    let db = lab.db();
    assert_eq!(field(&db, &id, "v"), 1);
    assert_eq!(db.quarantine_log().unwrap().len(), 1);
    lab.t.delete_rule(admin(), "crm-no-edit-archived").unwrap();
    assert_eq!(field(&db, &id, "v"), 2);
    assert!(db.quarantine_log().unwrap().is_empty());
}

// ---- Tier2FieldOperators.test.ts

// ts: Tier2FieldOperators › lets room approvers decide, lets the author edit all but the decision, and quarantines the rest
// ts: Tier2FieldOperators › a group with the member "*" contains every registered user
#[test]
fn rooms() {
    let lab = Lab::new();
    lab.t.set_policy(admin(), None, &[]).unwrap();
    lab.t.set_policy(admin(), Some("crm"), &[("denyDocChange", json!(true))]).unwrap();
    let approvers = json!([{ "key": "roomId", "op": "memberOfFieldGroup", "value": "roomapprovers-{value}", "when": "before" }]);
    let undecided = json!([{ "key": "status", "op": "unchanged" }]);
    lab.rule(Rule { id: "room-approvers", op: "doc_change", pseudo: &["$everyone"], fields: Some(&approvers), ..Default::default() });
    lab.rule(Rule { id: "booking-author", op: "doc_change", pseudo: &["$author"], fields: Some(&undecided), ..Default::default() });
    lab.t.add_to_group(admin(), "RoomApprovers-R1", &[&lab.alice_name]).unwrap();
    let db = lab.db();
    let doc = create(&db, lab.bob, json!({ "title": "Sprint review", "roomId": "r1", "status": "pending" })).unwrap();
    set(&db, lab.bob, &doc.id, "title", json!("Sprint review + demo")).unwrap();
    denied(set(&db, lab.bob, &doc.id, "status", json!("approved")));
    set(&db, lab.alice, &doc.id, "status", json!("approved")).unwrap();
    set(&db.without_precheck(), lab.bob, &doc.id, "status", json!("rejected")).unwrap();
    let reader = lab.reader();
    let theirs = reader.open_db("crm").unwrap();
    assert_eq!((field(&theirs, &doc.id, "title"), field(&theirs, &doc.id, "status")), (json!("Sprint review + demo"), json!("approved")));
    let log = theirs.quarantine_log().unwrap();
    assert_eq!(log.iter().map(|r| r.entry_type.as_str()).collect::<Vec<_>>(), ["doc_change"]);

    lab.t.add_to_group(admin(), "roomapprovers-r2", &["*"]).unwrap();
    for who in [lab.alice, lab.bob] {
        assert!(lab.t.who(&who.signing_public_pem, HEAD, false).unwrap().groups.contains(&"roomapprovers-r2".into()));
    }
    let can = |room: &str| {
        let doc = create(&db, lab.alice, json!({ "roomId": room, "status": "pending" })).unwrap();
        db.can_change(&doc, &json!({ "roomId": room, "status": "approved" }), Some(lab.bob)).unwrap().allowed
    };
    assert!(can("r2") && !can("r1"));
}

// ---- Tier2QuarantineIncrementalSync.test.ts and CrmWorkedExample.test.ts

// ts: Tier2QuarantineIncrementalSync › quarantines a tampered change that arrives after the replica loaded the document
// ts: Tier2QuarantineIncrementalSync › still applies an allowed change that arrives after the replica loaded the document
// ts: CrmWorkedExample › Scenario C: a tampered Tier 2-violating change is quarantined on a fresh replica
#[test]
fn changes_that_arrive_later() {
    let lab = Lab::crm();
    let (db, doc) = (lab.db(), lab.contact());
    let reader = lab.reader();
    let theirs = reader.open_db("crm").unwrap();
    let mut held = theirs.get(&doc.id).unwrap();
    set(&db, lab.alice, &doc.id, "rev", json!(2)).unwrap();
    pull(&theirs, &db);
    assert_eq!(field(&theirs, &doc.id, "rev"), 2);
    let mut tampered = db.get(&doc.id).unwrap();
    let unchecked = db.without_precheck();
    let grab = |d: &mut mindoodb_core::edit::Draft| {
        d.set("rev", 999)?;
        d.set("myeditors", json!([lab.alice_name, "cn=bob/o=testtenant"]))
    };
    unchecked.edit_with(lab.bob, &mut tampered, grab).unwrap();
    pull(&theirs, &db);
    theirs.refresh(&mut held).unwrap();
    assert_eq!((held.get("rev").unwrap(), held.get("myeditors").unwrap()), (Some(json!(2)), Some(json!([lab.alice_name]))));
    assert_eq!(held.refused.len(), 1);
    assert!(theirs.quarantine_log().unwrap().iter().any(|r| r.doc_id == doc.id && r.entry_type == "doc_change"));
    let fresh = lab.reader();
    assert_eq!(field(&fresh.open_db("crm").unwrap(), &doc.id, "rev"), 2);
}

// ts: CrmWorkedExample › Rule 1: a create is allowed only when the creator lists themselves in myeditors
// ts: CrmWorkedExample › Rule 2: only an existing editor may change (self-insertion in the same change cannot authorize)
// ts: CrmWorkedExample › Rule 4: an HR group member may change a contact regardless of myeditors
#[test]
fn worked_example() {
    let lab = Lab::crm();
    let hr = &people().me.username;
    lab.t.add_to_group(admin(), "hr", &[hr]).unwrap();
    lab.rule(Rule { id: "crm_change_hr", op: "doc_change", groups: &["hr"], ..Default::default() });
    let later = now_ms() + 60_000;
    let ask =
        |op: &str, who: &str, editors: Value| lab.t.was_allowed_at(op, who, "crm", later, Some(&json!({ "myeditors": editors }))).unwrap();
    assert!(ask("doc_create", &lab.alice_name, json!([lab.alice_name])).allowed && !ask("doc_create", &lab.alice_name, json!([])).allowed);
    assert!(ask("doc_change", &lab.alice_name, json!([lab.alice_name])).allowed);
    assert!(!ask("doc_change", "cn=bob/o=testtenant", json!([lab.alice_name])).allowed);
    let by_group = ask("doc_change", hr, json!([lab.alice_name]));
    assert!(by_group.allowed && !by_group.by_fields);
    // And so it is for real.
    let doc = lab.contact();
    lab.db().change(&mut lab.db().get(&doc.id).unwrap(), &[("rev", json!(5))]).unwrap();
    assert_eq!(field(&lab.db(), &doc.id, "rev"), 5);
}

// ---- QuarantineCascade.test.ts

/// a, b on a (forbidden), c on b, d on c, e on a; as entry ids.
fn branches() -> (Lab, String, Vec<String>) {
    let lab = Lab::crm();
    let (db, unchecked) = (lab.db(), lab.db().without_precheck());
    let mut doc = lab.contact();
    let base = doc.heads();
    let mut ids = vec![newest(&db, &doc.id).meta.id];
    unchecked.edit_with(lab.bob, &mut doc, |d| d.set("b", 1)).unwrap();
    ids.push(newest(&db, &doc.id).meta.id);
    // Reading would leave b out, but Bob's own program does not.
    let ring = bag().ring(T);
    let mut lax = Document::load(&db.store(), &ring, &doc.id, None).unwrap();
    for field in ["c", "d"] {
        let e = lax.change(&ring, lab.alice, &[(field, json!(1))]).unwrap();
        ids.push(e.meta.id.clone());
        db.store().put(&[e]).unwrap();
    }
    let update: DocumentUpdate =
        serde_json::from_value(json!({ "json": { "set": [{ "path": ["e"], "value": 1 }], "baseHeads": base } })).unwrap();
    let e = lax.update(&ring, lab.alice, update).unwrap();
    ids.push(e.meta.id.clone());
    db.store().put(&[e]).unwrap();
    (lab, doc.id, ids)
}

// ts: QuarantineCascade › accepts everything when no entry is rejected
// ts: QuarantineCascade › cascades quarantine to transitive dependents
// ts: QuarantineCascade › keeps the accepted set causally closed
// ts: QuarantineCascade › is deterministic regardless of input order (replica convergence)
// ts: QuarantineCascade › sortForEvaluation orders by trusted time then id
// ts: QuarantineCascade › preserves the verdict's audit record for direct violations
#[test]
fn what_builds_on_it_is_out_too() {
    let (lab, id, ids) = branches();
    let [a, b, c, d, e] = &ids[..] else { panic!() };
    let db = lab.db();
    let doc = db.get(&id).unwrap();
    let has = |doc: &Document| ["b", "c", "d", "e"].map(|f| doc.get(f).unwrap().is_some());
    assert_eq!(has(&doc), [false, false, false, true]);
    let log = db.quarantine_log().unwrap();
    let b = b.as_str();
    let find = |id: &str| log.iter().find(|r| r.entry_id == id).map(|r| (r.reason, r.caused_by_entry_id.as_deref()));
    assert_eq!(log.len(), 3);
    assert_eq!((find(a), find(e)), (None, None));
    assert_eq!(find(b), Some((Reason::Tier1RecheckDenied, None)));
    assert_eq!((find(c), find(d)), (Some((Reason::CascadeDependent, Some(b))), Some((Reason::CascadeDependent, Some(b)))));
    let counted: Vec<_> = db.history(&id).unwrap().map(|r| r.unwrap().entry).collect();
    assert!(counted.iter().all(|m| m.dependency_ids.iter().all(|d| counted.iter().any(|m| m.id == *d))));
    // Whatever order the entries came in.
    let all = db.store().doc_entries(&id).unwrap();
    for turn in 0..all.len() {
        let other = second_device(&lab.t);
        let theirs = other.open_db("crm").unwrap();
        for e in all.iter().cycle().skip(turn).take(all.len()) {
            theirs.store().put(std::slice::from_ref(e)).unwrap();
        }
        assert_eq!(theirs.get(&id).unwrap().heads(), db.get(&id).unwrap().heads());
        let same = |l: &[Quarantined]| l.iter().map(|r| (r.entry_id.clone(), r.reason, r.caused_by_entry_id.clone())).collect::<Vec<_>>();
        assert_eq!(same(&theirs.quarantine_log().unwrap()), same(&log));
    }
    // Without the policy nothing is wrong with them.
    lab.t.set_policy(admin(), None, &[("disableAllAccessChecksAndPolicies", json!(true))]).unwrap();
    assert_eq!(has(&db.get(&id).unwrap()), [true; 4]);
    assert!(db.quarantine_log().unwrap().is_empty());
}

// ---- MaterializationGuard.test.ts

// ts: MaterializationGuard › accepts identical head sets regardless of order
// ts: MaterializationGuard › rejects when the decoded snapshot has an extra head
// ts: MaterializationGuard › rejects when the decoded snapshot is missing a declared head
// ts: MaterializationGuard › rejects when a head differs (smuggled content)
// ts: MaterializationGuard › treats undefined declared heads as empty
// ts: MaterializationGuard › rejects malformed declared heads with duplicates
#[test]
fn snapshots_hold_what_they_declare() {
    let (lab, id, _) = branches();
    let ring = bag().ring(T);
    let db = lab.db().with_snapshots(Snapshots { min_changes: 1, cooldown_ms: 0 });
    lab.rule(Rule { id: "snapshots", op: "doc_snapshot", pseudo: &["$everyone"], ..Default::default() });
    // A snapshot without a receipt counts from when it was made, so its author must have been here then.
    lab.t.trust_witness(admin(), &Witness::from_seed(&[7; 32]).unwrap().public_pem, None).unwrap();
    stamp(&lab.t, "directory", 1);
    let theirs = |entries: &[Entry]| {
        let other = second_device(&lab.t);
        let db = other.open_db("crm").unwrap();
        db.store().put(entries).unwrap();
        let doc = db.get(&id).unwrap();
        (doc.snapshot.is_some(), doc.get("b").unwrap().is_some(), doc.get("e").unwrap().is_some())
    };
    // A good one, with two heads.
    let mut doc = db.get(&id).unwrap();
    db.edit_with(lab.alice, &mut doc, |d| d.set("rev", 2)).unwrap();
    let all = db.store().doc_entries(&id).unwrap();
    let good = all.iter().find(|e| e.meta.entry_type == "doc_snapshot").expect("snapshot").clone();
    assert_eq!(theirs(&all), (true, false, true));
    let with_heads = |heads: Option<Value>| {
        let mut e = good.clone();
        match heads {
            Some(h) => _ = e.meta.extra.insert("snapshotHeadHashes".into(), h),
            None => _ = e.meta.extra.remove("snapshotHeadHashes"),
        }
        e.sign(lab.alice).unwrap();
        let rest = all.iter().filter(|e| e.meta.id != good.meta.id).cloned();
        theirs(&rest.chain([e]).collect::<Vec<_>>())
    };
    let declared: Vec<Value> = good.meta.extra["snapshotHeadHashes"].as_array().unwrap().clone();
    let (extra, twice) = ([declared.clone(), vec![json!("ab")]].concat(), [declared.clone(), declared.clone()].concat());
    assert_eq!(with_heads(Some(json!(declared.iter().rev().collect::<Vec<_>>()))), (true, false, true));
    for bad in [Some(json!(extra)), Some(json!(twice)), Some(json!([])), Some(json!(["ab"])), None] {
        assert_eq!(with_heads(bad), (false, false, true));
    }
    // One that declares its heads, but holds the forbidden change as well.
    let mut lax = Document::load(&db.store(), &ring, &id, None).unwrap();
    assert!(lax.get("b").unwrap().is_some());
    let mut smuggled = good.clone();
    smuggled.data = ring.encrypt("default", &lax.am.save()).unwrap();
    smuggled.meta.content_hash = sha256_hex(&smuggled.data);
    smuggled.meta.extra.insert("snapshotHeadHashes".into(), json!(lax.heads()));
    smuggled.sign(lab.alice).unwrap();
    let rest = all.iter().filter(|e| e.meta.id != good.meta.id).cloned();
    assert_eq!(theirs(&rest.chain([smuggled]).collect::<Vec<_>>()), (false, false, true));
}

// ts: MaterializationGuard › derives doc_create for a genesis change
// ts: MaterializationGuard › derives doc_delete on a not-deleted -> deleted transition
// ts: MaterializationGuard › derives doc_undelete on a deleted -> not-deleted transition
// ts: MaterializationGuard › derives doc_change for an ordinary mutation
// ts: MaterializationGuard › genesis takes precedence over lifecycle flags
// ts: MaterializationGuard › matches equal types
// ts: MaterializationGuard › rejects a delete relabeled as a change (the motivating attack)
// ts: MaterializationGuard › rejects a change relabeled as create
#[test]
fn types_say_what_an_entry_does() {
    // The type is signed, and it alone says that a document is deleted. So there is
    // nothing to compare it with but its place in the document.
    let lab = Lab::crm();
    let (db, mut doc) = (lab.db(), lab.contact());
    let id = doc.id.clone();
    let kind = || newest(&db, &id).meta.entry_type;
    assert_eq!(kind(), "doc_create");
    db.delete_as(lab.alice, &id).unwrap();
    assert_eq!(kind(), "doc_delete");
    let mut relabeled = newest(&db, &id);
    relabeled.meta.entry_type = "doc_change".into();
    assert!(relabeled.verify().is_err());
    db.undelete_as(lab.alice, &id).unwrap();
    assert_eq!(kind(), "doc_undelete");
    db.edit_with(lab.alice, &mut doc, |d| d.set("rev", 2)).unwrap();
    assert_eq!(kind(), "doc_change");
    // Someone who may not change it, but create: signed again as a second creation.
    let unchecked = db.without_precheck();
    unchecked.edit_with(lab.bob, &mut doc, |d| d.set("rev", 3)).unwrap();
    let mut second = newest(&db, &id);
    second.meta.entry_type = "doc_create".into();
    second.sign(lab.bob).unwrap();
    let other = second_device(&lab.t);
    let theirs = other.open_db("crm").unwrap();
    let mut all = db.store().doc_entries(&id).unwrap();
    all.retain(|e| e.meta.id != second.meta.id);
    theirs.store().put(&[all, vec![second.clone()]].concat()).unwrap();
    assert_eq!(field(&theirs, &id, "rev"), 2);
    assert_eq!(theirs.get(&id).unwrap().refused, [(second.meta.id, Reason::OpTypeMismatch)]);
}

/// Not in TypeScript: an entry whose id names a change it does not hold.
#[test]
fn content_that_is_not_what_the_id_names() {
    let lab = Lab::crm();
    let (db, mut doc) = (lab.db(), lab.contact());
    db.edit_with(lab.alice, &mut doc, |d| d.set("rev", 2)).unwrap();
    let mut honest = newest(&db, &doc.id);
    let ring = bag().ring(T);
    let mut lax = db.get(&doc.id).unwrap();
    let other = lax.change(&ring, lab.alice, &[("rev", json!(3))]).unwrap();
    let hash = honest.meta.id.rsplit_once('_').unwrap().1.to_string();
    honest.meta.id = honest.meta.id.replace(&hash, &"ab".repeat(hash.len() / 2));
    honest.data = other.data;
    honest.meta.content_hash = other.meta.content_hash;
    honest.sign(lab.alice).unwrap();
    db.store().put(&[honest.clone()]).unwrap();
    let doc = db.get(&doc.id).unwrap();
    assert_eq!((doc.get("rev").unwrap(), doc.refused.clone()), (Some(json!(2)), vec![(honest.meta.id, Reason::OpTypeMismatch)]));
}

/// Not in TypeScript: the policy can name the key for new documents.
#[test]
fn key_for_new_documents() {
    let lab = Lab::new();
    lab.t.keys().set(T, "crmkey", vec![5; 32], None).unwrap();
    let (db, main) = (lab.db(), lab.t.open_db("main").unwrap());
    let new = |db: &Db| db.create(None, &[]).unwrap().key_id().to_string();
    assert_eq!(new(&db), "default");
    lab.t.set_policy(admin(), None, &[]).unwrap();
    lab.t.set_policy(admin(), Some("crm"), &[("defaultCreateKeyId", json!("crmkey"))]).unwrap();
    assert_eq!((new(&db), new(&main)), ("crmkey".into(), "default".into()));
    let chosen = db.create_doc(NewDoc { key_id: Some("default"), ..Default::default() }).unwrap();
    assert_eq!(chosen.key_id(), "default");
}

// ---- AuthorGrantLevel.test.ts

/// Only authors may change and delete. Bob's keys are Alice's second device.
fn authors() -> (Lab, Identity) {
    let lab = Lab::new();
    let (admin, bob) = (admin(), lab.t.user_of_device(&lab.bob.signing_public_pem).unwrap().unwrap());
    lab.t.revoke_user(admin, &bob, None).unwrap();
    let phone = mindoodb_core::user::PrivateUserId { username: lab.alice_name.clone(), ..crew::identity(1) };
    lab.t.register_user(admin, &phone.to_public(), Some("laptop")).unwrap();
    lab.t.register_user(admin, &people().other.to_public(), None).unwrap();
    let deny = ["denyDocCreate", "denyDocChange", "denyDocDelete", "denyDocUndelete"].map(|k| (k, json!(true)));
    lab.t.set_policy(admin, None, &[]).unwrap();
    lab.t.set_policy(admin, Some("crm"), &deny).unwrap();
    lab.rule(Rule { id: "create_everyone", op: "doc_create", pseudo: &["$everyone"], ..Default::default() });
    lab.rule(Rule { id: "change_author", op: "doc_change", pseudo: &["$author"], ..Default::default() });
    lab.rule(Rule { id: "delete_author", op: "doc_delete", pseudo: &["$author"], ..Default::default() });
    (lab, people().other.unlock(PW).unwrap())
}

// ts: AuthorGrantLevel › lets a second device of the creator change and delete the document
// ts: AuthorGrantLevel › denies a foreign user even when $author is the only allow rule
#[test]
fn all_devices_of_the_author() {
    let (lab, foreign) = authors();
    let (db, laptop) = (lab.db(), lab.bob);
    let doc = create(&db, lab.alice, json!({ "v": 1 })).unwrap();
    assert_eq!(denied(set(&db, &foreign, &doc.id, "v", json!(99))).op, "doc_change");
    set(&db, laptop, &doc.id, "v", json!(2)).unwrap();
    assert_eq!(field(&db, &doc.id, "v"), 2);
    db.delete_as(laptop, &doc.id).unwrap();
    assert!(db.get(&doc.id).is_err());
}

// ts: AuthorGrantLevel › denies a device that was revoked before the change, even if it created the document
// ts: AuthorGrantLevel › keeps authorship after the creating device is retired
#[test]
fn a_retired_device_leaves_the_author() {
    let (lab, _) = authors();
    let (db, laptop) = (lab.db(), lab.bob);
    lab.t.trust_witness(admin(), &Witness::from_seed(&[7; 32]).unwrap().public_pem, None).unwrap();
    stamp(&lab.t, "directory", 1000);
    let doc = create(&db, laptop, json!({ "v": 1 })).unwrap();
    stamp(&lab.t, "crm", 2000);
    lab.t.revoke_user(admin(), &lab.alice_name, Some(&[&laptop.signing_public_pem])).unwrap();
    assert_eq!(denied(set(&db, laptop, &doc.id, "v", json!(2))).op, "doc_change");
    set(&db, lab.alice, &doc.id, "v", json!(3)).unwrap();
    assert_eq!(field(&db, &doc.id, "v"), 3);
}

// ts: AuthorGrantLevel › keeps a change that was allowed at the time even after the signing device is later revoked
#[test]
fn what_a_retired_device_wrote_stays() {
    let (lab, _) = authors();
    let (db, laptop) = (lab.db(), lab.bob);
    lab.t.trust_witness(admin(), &Witness::from_seed(&[7; 32]).unwrap().public_pem, None).unwrap();
    stamp(&lab.t, "directory", 1000);
    let doc = create(&db, lab.alice, json!({ "v": 1 })).unwrap();
    set(&db, laptop, &doc.id, "v", json!(2)).unwrap();
    stamp(&lab.t, "crm", 2000);
    lab.t.revoke_user(admin(), &lab.alice_name, Some(&[&laptop.signing_public_pem])).unwrap();
    stamp(&lab.t, "directory", 3000);
    assert_eq!(field(&lab.reader().open_db("crm").unwrap(), &doc.id, "v"), 2);
}

// ts: Tier2Quarantine › does not accept a time before the revocation without a witness signature
#[test]
fn a_time_nobody_vouches_for() {
    let lab = Lab::new();
    lab.t.set_policy(admin(), None, &[("disableAllAccessChecksAndPolicies", json!(false))]).unwrap();
    let db = lab.db();
    let [hers, his] = [lab.alice, lab.bob].map(|who| create(&db, who, json!({ "title": "mine" })).unwrap().id);
    std::thread::sleep(std::time::Duration::from_millis(20));
    let while_granted = mindoodb_core::now_ms();
    std::thread::sleep(std::time::Duration::from_millis(20));
    lab.t.revoke_user(admin(), &lab.alice_name, None).unwrap();
    let reader = second_device(&lab.t);
    let theirs = reader.open_db("crm").unwrap();
    let mut entries = {
        let s = db.store();
        s.get(&s.all_ids().unwrap()).unwrap()
    };
    entries.iter_mut().filter(|e| e.meta.doc_id == hers).for_each(|e| e.meta.received_at = Some(while_granted));
    theirs.store().put(&entries).unwrap();
    assert_eq!(field(&theirs, &his, "title"), "mine");
    assert!(theirs.get(&hers).is_err());
    let log = theirs.quarantine_log().unwrap();
    let found = log.iter().find(|r| r.doc_id == hers).unwrap();
    assert_eq!(found.reason, Reason::InvalidWitnessReceipt);
}
