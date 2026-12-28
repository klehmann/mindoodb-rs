//! The key that all devices of a person share: `UserKey*.test.ts` and
//! `KeyDistributionUserKeyTargets.test.ts` of the TypeScript repo.
mod common;
#[path = "common/crew.rs"]
mod crew;
use common::*;
use crew::*;
use mindoodb_core::crypto::{fingerprint, seal_for, unlock_key};
use mindoodb_core::db::NewDoc;
use mindoodb_core::distribution::Share;
use mindoodb_core::doc::Document;
use mindoodb_core::keys::{DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::people::{Device, UserChange};
use mindoodb_core::person::{doc_id, self_signed_generation, Blocked, DeviceStatus, Published, State};
use mindoodb_core::{clock, path, Tenant};
use serde_json::{json, Value};
use std::rc::Rc;

fn own(t: &Tenant) -> Published {
    t.own_user_key().unwrap().expect("a user key document")
}
fn print(t: &Tenant) -> String {
    fingerprint(&t.user().user_encryption_public_key)
}
fn current(t: &Tenant) -> u64 {
    own(t).keys.current().unwrap().0
}
fn seen_by_host(f: &Fixture, t: &Tenant) -> Option<String> {
    f.host.published_user_key(&t.user().username).unwrap().map(|k| k.public_key)
}
fn wait_for<'a>(rows: &'a [mindoodb_core::person::DeviceRow], label: &str) -> Option<&'a str> {
    rows.iter().find(|r| r.label.as_deref() == Some(label)).map(|r| r.fingerprint.as_str())
}
fn pending(t: &Tenant, label: &str) -> Option<String> {
    wait_for(&t.pending_user_key_devices().unwrap(), label).map(String::from)
}
fn labels(t: &Tenant) -> Vec<(String, DeviceStatus)> {
    t.user_key_devices().unwrap().into_iter().map(|r| (r.label.unwrap_or_default(), r.status)).collect()
}
fn ids(t: &Tenant) -> Vec<String> {
    t.open_db(UD).unwrap().doc_ids(&["userkey"]).unwrap()
}
/// Something encrypted for the key a person has now opens on this device.
fn opens(t: &Tenant, public_key: &str) -> bool {
    t.open_as_person(&seal_for(public_key, b"hello").unwrap()).is_ok_and(|m| m == b"hello")
}

// ---- UserKeyDocumentId.test.ts

// ts: UserKeyDocumentId › keeps MongoDB hex object ids unchanged after the prefix
// ts: UserKeyDocumentId › encodes legacy mixed-case grant ids into a valid custom document id
#[test]
fn id_of_the_document() {
    assert_eq!(doc_id("6a7f94427e7ab481905bf533"), "userkey_6a7f94427e7ab481905bf533");
    let id = doc_id("033p0Fh2PNGwn0yTqWp7UE");
    assert_eq!(id, "userkey_033p0_46h2_50_4e_47wn0y_54q_57p7_55_45");
    let t = tenant();
    let db = t.open_db(UD).unwrap();
    let new = |id| NewDoc { id: Some(id), signer: Some(&people().admin_key), ..Default::default() };
    assert!(db.create_doc(new(&id)).is_ok());
    assert!(why(db.create_doc(new("userkey_033p0Fh2PNGwn0yTqWp7UE"))).contains("invalid document id"));
}

// ---- UserKeyGenerationSignature.test.ts

/// Alice, and a device that an administrator put on her grant. She never approved it.
fn planted() -> (Fixture, Rc<Tenant>, Rc<Tenant>) {
    let mut f = Fixture::new();
    let alice = f.enrolled("alice", "laptop");
    let planted = f.device(&alice, "planted");
    f.sync_all();
    (f, alice, planted)
}
/// It writes a next generation that only it can open.
fn plant(f: &mut Fixture, by: &Tenant, signed: bool) -> (String, u64) {
    let foreign = f.with_keys("").user_key_pair.unwrap();
    let db = by.open_db(UD).unwrap();
    let mut p = own(by);
    let epoch = p.raw.current().unwrap().0 + 1;
    let mut g =
        json!({ "publicKey": foreign.public_key, "fingerprint": fingerprint(&foreign.public_key), "createdAt": 1, "deviceWraps": {} });
    if signed {
        let private = unlock_key(&foreign.private_key, PW, "userkey").unwrap();
        g = self_signed_generation(&foreign.public_key, &private, &p.raw.username_hash, epoch).unwrap();
    }
    let mut all = p.doc.get("userKeys").unwrap().unwrap();
    all[epoch.to_string()] = g;
    db.change(&mut p.doc, &[("userKeys", all)]).unwrap();
    f.sync(UD);
    (foreign.public_key, epoch)
}

// ts: UserKeyGenerationSignature › gives the first generation a signing key and gives Alice a self-grant key
#[test]
fn first_generation_is_signed() {
    let (_, alice, _) = planted();
    let p = own(&alice);
    let g = &p.keys.generations[&1];
    assert!(g.signing_key().unwrap().contains("BEGIN PUBLIC KEY"));
    assert_eq!(g.signatures(), 2);
    assert!(g.wraps().next().unwrap().1["wrappedSelfGrantKey"].is_string());
    let saved = alice.private_user(PW).unwrap().device_self_grant_key_pair.unwrap().public_key;
    assert_eq!(alice.device_self_grant_key().unwrap(), Some(saved));
}

// ts: UserKeyGenerationSignature › still lets an unsigned generation count when no cutoff applies (backward compatible)
#[test]
fn unsigned_generation_without_a_cutoff() {
    let (mut f, alice, bad) = planted();
    let (key, _) = plant(&mut f, &bad, false);
    assert_eq!(seen_by_host(&f, &alice), Some(key));
}

// ts: UserKeyGenerationSignature › ignores an unsigned generation from a device that never held the User-Key once the tenant requires signatures
// ts: UserKeyGenerationSignature › ignores a planted generation signed with the planted device's own key
#[test]
fn planted_generations_do_not_count() {
    let (mut f, alice, bad) = planted();
    let (since, new) = f.host.require_signed_user_keys(&people().admin_key).unwrap();
    assert!(new);
    assert_eq!(f.host.require_signed_user_keys(&people().admin_key).unwrap(), (since, false));
    assert!(!f.host.directory().unwrap().is_enforced(), "must not switch access control on");
    f.sync("directory");
    let before = seen_by_host(&f, &alice);
    for signed in [false, true] {
        let (_, epoch) = plant(&mut f, &bad, signed);
        assert_eq!(seen_by_host(&f, &alice), before);
        let p = own(&alice);
        assert!(p.refused.contains(&epoch));
        assert_eq!(p.keys.current().unwrap().0, 1);
    }
}

// ts: UserKeyGenerationSignature › closes the gap per person once the admin grants device self-grant, and Alice can still rotate
#[test]
fn self_grant_requires_signatures_and_alice_still_rotates() {
    let (mut f, alice, bad) = planted();
    let key = alice.device_self_grant_key().unwrap().unwrap();
    f.host.set_device_self_grant(&people().admin_key, &alice.user().username, Some(&key)).unwrap();
    f.sync("directory");
    assert_eq!(f.host.device_self_grant(&alice.user().username).unwrap().unwrap().signing_public_key, key);
    let before = seen_by_host(&f, &alice);
    plant(&mut f, &bad, false);
    assert_eq!(seen_by_host(&f, &alice), before);

    alice.rotate_user_key().unwrap();
    f.sync(UD);
    let p = own(&alice);
    let (epoch, g) = p.keys.current().unwrap();
    assert_eq!(epoch, 3, "above the planted one");
    assert!(g.signatures() >= 2);
    assert_eq!(seen_by_host(&f, &alice).as_deref(), Some(g.public_key()));
    assert_eq!(alice.local_user_key().as_deref(), Some(g.public_key()));

    // Ending the permission is recorded with its time.
    f.host.set_device_self_grant(&people().admin_key, &alice.user().username, None).unwrap();
    let ended = f.host.device_self_grant(&alice.user().username).unwrap().unwrap();
    assert!(ended.signing_public_key == key && ended.revoked_at.unwrap() >= ended.granted_at);
}

