//! How devices find each other: PeerDeviceDocuments and the part of
//! PersonalUserdirectoryDocuments about them.
mod common;
use common::*;
#[path = "common/crew.rs"]
mod crew;
use crew::{crew, Fixture, UD};
use mindoodb_core::crypto::fingerprint;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::Document;
use mindoodb_core::peer_devices::{peer_device_id, refuse_peer_device, PeerDevice};
use mindoodb_core::Tenant;
use serde_json::json;
use std::rc::Rc;

fn pair() -> (Fixture, Rc<Tenant>, Rc<Tenant>) {
    let (f, mut who) = crew(&["alice", "bob"]);
    let bob = who.pop().unwrap();
    (f, who.pop().unwrap(), bob)
}
fn key(t: &Tenant) -> &str {
    &t.user().user_signing_public_key
}
fn users(t: &Tenant) -> Db<'_> {
    t.open_db(UD).unwrap()
}
fn write(by: &Tenant, id: &str, endpoint: &str, key: &str) -> Document {
    let fields = [
        ("form", json!("userdirectory")),
        ("type", json!("peerdevice")),
        ("schemaVersion", json!(1)),
        ("irohEndpointId", json!(endpoint)),
        ("signingPublicKey", json!(key)),
        ("label", json!("Not really Alice")),
        ("updatedAt", json!(1)),
    ];
    let mut doc = users(by).create_doc(NewDoc { id: Some(id), key_id: Some("default"), ..Default::default() }).unwrap();
    users(by).change(&mut doc, &fields).unwrap();
    doc
}
fn endpoints(all: &[PeerDevice]) -> Vec<&str> {
    all.iter().map(|p| p.endpoint_id.as_str()).collect()
}

// ts: PeerDeviceDocuments › publishes a record another member can read, keyed on the device signing key
// ts: PeerDeviceDocuments › stores the payload under the tenant default key
// ts: PeerDeviceDocuments › republishes in place instead of accumulating one record per session
// ts: PeerDeviceDocuments › does not write anything when the record already says what it would say
// ts: PeerDeviceDocuments › excludes the local endpoint so a device cannot offer to sync with itself
// ts: PeerDeviceDocuments › refuses a delete from another person
// ts: PeerDeviceDocuments › lets a device withdraw its own record
// ts: PersonalUserdirectoryDocuments › is readable by another member but still only writable by its owner
// ts: PersonalUserdirectoryDocuments › travels under the tenant key, which the hoster never holds
#[test]
fn a_device_says_where_it_is() {
    let (f, alice, bob) = pair();
    let (hers, his) = ("a1".repeat(32), "b2".repeat(32));
    let doc = alice.publish_peer_device(&hers, Some("Alice laptop")).unwrap();
    assert_eq!(doc.id, format!("dev_{}", fingerprint(key(&alice)).replace(':', "")));
    f.sync(UD);
    let seen = bob.peer_devices(None).unwrap();
    assert_eq!((seen.len(), seen[0].endpoint_id.as_str(), seen[0].label.as_deref()), (1, hers.as_str(), Some("Alice laptop")));
    assert!(seen[0].fingerprint() == fingerprint(key(&alice)) && seen[0].signing_public_key == key(&alice) && seen[0].updated_at > 0);
    let entries = || users(&alice).store().doc_metas(&doc.id).unwrap();
    assert!(entries().iter().all(|m| m.decryption_key_id == "default"));

    // Said again, it writes nothing. Something new goes into the same record.
    let n = entries().len();
    alice.publish_peer_device(&hers, Some("Alice laptop")).unwrap();
    assert_eq!(entries().len(), n);
    alice.publish_peer_device(&hers, Some("renamed")).unwrap();
    assert_eq!(entries().len(), n + 1);
    let mine = alice.peer_devices(None).unwrap();
    assert!(mine.len() == 1 && mine[0].label.as_deref() == Some("renamed"));
    assert!(alice.peer_devices(Some(&hers)).unwrap().is_empty());

    f.sync(UD);
    let mut theirs = users(&bob).get(&doc.id).unwrap();
    assert!(users(&bob).change(&mut theirs, &[("irohEndpointId", json!("d".repeat(64)))]).is_err());
    let e = why(users(&bob).delete(&doc.id));
    assert!(e.contains("only the owning person or the admin can delete a personal document"), "{e}");

    bob.remove_peer_device().unwrap();
    bob.publish_peer_device(&his, None).unwrap();
    f.sync(UD);
    assert_eq!(alice.peer_devices(None).unwrap().len(), 2);
    bob.remove_peer_device().unwrap();
    f.sync(UD);
    assert_eq!(endpoints(&alice.peer_devices(None).unwrap()), [hers]);
}

