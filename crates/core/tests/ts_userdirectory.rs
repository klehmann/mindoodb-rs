//! Ported from UserDirectoryInvariant, UserDirectoryInvariantComposition and
//! PeerIngestBuiltinInvariant.
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::Document;
use mindoodb_core::guard::AccessDenied;
use mindoodb_core::keys::PUBLIC_INFOS_KEY;
use mindoodb_core::rights::Rule;
use mindoodb_core::trust::Reason;
use mindoodb_core::{Entry, Identity, Tenant};
use serde_json::{json, Value};
use std::rc::Rc;

mod common;
#[path = "common/crew.rs"]
mod crew;
use common::*;
use crew::*;

fn admin() -> &'static Identity {
    &people().admin_key
}
fn key(t: &Tenant) -> Identity {
    t.private_user(PW).unwrap().unlock(PW).unwrap()
}
fn hash(t: &Tenant, of: &str) -> Value {
    t.grants(of).unwrap()[0].1["username_hash"].clone()
}
fn ud(t: &Tenant) -> Db<'_> {
    t.open_db(UD).unwrap()
}
fn create(t: &Tenant, signer: Option<&Identity>, hash: &Value, marker: &str) -> anyhow::Result<Document> {
    let values = json!({ "username_hash": hash, "marker": marker }).as_object().unwrap().clone();
    ud(t).create_doc(NewDoc { key_id: Some(PUBLIC_INFOS_KEY), signer, values, ..Default::default() })
}
fn mark(t: &Tenant, signer: Option<&Identity>, id: &str, marker: &str) -> anyhow::Result<()> {
    let (db, me) = (ud(t), key(t));
    let mut doc = db.get(id)?;
    db.edit_with(signer.unwrap_or(&me), &mut doc, |d| d.set("marker", marker))
}
fn marker(t: &Tenant, id: &str) -> Value {
    ud(t).get(id).unwrap().get("marker").unwrap().unwrap()
}
/// Alice with two devices, and Bob.
fn three() -> (Fixture, Rc<Tenant>, Rc<Tenant>, Rc<Tenant>, Value) {
    let mut f = Fixture::new();
    let alice = f.person("alice", "desktop");
    let laptop = f.device(&alice, "laptop");
    let bob = f.person("bob", "desk");
    f.host.register_user(admin(), &people().admin.to_public(), None).unwrap();
    f.sync("directory");
    let hash = hash(&alice, &alice.user().username);
    (f, alice, laptop, bob, hash)
}

// ts: UserDirectoryInvariant › lets Alice change her document from a second device and denies Bob
// ts: UserDirectoryInvariant › does not let the admin change a userkey document
// ts: UserDirectoryInvariant › lets everyone read userdirectory documents
// ts: UserDirectoryInvariantComposition › behaves the same without any ACL configuration
#[test]
fn only_the_person_changes_it() {
    let (f, alice, laptop, bob, hash) = three();
    let id = create(&alice, None, &hash, "original").unwrap().id;
    f.sync(UD);
    assert_eq!(marker(&bob, &id), "original");
    mark(&laptop, None, &id, "from-device-2").unwrap();
    assert_eq!(marker(&laptop, &id), "from-device-2");
    assert!(why(mark(&bob, None, &id, "hijacked")).starts_with("userdirectory: only the owning person can change"));
    assert!(why(mark(&alice, Some(admin()), &id, "x")).starts_with("userdirectory: the admin cannot change"));
}

// ts: UserDirectoryInvariant › lets the admin change their own userdirectory document and keeps it after reload
#[test]
fn document_of_the_administrator() {
    let (f, alice, _, bob, _) = three();
    let own = hash(&alice, &people().admin.username);
    let id = create(&alice, Some(admin()), &own, "original").unwrap().id;
    mark(&alice, Some(admin()), &id, "wrapped").unwrap();
    f.sync(UD);
    assert_eq!((marker(&alice, &id), marker(&bob, &id)), (json!("wrapped"), json!("wrapped")));
}

// ts: UserDirectoryInvariant › lets only the admin delete
// ts: UserDirectoryInvariant › lets the admin create for Alice and Alice create for herself, but not for Bob
// ts: UserDirectoryInvariant › holds on a fresh tenant with the ACL master switch on
#[test]
fn creating_and_deleting() {
    let (_f, alice, _, bob, alice_hash) = three();
    let id = create(&alice, None, &alice_hash, "self").unwrap().id;
    let e = why(ud(&alice).delete(&id));
    assert!(e.starts_with("userdirectory: only the admin can delete"));
    assert_eq!(why(ud(&alice).delete_all(&[&id])), e);
    ud(&alice).delete_as(admin(), &id).unwrap();
    assert!(ud(&alice).find(&id).unwrap().is_none());
    ud(&alice).undelete(&id).unwrap();
    assert_eq!(marker(&alice, &id), "self");

    assert!(create(&alice, Some(admin()), &alice_hash, "admin").is_ok());
    let bob_hash = hash(&alice, &bob.user().username);
    let e = why(create(&alice, None, &bob_hash, "spoof"));
    assert_eq!(e, "userdirectory: create requires the admin or a matching username_hash");
    assert!(!alice.directory().unwrap().is_enforced());
}