// ts: UserKeyGenerationSignature › falls back to the earlier value when a grant device overwrites a generation in place
#[test]
fn overwritten_generation_falls_back() {
    let (mut f, alice, bad) = planted();
    f.host.require_signed_user_keys(&people().admin_key).unwrap();
    f.sync("directory");
    let before = seen_by_host(&f, &alice);
    let foreign = f.with_keys("").user_key_pair.unwrap().public_key;
    let mut p = own(&bad);
    let mut all = p.doc.get("userKeys").unwrap().unwrap();
    all["1"]["publicKey"] = json!(foreign);
    all["1"]["signingPublicKey"] = json!(alice.device_self_grant_key().unwrap());
    all["1"]["signatures"] = json!([]);
    bad.open_db(UD).unwrap().change(&mut p.doc, &[("userKeys", all)]).unwrap();
    f.sync(UD);
    let seen = f.host.user_key_doc(&alice.user().username).unwrap().unwrap();
    assert_eq!(seen.raw.generations[&1].public_key(), foreign);
    assert_eq!(seen_by_host(&f, &alice), before);
    // The next change of the owner's device does not lose the key either.
    settle(&alice);
    assert_eq!(own(&alice).keys.current().unwrap().1.public_key(), before.unwrap());
}

// ts: UserKeyGenerationSignature › hands the self-grant key to a device Alice approves, and only to that one
#[test]
fn self_grant_key_travels_with_the_approval() {
    let (mut f, alice, bad) = planted();
    // Like a real joining device, the phone made its own keys first.
    let id = f.with_keys(&alice.user().username);
    let phone = f.device_with(id, "phone");
    let hers = alice.device_self_grant_key().unwrap();
    assert_ne!(phone.device_self_grant_key().unwrap(), hers);
    f.sync_all();
    settle(&alice);
    alice.approve_device(&pending(&alice, "phone").unwrap()).unwrap();
    f.sync(UD);
    assert_eq!(settle(&phone), State::Approved);
    assert_eq!(phone.device_self_grant_key().unwrap(), hers);

    bad.note_user_directory_fetched();
    let _ = bad.reconcile_user_keys(false);
    assert_ne!(bad.device_self_grant_key().unwrap(), hers);
}

// ---- UserKeyDocumentLifecycle.test.ts

fn plant_pending(f: &Fixture, t: &Tenant, key: &str) -> mindoodb_core::doc::Document {
    let doc = f.host.create_pending_user_key(&people().admin_key, &t.user().username, key).unwrap();
    f.sync(UD);
    doc
}

// ts: UserKeyDocumentLifecycle › admin creates a pending document from the join public key; first wrap ends pending
// ts: UserKeyDocumentLifecycle › seals an already-stored wrap-less document whose public key matches this device
#[test]
fn pending_document_is_taken_over() {
    let mut f = Fixture::new();
    let alice = f.person("alice", "laptop");
    f.sync("directory");
    let key = alice.local_user_key().unwrap();
    let doc = plant_pending(&f, &alice, &key);
    assert_eq!(doc.get("userKeys").unwrap().unwrap()["1"]["deviceWraps"], json!({}));
    assert!(f.host.published_user_key(&alice.user().username).unwrap().unwrap().pending);
    let again = f.host.create_pending_user_key(&people().admin_key, &alice.user().username, "x").unwrap();
    assert_eq!(again.id, doc.id);

    alice.note_user_directory_fetched();
    let e = alice.reconcile_user_keys(false).unwrap();
    assert!(!e.pending && e.state == State::Approved && e.missing_keys.is_empty());
    let p = own(&alice);
    assert!(!p.keys.is_pending());
    assert_eq!(p.keys.generations[&1].wraps().count(), 1);
    assert_eq!(p.keys.current().unwrap().1.public_key(), key);
    assert!(p.keys.current().unwrap().1.signing_key().is_some());
}

// ts: UserKeyDocumentLifecycle › adopts a wrap-less pending document onto this device's local pair
#[test]
fn pending_document_with_another_key_is_replaced() {
    let mut f = Fixture::new();
    let bob = f.person("bob", "phone");
    let foreign = f.with_keys("").user_key_pair.unwrap().public_key;
    f.host.require_signed_user_keys(&people().admin_key).unwrap();
    f.sync("directory");
    plant_pending(&f, &bob, &foreign);
    assert_eq!(settle(&bob), State::Approved);
    let p = own(&bob);
    assert_eq!(p.keys.generations[&1].public_key(), bob.local_user_key().unwrap());
    assert!(p.keys.generations[&1].wraps().count() > 0);
}

// ts: UserKeyDocumentLifecycle › legacy self-create is idempotent and does not mint a second document
// ts: UserKeyDocumentLifecycle › does not rewrite an existing wrap or drop its device label
#[test]
fn reconciling_again_changes_nothing() {
    let mut f = Fixture::new();
    let carol = f.enrolled("carol", "desk");
    let (docs, before) = (ids(&carol), own(&carol));
    assert_eq!(docs.len(), 1);
    assert_eq!(before.keys.generations[&1].wrap(&print(&carol)).unwrap()["label"], "desk");
    let entries = carol.open_db(UD).unwrap().store().all_ids().unwrap();
    assert_eq!(settle(&carol), State::Approved);
    assert_eq!(ids(&carol), docs);
    assert_eq!(own(&carol).keys, before.keys);
    assert_eq!(carol.open_db(UD).unwrap().store().all_ids().unwrap(), entries, "nothing was written");
}

// ts: UserKeyDocumentLifecycle › create on a tombstone restores instead of minting a new id
// ts: UserKeyDocumentLifecycle › lets the admin delete a published user-key document by username
#[test]
fn deleted_document() {
    let mut f = Fixture::new();
    let dave = f.enrolled("dave", "one");
    let name = dave.user().username.clone();
    let id = own(&dave).doc.id;
    f.host.delete_user_key(&people().admin_key, &name).unwrap();
    f.sync(UD);
    assert_eq!(dave.published_user_key(&name).unwrap(), None);
    assert_eq!(why(f.host.delete_user_key(&people().admin_key, &name)), format!("No published personal key document for \"{name}\"."));
    assert_eq!(settle(&dave), State::Approved);
    assert_eq!(own(&dave).doc.id, id);
    assert_eq!(ids(&dave), [id]);
}

// ts: UserKeyDocumentLifecycle › validate rejects a forged document signed by a stranger
#[test]
fn forged_document() {
    let mut f = Fixture::new();
    let alice = f.person("alice", "laptop");
    f.sync("directory");
    let (grant, record) = f.host.grants(&alice.user().username).unwrap().remove(0);
    let values = json!({
        "form": "userdirectory", "type": "userkey", "schemaVersion": 1, "username_hash": record["username_hash"], "username_hash_v": 3,
        "userKeys": { "1": { "publicKey": "x", "fingerprint": "aa", "createdAt": 1, "deviceWraps": {} } },
    });
    let new = |signer| NewDoc {
        id: Some(Box::leak(doc_id(&grant).into_boxed_str())),
        assume_unique_id: true,
        key_id: Some(PUBLIC_INFOS_KEY),
        values: values.as_object().unwrap().clone(),
        signer,
        ..Default::default()
    };
    // The host is another person of the tenant, whose program does not mind the rules.
    assert!(why(f.host.open_db(UD).unwrap().create_docs(&[new(None)])).contains("matching username_hash"));
    let host = people().me.unlock(PW).unwrap();
    let fields: Vec<(&str, Value)> = values.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    let (_, forged) = Document::create_as(&doc_id(&grant), PUBLIC_INFOS_KEY, &bag().ring(T), &host, &fields).unwrap();
    f.host.open_db(UD).unwrap().store().put(&[forged]).unwrap();
    assert!(f.host.user_key_doc(&alice.user().username).unwrap().is_none());
    // The same from an administrator is fine.
    let other = Fixture::new();
    pull(&other.host.open_db("directory").unwrap(), &f.host.open_db("directory").unwrap());
    other.host.open_db(UD).unwrap().create_docs(&[new(Some(&people().admin_key))]).unwrap();
    assert!(other.host.user_key_doc(&alice.user().username).unwrap().is_some());
}