// ts: PeerDeviceDocuments › discards a record that claims someone else's signing key
// ts: PeerDeviceDocuments › discards a record whose id does not match the key it names
// ts: PersonalUserdirectoryDocuments › only counts when the creator owns the key it names
#[test]
fn nobody_speaks_for_another_device() {
    let (f, alice, bob) = pair();
    let (hers, his) = (peer_device_id(key(&alice)), peer_device_id(key(&bob)));
    let written = [
        write(&bob, &format!("{hers}_spoof"), &"ff".repeat(32), key(&alice)),
        // Even with the right id: Alice did not make it.
        write(&bob, &hers, &"ee".repeat(32), key(&alice)),
        write(&bob, "dev_0000000000000000", &"cc".repeat(32), key(&bob)),
        write(&bob, &his, &"dd".repeat(32), key(&alice)),
    ];
    assert!(written.iter().all(|d| bob.check_peer_device(d).unwrap().is_none()));
    f.sync(UD);
    assert!(alice.peer_devices(None).unwrap().is_empty());
}

// ts: PeerDeviceDocuments › lets a device publish although somebody else has taken its id
#[test]
fn a_device_whose_id_is_taken() {
    let (f, alice, bob) = pair();
    let usual = peer_device_id(key(&alice));
    write(&bob, &usual, &"ee".repeat(32), key(&alice));
    // An older server has taken it.
    f.sync(UD);
    let (hers, other) = ("a1".repeat(32), "a2".repeat(32));
    let doc = alice.publish_peer_device(&hers, Some("laptop")).unwrap();
    assert!(doc.id.starts_with(&format!("{usual}_")), "{}", doc.id);
    assert_eq!(alice.publish_peer_device(&other, None).unwrap().id, doc.id);
    f.sync(UD);
    let seen = bob.peer_devices(None).unwrap();
    assert!(endpoints(&seen) == [other] && seen[0].signing_public_key == key(&alice));
    alice.remove_peer_device().unwrap();
    f.sync(UD);
    assert!(bob.peer_devices(None).unwrap().is_empty());
}

#[test]
fn a_foreign_record_is_not_passed_on() {
    let (_f, alice, bob) = pair();
    let made = |id: &str| {
        let doc = write(&bob, id, &"ee".repeat(32), key(&bob));
        let first = users(&bob).store().doc_metas(&doc.id).unwrap().into_iter().find(|m| m.entry_type == "doc_create").unwrap();
        refuse_peer_device(&first).is_some()
    };
    let (hers, his) = (peer_device_id(key(&alice)), peer_device_id(key(&bob)));
    assert!(made(&hers) && made(&format!("{hers}_x")) && made(&format!("{his}0")) && made("dev_0000000000000000"));
    assert!(!made(&his) && !made(&format!("{his}_x")) && !made("wks_0000000000000000"));
}

#[test]
fn only_devices_with_access_and_an_address_count() {
    let (f, alice, bob) = pair();
    bob.publish_peer_device("not an endpoint", None).unwrap();
    f.sync(UD);
    assert!(alice.peer_devices(None).unwrap().is_empty());
    bob.publish_peer_device(&" AB".trim().repeat(32), None).unwrap();
    f.sync(UD);
    assert_eq!(endpoints(&alice.peer_devices(None).unwrap()), ["ab".repeat(32)]);
    f.revoke(&bob);
    assert!(alice.peer_devices(None).unwrap().is_empty());
}