// ts: UserDirectoryInvariant › silently drops an injected admin-signed change on load
#[test]
fn injected_change_of_the_administrator() {
    let (f, alice, _, bob, hash) = three();
    let mut doc = create(&alice, None, &hash, "original").unwrap();
    let e = doc.change(&bag().ring(T), admin(), &[("marker", json!("injected"))]).unwrap();
    ud(&alice).store().put(std::slice::from_ref(&e)).unwrap();
    f.sync(UD);
    let seen = ud(&bob).get(&doc.id).unwrap();
    assert_eq!(seen.get("marker").unwrap(), Some(json!("original")));
    assert_eq!(seen.refused, [(e.meta.id, Reason::Forbidden)]);
}

// ts: UserDirectoryInvariantComposition › does not let an $everyone allow rule on doc_change weaken the invariant
// ts: UserDirectoryInvariantComposition › lets an extra deny policy tighten create further
#[test]
fn rules_only_make_it_stricter() {
    let (f, alice, _, bob, hash) = three();
    f.host.set_policy(admin(), None, &[]).unwrap();
    f.host
        .set_rule(admin(), &Rule { id: "ud_change_everyone", op: "doc_change", db: UD, pseudo: &["$everyone"], ..Default::default() })
        .unwrap();
    f.sync("directory");
    let id = create(&alice, None, &hash, "owned").unwrap().id;
    f.sync(UD);
    assert!(why(mark(&bob, None, &id, "hijacked")).starts_with("userdirectory: only the owning person can change"));
    f.host.set_policy(admin(), Some(UD), &[("denyDocCreate", json!(true))]).unwrap();
    f.sync("directory");
    let e = create(&alice, None, &hash, "more").err().unwrap();
    assert_eq!(e.downcast_ref::<AccessDenied>().map(|e| (e.op.as_str(), e.db.as_str())), Some(("doc_create", UD)));
}

// ---- PeerIngestBuiltinInvariant.test.ts

/// Entries of `doc` are correctly signed by `who`, so only the rules can refuse them.
fn signed(t: &Tenant, who: &Identity, id: &str, kind: &str) -> Entry {
    let mut doc = ud(t).get(id).unwrap();
    let mut e = doc.change(&bag().ring(T), who, &[("marker", json!("x"))]).unwrap();
    e.meta.entry_type = kind.into();
    e.sign(who).unwrap();
    e
}

// ts: PeerIngestBuiltinInvariant › refuses a member's change to another person's userkey document
// ts: PeerIngestBuiltinInvariant › admits the owner's own change
// ts: PeerIngestBuiltinInvariant › admits a person's real userkey document, create included
// ts: PeerIngestBuiltinInvariant › refuses a change whose owner cannot be resolved
// ts: PeerIngestBuiltinInvariant › refuses a non-admin delete and a non-admin write to directory
#[test]
fn entries_from_another_device() {
    let (mut f, all) = crew(&["alice", "bob"]);
    let (alice, bob) = (&all[0], &all[1]);
    let hers = alice.user_key_doc(&alice.user().username).unwrap().unwrap().doc.id;
    let real = ud(bob).store().doc_entries(&hers).unwrap();
    let refused = |t: &Tenant, e: &Entry, batch: &[Entry]| ud(t).refuses_from_peer(e, batch).unwrap().is_some();
    let by_bob = signed(alice, &key(bob), &hers, "doc_change");
    assert!(refused(alice, &by_bob, &[]));
    let by_alice = signed(bob, &key(alice), &hers, "doc_change");
    assert!(!refused(bob, &by_alice, &[]));
    // Only what comes with it says that it is hers.
    let carol = f.person("carol", "laptop");
    f.sync("directory");
    assert!(real.len() > 1 && real.iter().all(|e| !refused(&carol, e, &real)));
    assert!(refused(&carol, &by_bob, &real) && refused(&carol, &by_alice, &[]));
    // A claim about a document that is here counts for nothing.
    let fields = [("username_hash", hash(alice, &bob.user().username))];
    let (_, claim) = Document::create_as(&hers, PUBLIC_INFOS_KEY, &bag().ring(T), &key(bob), &fields).unwrap();
    assert!(refused(alice, &by_bob, &[claim]));

    assert!(refused(bob, &signed(alice, &key(alice), &hers, "doc_delete"), &real));
    assert!(!refused(bob, &signed(alice, admin(), &hers, "doc_delete"), &real));
    let directory = bob.open_db("directory").unwrap();
    assert!(directory.refuses_from_peer(&by_bob, &[]).unwrap().unwrap().starts_with("Admin-only"));
    assert!(bob.open_db("main").unwrap().refuses_from_peer(&by_bob, &[]).unwrap().is_none());
}