// ts: UserKeyDocumentLifecycle › scan finds a document when the canonical id is occupied
#[test]
fn occupied_id() {
    let mut f = Fixture::new();
    let eve = f.person("eve", "tab");
    f.sync("directory");
    let id = doc_id(&f.host.grants(&eve.user().username).unwrap()[0].0);
    let noise = json!({ "form": "noise", "type": "squat" }).as_object().unwrap().clone();
    let new = NewDoc {
        id: Some(&id),
        assume_unique_id: true,
        key_id: Some(PUBLIC_INFOS_KEY),
        values: noise,
        signer: Some(&people().admin_key),
        ..Default::default()
    };
    f.host.open_db(UD).unwrap().create_docs(&[new]).unwrap();
    f.sync(UD);
    assert_eq!(settle(&eve), State::Approved);
    f.sync(UD);
    assert_ne!(own(&eve).doc.id, id);
    assert!(own(&eve).doc.id.starts_with("userkey_"));
    assert_eq!(seen_by_host(&f, &eve), eve.local_user_key());
}

// ts: UserKeyDocumentLifecycle › self-creates against a legacy v1 grant username_hash
#[test]
fn grant_with_an_old_name_hash() {
    let mut f = Fixture::new();
    let gina = f.person("gina", "desk");
    let (id, _) = f.host.grants(&gina.user().username).unwrap().remove(0);
    let old = mindoodb_core::crypto::sha256_hex(gina.user().username.to_lowercase().as_bytes());
    let db = f.host.open_db("directory").unwrap();
    db.edit_with(&people().admin_key, &mut db.get(&id).unwrap(), |d| {
        d.set("username_hash", json!(old))?;
        d.remove("username_hash_v")
    })
    .unwrap();
    f.sync("directory");
    assert_eq!(settle(&gina), State::Approved);
    assert_eq!(own(&gina).keys.username_hash, old);
}

// ---- UserKeyDeviceEnrollment.test.ts

// ts: UserKeyDeviceEnrollment › legacy fleet: first mint wraps every current grant device so siblings import without approval
// ts: UserKeyDeviceEnrollment › a userdirectory fetch is enough to mint and wrap the current grant without allowSelfCreate
#[test]
fn first_key_goes_to_all_devices() {
    let mut f = Fixture::new();
    let carol = f.person("carol", "studio");
    let id = f.with_keys(&carol.user().username);
    let tablet = f.device_with(id, "tablet");
    f.sync("directory");
    settle(&carol);
    f.sync(UD);
    assert_eq!(settle(&tablet), State::Approved);
    assert_eq!(tablet.local_user_key(), carol.local_user_key());
    assert_eq!(labels(&carol), [("studio".into(), DeviceStatus::Approved), ("tablet".into(), DeviceStatus::Approved)]);
}

// ts: UserKeyDeviceEnrollment › first device has no pending devices after writing its own wrap
// ts: UserKeyDeviceEnrollment › a wrapped device stays approved after reopen without another userdirectory fetch
// ts: UserKeyDeviceEnrollment › allowSelfCreate without a fetch still reports approved once this device is wrapped
#[test]
fn approved_without_a_sync() {
    let mut f = Fixture::new();
    let eve = f.person("eve", "studio");
    f.sync("directory");
    assert_eq!(eve.reconcile_user_keys(true).unwrap().state, State::Unknown, "the database is not even open");
    eve.open_db(UD).unwrap();
    let e = eve.reconcile_user_keys(true).unwrap();
    assert_eq!((e.state, e.pending, e.self_create_blocked), (State::Approved, false, None));
    assert_eq!(eve.enrollment().unwrap(), e);
    assert!(eve.pending_user_key_devices().unwrap().is_empty());
    f.sync(UD);

    let again = f.open(&eve.private_user(PW).unwrap());
    f.sync_all();
    assert_eq!(again.reconcile_user_keys(true).unwrap().state, State::Approved);
}

// ts: UserKeyDeviceEnrollment › does not create a second key document before userdirectory has been fetched (trap 1)
#[test]
fn no_second_key_before_the_sync() {
    let mut f = Fixture::new();
    let bob = f.enrolled("bob", "desk");
    let tablet = f.device(&bob, "tablet");
    pull(&tablet.open_db("directory").unwrap(), &f.host.open_db("directory").unwrap());
    assert!(ids(&tablet).is_empty());
    let e = tablet.reconcile_user_keys(false).unwrap();
    assert_eq!((e.state, e.self_create_blocked), (State::Unknown, Some(Blocked::UserDirectoryNotFetched)));
    assert!(ids(&tablet).is_empty());
}

// ts: UserKeyDeviceEnrollment › second device is pending on device 1 until approve wraps every epoch
// ts: UserKeyDeviceEnrollment › decline hides the device from other devices after sync; undo restores pending
// ts: UserKeyDeviceEnrollment › never auto-wraps a grant-only device
#[test]
fn approve_and_decline() {
    let mut f = Fixture::new();
    let alice = f.enrolled("alice", "laptop");
    alice.rotate_user_key().unwrap();
    let phone = f.device(&alice, "phone");
    f.sync_all();
    settle(&alice);
    let row = pending(&alice, "phone").unwrap();
    assert!(row == print(&phone) && !own(&alice).keys.has_wrap(&row));
    assert_eq!(settle(&phone), State::Waiting);

    alice.decline_device(&row).unwrap();
    f.sync(UD);
    assert_eq!(pending(&alice, "phone"), None);
    assert_eq!(labels(&phone)[1], ("phone".into(), DeviceStatus::Declined));
    alice.undo_decline_device(&row).unwrap();
    assert_eq!(pending(&alice, "phone"), Some(row.clone()));
    alice.decline_device(&row).unwrap();

    alice.approve_device(&row).unwrap();
    assert!(own(&alice).keys.rejected.is_empty());
    assert!(own(&alice).keys.generations.values().all(|g| g.wrap(&row).is_some()), "every generation");
    f.sync(UD);
    assert_eq!(settle(&phone), State::Approved);
    assert!(alice.pending_user_key_devices().unwrap().is_empty());
    assert!(why(alice.approve_device("00:11")).contains("not an active grant device"));
}

// ts: UserKeyDeviceEnrollment › revoked devices drop wraps and do not reappear as pending; restore returns to pending
#[test]
fn revoked_device_comes_back_as_pending() {
    let mut f = Fixture::new();
    let alice = f.enrolled("alice", "laptop");
    let spare = f.device(&alice, "spare");
    f.sync_all();
    let row = print(&spare);
    alice.approve_device(&row).unwrap();
    f.revoke(&spare);
    settle(&alice);
    assert!(own(&alice).raw.generations[&1].wrap(&row).is_none());
    assert_eq!(pending(&alice, "spare"), None);
    f.change(&spare, &UserChange { restore: &[&spare.user().user_signing_public_key], ..Default::default() });
    settle(&alice);
    assert_eq!(pending(&alice, "spare"), Some(row));
}

// ---- UserKeyDeviceRemovalRotation.test.ts, UserKeyRotation.test.ts

/// Alice with an approved phone.
fn two_devices() -> (Fixture, Rc<Tenant>, Rc<Tenant>) {
    let mut f = Fixture::new();
    let alice = f.enrolled("alice", "laptop");
    let phone = f.device(&alice, "phone");
    f.sync_all();
    alice.approve_device(&print(&phone)).unwrap();
    f.sync(UD);
    assert_eq!(settle(&phone), State::Approved);
    (f, alice, phone)
}

// ts: UserKeyDeviceRemovalRotation › a device on the grant stays without the User-Key until it is approved
// ts: UserKeyDeviceRemovalRotation › approval on the enrolled device hands the new device the same private half
// ts: UserKeyDeviceRemovalRotation › removing the device from grantaccess drops its wraps but does not rotate by itself
// ts: UserKeyDeviceRemovalRotation › rotation excludes the removed device from the new generation
// ts: UserKeyDeviceRemovalRotation › the removed device cannot obtain the rotated generation
#[test]
fn removed_device_does_not_get_the_next_key() {
    let mut f = Fixture::new();
    let alice = f.enrolled("alice", "laptop");
    let phone = f.device(&alice, "phone");
    f.sync_all();
    let (a, b) = (print(&alice), print(&phone));
    let first = alice.local_user_key().unwrap();
    assert_eq!(settle(&phone), State::Waiting);
    assert!(!own(&alice).keys.has_wrap(&b) && !opens(&phone, &first));

    alice.approve_device(&b).unwrap();
    f.sync(UD);
    assert_eq!(settle(&phone), State::Approved);
    assert_eq!(phone.local_user_key().unwrap(), first);
    assert!(opens(&phone, &first));

    f.revoke(&phone);
    settle(&alice);
    assert!(!own(&alice).keys.has_wrap(&b) && own(&alice).keys.has_wrap(&a));
    assert_eq!(current(&alice), 1, "removing does not replace the key");
    assert!(opens(&phone, &first), "it keeps what it has");

    alice.rotate_user_key().unwrap();
    let p = own(&alice);
    assert_eq!(current(&alice), 2);
    assert!(p.keys.generations[&1].retired_at().unwrap() > 0);
    for g in p.keys.generations.values() {
        assert_eq!(g.wraps().map(|(k, _)| k).collect::<Vec<_>>(), [&a]);
    }
    let second = alice.local_user_key().unwrap();
    assert!(opens(&alice, &first) && opens(&alice, &second));

    f.sync(UD);
    settle(&phone);
    assert_eq!(current(&phone), 2);
    assert_eq!(phone.local_user_key().unwrap(), first);
    assert!(opens(&phone, &first) && !opens(&phone, &second));
    assert_eq!(seen_by_host(&f, &alice), Some(second));
}

// ts: UserKeyRotation › adds a strictly later epoch, keeps old generations, and remaining devices can still unwrap both
#[test]
fn rotation_reaches_the_other_device() {
    let (f, alice, phone) = two_devices();
    let first = alice.local_user_key().unwrap();
    alice.rotate_user_key().unwrap();
    let p = own(&alice);
    assert_eq!(p.keys.generations.len(), 2);
    assert_eq!(p.keys.generations[&1].public_key(), first);
    assert_eq!(p.keys.generations[&2].wraps().count(), 2);
    f.sync(UD);
    assert_eq!(settle(&phone), State::Approved);
    assert_eq!(phone.local_user_key(), alice.local_user_key());
    assert!(opens(&phone, &first) && opens(&phone, &alice.local_user_key().unwrap()));

    // Both sign as the same person.
    let (epoch, signature) = phone.sign_as_person(b"message").unwrap().unwrap();
    let name = &alice.user().username;
    assert!(f.host.verify_person(name, epoch, b"message", &signature).unwrap());
    assert!(!f.host.verify_person(name, epoch, b"other", &signature).unwrap());
    assert!(!f.host.verify_person(name, 1, b"message", &signature).unwrap());
    assert!(!f.host.verify_person("CN=nobody", epoch, b"message", &signature).unwrap());
}

// ---- KeyDistributionUserKeyTargets.test.ts, UserKeyLegacyDistributedDefault.test.ts

fn share_default(f: &Fixture, with: &Tenant) {
    f.host.share_keys_with(&people().admin_key, &with.user().username, &[DEFAULT_KEY]).unwrap();
    f.sync("directory");
}
fn has_default(t: &Tenant) -> bool {
    t.keys().get(T, DEFAULT_KEY).is_some()
}
/// Alice, who gets the tenant's key through her own.
fn delivered() -> (Fixture, Rc<Tenant>) {
    let mut f = Fixture::new();
    let alice = f.enrolled("alice", "laptop");
    share_default(&f, &alice);
    (f, alice)
}

// ts: KeyDistributionUserKeyTargets › wraps default to one user-key fingerprint, not per device
// ts: KeyDistributionUserKeyTargets › wrapKeyForUser returns null when the person has no published User-Key
// ts: KeyDistributionUserKeyTargets › addUserKeys does not rewrite the default distribution wrap map
// ts: KeyDistributionUserKeyTargets › wrapKeyForUser after rotation targets the new fingerprint
#[test]
fn keys_are_encrypted_for_the_person() {
    let (mut f, alice) = delivered();
    let name = alice.user().username.clone();
    let prints =
        |f: &Fixture| -> Vec<String> { f.host.wrap_key_for_user(DEFAULT_KEY, &name).unwrap().unwrap().wraps.into_keys().collect() };
    assert_eq!(prints(&f), [fingerprint(&alice.local_user_key().unwrap())]);
    let bob = f.person("bob", "desk");
    assert_eq!(f.host.wrap_key_for_user(DEFAULT_KEY, &bob.user().username).unwrap(), None);
    assert!(why(f.host.wrap_key_for_user("missing", &name)).contains("is not in your KeyBag"));

    let before = f.host.key_distributions().unwrap();
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].push_names, Some(vec![name.clone()]));
    assert!(f.host.is_key_for_user_key(DEFAULT_KEY, &name).unwrap());
    f.device(&alice, "watch");
    assert_eq!(f.host.key_distributions().unwrap(), before);

    alice.rotate_user_key().unwrap();
    f.sync(UD);
    assert_eq!(prints(&f), [fingerprint(&alice.local_user_key().unwrap())]);
}

// ts: KeyDistributionUserKeyTargets › an unapproved additional device does not import default
// ts: KeyDistributionUserKeyTargets › an approved additional device imports default via the user key
// ts: KeyDistributionUserKeyTargets › stays silent when the user key opens default and the device key cannot
#[test]
fn an_approved_device_gets_the_keys() {
    let (mut f, alice) = delivered();
    let id = f.with_keys(&alice.user().username);
    let tablet = f.device_with(id, "tablet");
    tablet.keys().delete(T, DEFAULT_KEY);
    f.sync_all();
    assert_eq!(settle(&tablet), State::Waiting);
    let d = tablet.reconcile_keys().unwrap();
    assert_eq!((d.imported.len(), d.unopened), (0, vec![DEFAULT_KEY.to_string()]));
    assert!(!has_default(&tablet));

    alice.approve_device(&print(&tablet)).unwrap();
    f.sync(UD);
    settle(&tablet);
    let d = tablet.reconcile_keys().unwrap();
    assert_eq!((d.imported, d.unopened.len()), (vec![DEFAULT_KEY.to_string()], 0));
    assert_eq!(tablet.keys().get(T, DEFAULT_KEY), f.host.keys().get(T, DEFAULT_KEY));
    assert_eq!(tablet.reconcile_keys().unwrap(), Default::default(), "nothing is left to do");
}

// ts: KeyDistributionUserKeyTargets › does not mint a second User-Key when default is already wrapped
#[test]
fn no_second_key_while_keys_wait_for_the_first() {
    let (mut f, alice) = delivered();
    let id = f.with_keys(&alice.user().username);
    let other = f.device_with(id, "nomint");
    f.sync("directory");
    other.note_user_directory_fetched();
    assert_eq!(other.reconcile_user_keys(false).unwrap().self_create_blocked, Some(Blocked::WaitingForPublishedUserKey));
    assert!(ids(&other).is_empty());
}

// ts: KeyDistributionUserKeyTargets › merging a person in keeps a recipient whose User-Key this replica cannot see
#[test]
fn sharing_keeps_the_others() {
    let (mut f, alice) = delivered();
    let erin = f.person("erin", "tablet");
    let (a, e) = (alice.user().username.clone(), erin.user().username.clone());
    let admin = &people().admin_key;
    let push = vec![f.host.wrap_key_for_user(DEFAULT_KEY, &a).unwrap().unwrap(), f.host.wrap_key_for_devices(DEFAULT_KEY, &e).unwrap()];
    let share = Share { key_id: DEFAULT_KEY, versions: f.host.key_versions(DEFAULT_KEY), push, comment: Some("why"), ..Default::default() };
    f.host.publish_key(admin, &share).unwrap();
    f.host.share_keys_with(admin, &a, &[DEFAULT_KEY]).unwrap();
    let d = f.host.key_distributions().unwrap().remove(0);
    let mut names = d.push_names.clone().unwrap();
    names.sort();
    assert_eq!(names, [a.clone(), e.clone()]);
    assert!(d.push_keys.keys().any(|k| k.ends_with(&print(&erin))));
    assert_eq!((d.title.as_deref(), d.comment.as_deref()), (Some(DEFAULT_KEY), Some("why")));

    // Without the tenant's key the names cannot be read. Writing would drop them.
    let blind = server_of(&f.host);
    pull(&blind.open_db(UD).unwrap(), &f.host.open_db(UD).unwrap());
    blind.keys().set(T, "other", vec![5; 32], None).unwrap();
    assert!(blind.key_distributions().unwrap()[0].push_names.is_none());

    // Taking the key away deletes it, also if it is handed out as well.
    f.host.publish_key(admin, &Share { pull: vec![e.clone()], push: share.push[..1].to_vec(), ..share.clone() }).unwrap();
    f.sync("directory");
    assert!(has_default(&erin));
    assert_eq!(erin.reconcile_keys().unwrap().removed, [DEFAULT_KEY]);
    assert!(!has_default(&erin));

    // What does not fit together is refused.
    let refuse = |s: Share| why(f.host.publish_key(admin, &s));
    assert!(refuse(Share { key_id: PUBLIC_INFOS_KEY, ..share.clone() }).contains("cannot govern the protected key id"));
    assert!(refuse(Share { versions: vec![], ..share.clone() }).contains("non-empty `keyVersions` manifest"));
    assert!(refuse(Share { pull: vec![e], ..share.clone() }).contains("must be disjoint"));
    let twice = [share.versions.clone(), share.versions.clone()].concat();
    assert!(refuse(Share { versions: twice, ..share.clone() }).contains("duplicate fingerprints"));
    let mut short = share.clone();
    short.push[0].wraps.values_mut().for_each(|w| w.clear());
    assert!(refuse(short).contains("must cover exactly the manifest versions (1 fingerprint(s)); got 0"));
    let mut none = share.clone();
    none.push.iter_mut().for_each(|p| p.wraps.clear());
    assert!(refuse(none.clone()).contains("has no wrap for their User-Key"));
    none.push.remove(0);
    assert!(refuse(none.clone()).contains("has an active device without wrapped key material"));
    none.push[0].username = "CN=nobody".into();
    assert!(refuse(none).contains("has no active grant"));
}

/// As it was done before people had keys: encrypted for every device.
fn share_with_devices(f: &Fixture, names: &[&str]) {
    let push = names.iter().map(|n| f.host.wrap_key_for_devices(DEFAULT_KEY, n).unwrap()).collect();
    let share = Share { key_id: DEFAULT_KEY, versions: f.host.key_versions(DEFAULT_KEY), push, ..Default::default() };
    f.host.publish_key(&people().admin_key, &share).unwrap();
    f.sync("directory");
}

// ts: UserKeyLegacyDistributedDefault › mints once userdirectory was fetched, without allowSelfCreate, and the sibling imports it
// ts: UserKeyLegacyDistributedDefault › does not mint before userdirectory was fetched
#[test]
fn people_from_before_user_keys() {
    let mut f = Fixture::new();
    let erin = f.person("erin", "laptop");
    let name = erin.user().username.clone();
    let id = f.with_keys(&name);
    let phone = f.device_with(id, "phone");
    share_with_devices(&f, &[&name]);
    assert_eq!(erin.managed_keys(&name).unwrap(), [DEFAULT_KEY]);
    assert!(!erin.is_key_for_user_key(DEFAULT_KEY, &name).unwrap());

    erin.open_db(UD).unwrap();
    erin.reconcile_user_keys(false).unwrap();
    assert!(ids(&erin).is_empty());
    assert_eq!(settle(&erin), State::Approved);
    assert_eq!(ids(&erin).len(), 1);
    assert!(!erin.published_user_key(&name).unwrap().unwrap().pending);
    f.sync(UD);
    assert_eq!(settle(&phone), State::Approved);
    assert_eq!(ids(&phone).len(), 1);
    assert!(labels(&erin).len() == 2 && labels(&erin).iter().all(|(_, s)| *s == DeviceStatus::Approved));
}

// ts: UserKeyLegacyDistributedDefault › does not mint on a device that does not hold default itself
#[test]
fn no_key_without_the_tenants() {
    let mut f = Fixture::new();
    let gina = f.person("gina", "laptop");
    share_with_devices(&f, &[&gina.user().username]);
    gina.keys().delete(T, DEFAULT_KEY);
    settle(&gina);
    assert!(ids(&gina).is_empty());
}

// ts: UserKeyLegacyDistributedDefault › two devices that mint at the same time end up with one key both can use
#[test]
fn two_devices_make_a_key_at_once() {
    let mut f = Fixture::new();
    let one = f.person("hugo", "laptop");
    let id = f.with_keys(&one.user().username);
    let two = f.device_with(id, "phone");
    share_with_devices(&f, &[&one.user().username]);
    settle(&one);
    settle(&two);
    f.sync(UD);
    settle(&one);
    settle(&two);
    f.sync(UD);
    assert_eq!((settle(&one), settle(&two)), (State::Approved, State::Approved));
    let key = one.published_user_key(&one.user().username).unwrap().unwrap().public_key;
    assert_eq!((one.local_user_key().unwrap(), two.local_user_key().unwrap()), (key.clone(), key));
}

// ---- without a counterpart

#[test]
fn locked_keys_stay_locked() {
    let mut f = Fixture::new();
    let alice = f.person("alice", "laptop");
    f.sync("directory");
    // Saved with another password than the device's keys.
    let mut id = alice.private_user(PW).unwrap();
    let key = id.user_key_pair.as_mut().unwrap();
    key.private_key.salt = mindoodb_core::crypto::b64(&[1; 16]);
    let locked = f.open(&id);
    f.sync("directory");
    locked.note_user_directory_fetched();
    assert!(why(locked.ensure_user_key()).contains("second pair"));
    assert_eq!(locked.reconcile_user_keys(true).unwrap().self_create_blocked, Some(Blocked::LocalUserKeyLocked));
    let kept = locked.private_user(PW).unwrap().user_key_pair.unwrap();
    assert_eq!(kept.private_key.ciphertext, id.user_key_pair.unwrap().private_key.ciphertext);
    // Once the device has its wrap, it does not need the saved one.
    settle(&alice);
    f.sync(UD);
    assert!(opens(&locked, &alice.local_user_key().unwrap()));
}

#[test]
fn changes_to_a_user() {
    let mut f = Fixture::new();
    let alice = f.enrolled("alice", "laptop");
    let phone = f.device(&alice, "phone");
    let (a, b) = (&alice.user().user_signing_public_key, &phone.user().user_signing_public_key);
    let name = &alice.user().username;
    clock::fix(Some(5000));
    f.change(&alice, &UserChange { labels: &[(a, " new "), (b, " ")], revoke: &[b], wipe: Some(&[b, "unknown"]), ..Default::default() });
    clock::fix(None);
    let shown: Vec<Device> = f.host.user_devices(name).unwrap();
    assert_eq!(shown.iter().map(|d| d.label.as_deref()).collect::<Vec<_>>(), [Some("new")]);
    let keys = f.host.device_keys(name).unwrap();
    assert_eq!((keys.revoked, keys.wipe), (vec![b.clone()], vec![b.clone()]));
    // A restored device must not erase itself.
    f.change(&alice, &UserChange { restore: &[b], ..Default::default() });
    let keys = f.host.device_keys(name).unwrap();
    assert_eq!((keys.active.len(), keys.wipe.len(), keys.revoked.len()), (2, 0, 0));
    assert!(why(f.host.update_user(&people().admin_key, "CN=nobody", &UserChange::default())).contains("No active grant"));
    let _: Value = json!(alice.enrollment().unwrap());
}

// ---- DeviceCertificates.test.ts

impl Fixture {
    /// A device of a person that is on no grant.
    fn stranger(&mut self, of: &Tenant) -> Rc<Tenant> {
        let id = self.bare(&of.user().username);
        let t = self.open(&id);
        self.sync_all();
        t
    }
    fn allow(&self, t: &Tenant) {
        let key = t.device_self_grant_key().unwrap().unwrap();
        self.host.set_device_self_grant(&people().admin_key, &t.user().username, Some(&key)).unwrap();
        self.sync("directory");
    }
}
fn certify(by: &Tenant, device: &Tenant, label: &str) -> mindoodb_core::certificates::Certificate {
    let u = device.user();
    by.certify_device(&u.user_signing_public_key, &u.user_encryption_public_key, Some(label)).unwrap()
}
/// Alice, who may add devices, and a tablet that nobody knows.
fn with_tablet() -> (Fixture, Rc<Tenant>, Rc<Tenant>) {
    let mut f = Fixture::new();
    let alice = f.enrolled("alice", "laptop");
    f.allow(&alice);
    let tablet = f.stranger(&alice);
    (f, alice, tablet)
}
fn key(t: &Tenant) -> &str {
    &t.user().user_signing_public_key
}
fn is_known(f: &Fixture, t: &Tenant) -> bool {
    f.host.is_trusted(key(t)).unwrap()
}

// ts: DeviceCertificates › needs a device on the grant: one of the certified devices can take the place of the last listed one
#[test]
fn a_certified_device_takes_the_place_of_the_last_one() {
    let (mut f, alice, tablet) = with_tablet();
    let laptop = f.stranger(&alice);
    certify(&alice, &tablet, "tablet");
    certify(&alice, &laptop, "laptop");
    f.sync(UD);
    f.host.register_user(&people().admin_key, &tablet.private_user(PW).unwrap().to_public(), Some("tablet")).unwrap();
    f.revoke(&alice);
    assert_eq!([&alice, &tablet, &laptop].map(|t| is_known(&f, t)), [false, true, true]);
    f.revoke(&tablet);
    assert_eq!([&tablet, &laptop].map(|t| is_known(&f, t)), [false, false]);
}

// ts: DeviceCertificates › lets a certified device act, read and sync for its person
#[test]
fn certified_device_works() {
    let (f, alice, tablet) = with_tablet();
    assert!(!is_known(&f, &tablet));
    assert!(why(tablet.open_db("notes")).contains("does not have tenant access yet"));
    let c = certify(&alice, &tablet, "tablet");
    assert_eq!(c.doc_id, format!("dcert_{}", fingerprint(key(&tablet)).replace(':', "")));
    f.sync(UD);

    let d = f.host.directory().unwrap();
    let now = mindoodb_core::trust::HEAD;
    assert!(is_known(&f, &tablet) && d.is_certified_at(key(&tablet), now) && !d.is_certified_at(key(&alice), now));
    assert_eq!(d.user_hash_at(key(&tablet), now), d.user_hash_at(key(&alice), now));
    assert!(d.is_same_person((key(&alice), now), (key(&tablet), now)));
    let name = &alice.user().username;
    assert_eq!(f.host.user_of_device(key(&tablet)).unwrap().as_ref(), Some(name));
    assert_eq!(f.host.device_by_signing_key(key(&tablet)).unwrap().unwrap().label.as_deref(), Some("tablet"));
    assert!(f.host.device_keys(name).unwrap().active.contains(&key(&tablet).to_string()));
    assert_eq!(f.host.who(key(&tablet), now, false).unwrap().username, *name);

    // The certificate brought the person's keys along.
    assert_eq!(settle(&tablet), State::Approved);
    assert_eq!(tablet.local_user_key(), alice.local_user_key());
    assert_eq!(tablet.device_self_grant_key().unwrap(), alice.device_self_grant_key().unwrap());
    assert_eq!(alice.devices_with_user_key().unwrap().len(), 2);

    let note = tablet.open_db("notes").unwrap().create(None, &[("title", json!("from the tablet"))]).unwrap();
    f.sync("notes");
    let seen = f.host.open_db("notes").unwrap().get(&note.id).unwrap();
    assert_eq!(seen.get("title").unwrap(), Some(json!("from the tablet")));

    // The next key of the person reaches it as well.
    alice.rotate_user_key().unwrap();
    f.sync(UD);
    assert_eq!(settle(&tablet), State::Approved);
    assert_eq!(tablet.local_user_key(), alice.local_user_key());
}

// ts: DeviceCertificates › refuses to certify without a granted self-grant key and ignores forged certificates
#[test]
fn forged_certificates() {
    let mut f = Fixture::new();
    let alice = f.enrolled("alice", "laptop");
    let tablet = f.stranger(&alice);
    let try_it = |by: &Tenant| why(by.certify_device(key(&tablet), &tablet.user().user_encryption_public_key, None));
    assert!(try_it(&alice).contains("not granted device self-grant"));
    // The administrator allows it. A device on her grant without the key makes its own.
    f.allow(&alice);
    let id = f.with_keys(&alice.user().username);
    let planted = f.device_with(id, "planted");
    f.sync_all();
    assert!(try_it(&planted).contains("does not hold the self-grant key named in the grant"));
    // Certified under the wrong key: made in a copy of the tenant that allows it.
    let mut other = Fixture::new();
    other.used = f.used;
    pull(&other.host.open_db("directory").unwrap(), &f.host.open_db("directory").unwrap());
    let twin = other.open(&planted.private_user(PW).unwrap());
    other.sync("directory");
    other.allow(&twin);
    let c = certify(&twin, &tablet, "x");
    let store = twin.open_db(UD).unwrap();
    let ids: Vec<String> = store.store().all_ids().unwrap();
    let forged: Vec<_> = store.store().get(&ids).unwrap().into_iter().filter(|e| e.meta.doc_id == c.doc_id).collect();
    f.host.open_db(UD).unwrap().store().put(&forged).unwrap();
    assert_eq!(f.host.device_certificates().unwrap().len(), 1);
    assert!(!is_known(&f, &tablet));
}

// ts: DeviceCertificates › stops counting a certified device the admin revokes, and can wipe it
#[test]
fn revoked_certified_device() {
    let (f, alice, tablet) = with_tablet();
    certify(&alice, &tablet, "tablet");
    f.sync(UD);
    let (k, name) = (key(&tablet), &alice.user().username);
    f.change(&alice, &UserChange { revoke: &[k], wipe: Some(&[k]), ..Default::default() });
    assert!(!is_known(&f, &tablet));
    let keys = f.host.device_keys(name).unwrap();
    assert_eq!((keys.active, keys.wipe, keys.revoked), (vec![key(&alice).to_string()], vec![k.to_string()], vec![k.to_string()]));
    assert!(f.host.wipe_doc(k).unwrap().is_some());
    assert_eq!(f.host.user_of_device(k).unwrap().as_ref(), Some(name));
    assert_eq!(f.host.user_devices(name).unwrap().len(), 1);
    let listed = f.host.device_certificates().unwrap();
    assert!(listed.len() == 1 && listed[0].signing_public_key == k && listed[0].withdrawn_at.is_none());
    let error = why(tablet.open_db("contacts"));
    assert!(error.starts_with("Device access revoked") && error.contains("local tenant data be deleted"));

    // Lifting that does not put it on the grant.
    f.change(&alice, &UserChange { restore: &[k], ..Default::default() });
    assert!(is_known(&f, &tablet));
    assert_eq!(f.host.user_devices(name).unwrap().len(), 1);
}

// ts: DeviceCertificates › keeps certificates issued before the self-grant was revoked, and stops new ones
#[test]
fn certificates_after_the_permission_ended() {
    let (mut f, alice, tablet) = with_tablet();
    certify(&alice, &tablet, "tablet");
    f.sync(UD);
    for t in &f.all {
        stamp(t, UD, mindoodb_core::now_ms() - 1000);
    }
    f.host.set_device_self_grant(&people().admin_key, &alice.user().username, None).unwrap();
    f.sync("directory");
    assert!(is_known(&f, &tablet));
    let phone = f.stranger(&alice);
    assert!(why(alice.certify_device(key(&phone), &phone.user().user_encryption_public_key, None)).contains("not granted"));
}

// ts: DeviceCertificates › withdraws a certificate a certified device issued, also after its key was looked up before it was certified
// ts: DeviceCertificates › lets the person withdraw a certificate
#[test]
fn withdrawn_certificates() {
    let (mut f, alice, tablet) = with_tablet();
    assert!(!alice.is_trusted(key(&tablet)).unwrap());
    certify(&alice, &tablet, "tablet");
    f.sync(UD);
    settle(&tablet);
    let phone = f.stranger(&alice);
    let c = certify(&tablet, &phone, "phone");
    f.sync(UD);
    assert!(alice.own_device_certificates().unwrap().iter().any(|o| o.doc_id == c.doc_id));
    assert_eq!(alice.withdraw_certificate(&fingerprint(key(&phone))).unwrap(), 1);
    f.sync(UD);
    assert!(!is_known(&f, &phone) && is_known(&f, &tablet));
    let all = f.host.device_certificates().unwrap();
    let gone = all.iter().find(|o| o.doc_id == c.doc_id).unwrap();
    assert!(gone.withdrawn_at.unwrap() >= gone.issued_at);
    assert!(why(alice.withdraw_certificate(&c.doc_id)).contains("No device certificate of this person matches"));

    // A new one after that needs another document.
    let again = certify(&alice, &phone, "phone");
    assert_ne!(again.doc_id, c.doc_id);
    f.sync(UD);
    assert!(is_known(&f, &phone));
}

// ---- UserKeyCreatorRevoked.test.ts

/// Alice made the key on the laptop; what is there was received `ago` ms ago.
fn made_on_the_laptop() -> (Fixture, Rc<Tenant>, Rc<Tenant>) {
    let mut f = Fixture::new();
    let laptop = f.person("alice", "laptop");
    let phone = f.device(&laptop, "phone");
    let witness = mindoodb_core::crypto::Witness::from_seed(&[7; 32]).unwrap();
    f.host.trust_witness(&people().admin_key, &witness.public_pem, None).unwrap();
    f.sync("directory");
    for t in &f.all {
        stamp(t, "directory", mindoodb_core::now_ms() - 5000);
    }
    settle(&laptop);
    (f, laptop, phone)
}

// ts: UserKeyCreatorRevoked › is still found by others and by the person's remaining devices
// ts: UserKeyCreatorRevoked › is also found by a device that is set up after the revocation
#[test]
fn key_of_a_revoked_device_is_found() {
    let (mut f, laptop, phone) = made_on_the_laptop();
    f.sync(UD);
    for t in &f.all {
        stamp(t, UD, mindoodb_core::now_ms() - 1000);
    }
    let made = laptop.local_user_key();
    assert_eq!(seen_by_host(&f, &laptop), made);
    f.revoke(&laptop);
    f.sync("directory");
    assert_eq!(seen_by_host(&f, &laptop), made);
    assert_eq!(phone.published_user_key(&laptop.user().username).unwrap().map(|k| k.public_key), made);
    let bob = f.person("bob", "desk");
    f.sync_all();
    assert_eq!(bob.published_user_key(&laptop.user().username).unwrap().map(|k| k.public_key), made);
}

// ts: UserKeyCreatorRevoked › does not count when the create reached the server after the revocation
// ts: UserKeyCreatorRevoked › is not found by a new device when the create reached the server after the revocation
// ts: UserKeyCreatorRevoked › does not count with a receipt of a witness nobody trusts
#[test]
fn late_or_worthless_receipts_do_not_help() {
    let (mut f, laptop, _) = made_on_the_laptop();
    f.sync(UD);
    f.revoke(&laptop);
    stamp(&f.host, "directory", mindoodb_core::now_ms() - 3000);
    // No receipt at all, one of a stranger, one from after the revocation.
    assert_eq!(seen_by_host(&f, &laptop), None);
    let store = f.host.store(UD, mindoodb_core::tenant::Kind::Docs).unwrap();
    let stranger = mindoodb_core::crypto::Witness::from_seed(&[9; 32]).unwrap();
    for (witness, at) in [(&stranger, 4000), (&mindoodb_core::crypto::Witness::from_seed(&[7; 32]).unwrap(), 1000)] {
        let mut metas = store.lock().unwrap().scan(None, usize::MAX >> 1).unwrap().0;
        metas.iter_mut().for_each(|m| witness.stamp(m, UD, mindoodb_core::now_ms() - at));
        store.lock().unwrap().apply_receipts(&metas).unwrap();
        assert_eq!(seen_by_host(&f, &laptop), None, "{at}");
    }
    let bob = f.person("bob", "desk");
    f.sync_all();
    assert_eq!(bob.published_user_key(&laptop.user().username).unwrap().map(|k| k.public_key), None);
}

// ---- UserKeyAdoptionOrder.test.ts

// ts: UserKeyAdoptionOrder › compares parallel changes by trusted time
// ts: UserKeyAdoptionOrder › decides again when receipts arrive
// ts: UserKeyAdoptionOrder › does not count wraps that build on the change itself
// ts: UserKeyAdoptionOrder › keeps the person's key when another device only knew the created document
#[test]
fn a_document_in_use_is_not_adopted() {
    // Received when, in ms ago, since signatures are needed: the wraps of the owner's device, and the other change with
    // what builds on it. None: not at all.
    let cases = [(None, None, true), (Some(40), None, true), (Some(40), Some(20), true), (Some(20), Some(40), false)];
    for (wraps, other, stays) in cases {
        let mut f = Fixture::new();
        let laptop = f.person("alice", "laptop");
        let tablet = f.device(&laptop, "tablet");
        f.host.require_signed_user_keys(&people().admin_key).unwrap();
        f.sync("directory");
        settle(&laptop);
        let id = ids(&laptop)[0].clone();
        // The tablet knows only the first entry.
        let (from, db) = (laptop.open_db(UD).unwrap(), tablet.open_db(UD).unwrap());
        let metas = from.store().doc_metas(&id).unwrap();
        let first: Vec<String> = metas.iter().filter(|m| m.entry_type == "doc_create").map(|m| m.id.clone()).collect();
        let first = from.store().get(&first).unwrap();
        db.store().put(&first).unwrap();
        let mut doc = db.get(&id).unwrap();
        let foreign = f.with_keys("").user_key_pair.unwrap();
        let private = unlock_key(&foreign.private_key, PW, "userkey").unwrap();
        let hash = doc.to_json().unwrap()["username_hash"].as_str().unwrap().to_string();
        let mut g = self_signed_generation(&foreign.public_key, &private, &hash, 1).unwrap();
        db.change(&mut doc, &[("userKeys", json!({ "1": g }))]).unwrap();
        g["deviceWraps"] = json!({ "x": {} });
        db.change(&mut doc, &[("userKeys", json!({ "1": g }))]).unwrap();
        f.sync(UD);
        let owner = key(&laptop).to_string();
        let mine = laptop.local_user_key();
        let expect = |f: &Fixture, stays: bool| {
            let expected = if stays { mine.clone() } else { Some(foreign.public_key.clone()) };
            assert_eq!(seen_by_host(f, &laptop), expected, "{wraps:?} {other:?}");
        };
        // Looked up before the receipts, too.
        expect(&f, true);
        std::thread::sleep(std::time::Duration::from_millis(80));
        let now = mindoodb_core::now_ms();
        stamp_some(&f.host, UD, |m| match (&m.entry_type[..], m.created_by_public_key == owner) {
            ("doc_create", _) => Some(now - 60),
            (_, true) => wraps.map(|t| now - t),
            _ => other.map(|t| now - t),
        });
        // Whoever adopts a pending document first has it.
        expect(&f, stays);
    }
}

// ---- PublishedSelfGrantKey.test.ts

// ts: PublishedSelfGrantKey › publishes on reconcile and lets the admin grant it in one step
// ts: PublishedSelfGrantKey › is idempotent across reconciles
#[test]
fn published_self_grant_key() {
    let mut f = Fixture::new();
    let alice = f.enrolled("alice", "laptop");
    let name = &alice.user().username;
    let mine = alice.device_self_grant_key().unwrap().unwrap();
    let found = f.host.published_self_grant(name).unwrap().unwrap();
    assert_eq!((found.key.as_str(), found.device.as_str()), (mine.as_str(), key(&alice)));
    let count = |t: &Tenant| t.open_db(UD).unwrap().doc_ids(&["sgk"]).unwrap().len();
    settle(&alice);
    settle(&alice);
    assert_eq!(count(&alice), 1);
    f.host.set_device_self_grant(&people().admin_key, name, Some(&found.key)).unwrap();
    f.sync("directory");
    settle(&alice);
    assert_eq!(count(&alice), 1);
    assert!(alice.can_certify_devices().unwrap());
}

// ts: PublishedSelfGrantKey › ignores a record that names another person's device or a key it does not hold
#[test]
fn forged_self_grant_key() {
    let mut f = Fixture::new();
    let (alice, bob) = (f.person("alice", "laptop"), f.person("bob", "phone"));
    f.sync("directory");
    let foreign = f.with_keys("").device_self_grant_key_pair.unwrap().public_key;
    let record = |device: &str| {
        let v = json!({
            "form": "userdirectory", "type": "selfgrantkey", "schemaVersion": 1, "deviceSigningPublicKey": device,
            "selfGrantPublicKey": foreign, "publishedAt": 9e15, "signature": "AAAA",
        });
        let values = v.as_object().unwrap().clone();
        let new = NewDoc { id_prefix: Some("sgk"), key_id: Some(PUBLIC_INFOS_KEY), values, ..Default::default() };
        bob.open_db(UD).unwrap().create_docs(&[new]).unwrap();
    };
    record(key(&alice));
    record(key(&bob));
    f.sync(UD);
    assert_eq!(f.host.published_self_grant(&alice.user().username).unwrap(), None);
    assert_eq!(f.host.published_self_grant(&bob.user().username).unwrap(), None);
    settle(&bob);
    f.sync(UD);
    let honest = f.host.published_self_grant(&bob.user().username).unwrap().unwrap();
    assert_eq!(Some(honest.key), bob.device_self_grant_key().unwrap());
}

// ---- UserKeyFallbackKeepsWraps.test.ts

// ts: UserKeyFallbackKeepsWraps › keeps the device wraps of the same public key when it falls back to the created value
#[test]
fn older_value_of_the_same_key_keeps_its_wraps() {
    let mut f = Fixture::new();
    let alice = f.person("alice", "laptop");
    f.sync("directory");
    let key = alice.local_user_key().unwrap();
    // As devices wrote it before generations had a signing key.
    let (grant, record) = alice.grants(&alice.user().username).unwrap().remove(0);
    let values = json!({
        "form": "userdirectory", "type": "userkey", "schemaVersion": 1,
        "username_hash": record["username_hash"], "username_hash_v": record["username_hash_v"],
        "userKeys": { "1": { "publicKey": key, "fingerprint": fingerprint(&key), "createdAt": 1, "deviceWraps": {} } },
    });
    let id = doc_id(&grant);
    let new = NewDoc {
        id: Some(&id),
        assume_unique_id: true,
        key_id: Some(PUBLIC_INFOS_KEY),
        values: values.as_object().unwrap().clone(),
        ..Default::default()
    };
    alice.open_db(UD).unwrap().create_docs(&[new]).unwrap();
    assert_eq!((settle(&alice), settle(&alice)), (State::Approved, State::Approved));
    assert!(own(&alice).keys.current().unwrap().1.signing_key().is_some());
    f.sync(UD);

    // From now on only signed ones count, so the one with the signing key does not.
    f.host.require_signed_user_keys(&people().admin_key).unwrap();
    f.sync_all();
    for t in [&f.host, &alice] {
        let seen = t.published_user_key(&alice.user().username).unwrap().unwrap();
        assert!(seen.public_key == key && !seen.pending);
    }
    let db = alice.open_db("sealed-notes").unwrap();
    let values = json!({ "title": "only for alice" }).as_object().unwrap().clone();
    let note = db.create_doc(NewDoc { readers: Some(vec![]), values, ..Default::default() }).unwrap();
    assert_eq!(db.get(&note.id).unwrap().get("title").unwrap(), Some(json!("only for alice")));
}

// ---- UserKeyPartialSyncCertifiedDevice.test.ts

// ts: UserKeyPartialSyncCertifiedDevice › waits for its wrap instead of replacing the User-Key with a new pair
#[test]
fn a_certified_device_waits_for_the_rest() {
    let (f, alice, tablet) = with_tablet();
    let made_before = tablet.ensure_user_key().unwrap();
    certify(&alice, &tablet, "Tablet");
    // Of the person's key only the first entry has arrived.
    let users = alice.open_db(UD).unwrap();
    let mut entries = {
        let store = users.store();
        store.get(&store.all_ids().unwrap()).unwrap()
    };
    entries.retain(|e| !(e.meta.doc_id.starts_with("userkey_") && e.meta.entry_type != "doc_create"));
    let partly = Tenant::open(T, admin_pem(), &tablet.private_user(PW).unwrap(), PW, bag(), None).unwrap();
    copy_directory(&f.host, &partly);
    let its = partly.open_db(UD).unwrap();
    its.store().put(&entries).unwrap();
    let held = || -> Vec<String> {
        let all = its.store().scan(None, 1000).unwrap().0;
        all.into_iter().filter(|m| m.doc_id.starts_with("userkey_")).map(|m| m.id).collect()
    };
    let before = held();
    assert_ne!(settle(&partly), State::Approved);
    assert_eq!(held(), before);
    assert_eq!(partly.local_user_key(), Some(made_before));

    pull(&its, &users);
    assert_eq!(settle(&partly), State::Approved);
    assert_eq!(partly.local_user_key(), alice.local_user_key());
}

// ts: UserKeyDeviceRemovalRotation › warns only when a published User-Key exists but none of its epochs opens
#[test]
fn a_key_that_does_not_open_is_reported() {
    use mindoodb_core::log::{Level, Logger};
    static LINES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(vec![]);
    let log = Logger::new(Level::Warn, "").to(|_, l| LINES.lock().unwrap().push(l.into()));
    assert!(log.for_process(), "nothing else in this file writes to the log before");
    let warned = || std::mem::take(&mut *LINES.lock().unwrap()).iter().filter(|l| l.contains("can open none")).count();

    let mut f = Fixture::new();
    let alice = f.enrolled("alice", "laptop");
    let waiting = f.device(&alice, "phone");
    f.sync_all();
    settle(&waiting);
    let sealed = seal_for(&alice.local_user_key().unwrap(), b"hi").unwrap();
    assert!(waiting.open_as_person(&sealed).is_err(), "not approved yet, which is normal");
    let tablet = approved(&mut f, &alice, &alice, "tablet");
    assert_eq!(tablet.open_as_person(&sealed).unwrap(), b"hi");
    f.revoke(&tablet);
    alice.rotate_user_key().unwrap();
    f.sync(UD);
    assert_eq!(tablet.open_as_person(&sealed).unwrap(), b"hi", "the first one still opens");
    assert_eq!(warned(), 0);

    let me = print(&alice);
    let db = alice.open_db(UD).unwrap();
    let mut doc = own(&alice).doc;
    let broken = json!(mindoodb_core::crypto::b64(&[1; 40]));
    db.edit(&mut doc, |d| {
        ["1", "2"].iter().try_for_each(|n| d.set(path!["userKeys", *n, "deviceWraps", me.as_str(), "wrappedKey"], broken.clone()))
    })
    .unwrap();
    let user = mindoodb_core::user::PrivateUserId { user_key_pair: None, ..alice.private_user(PW).unwrap() };
    let again = Tenant::open(T, admin_pem(), &user, PW, bag(), None).unwrap();
    for name in ["directory", UD] {
        pull(&again.open_db(name).unwrap(), &alice.open_db(name).unwrap());
    }
    again.note_user_directory_fetched();
    assert!(again.open_as_person(&sealed).is_err());
    assert_eq!(warned(), 1);
}

// ts: MultiDeviceHarness › registers two devices of one user with labels in the grant overview
#[test]
fn two_devices_of_one_person() {
    let mut f = Fixture::new();
    let phone = f.person("alice", "phone");
    let laptop = f.device(&phone, "laptop");
    f.sync("directory");
    let found = f.host.user_devices(&phone.user().username).unwrap();
    let mut devices: Vec<String> = found.into_iter().filter_map(|d| d.label).collect();
    devices.sort();
    assert_eq!(devices, ["laptop", "phone"]);
    assert_eq!(laptop.user().username, phone.user().username);
}
