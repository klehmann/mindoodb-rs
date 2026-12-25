//! Documents appear and vanish with the keys a device has: `MultiKeyDeliveryReveal`,
//! `KeyVisibilityReconciliation` and `KeyBagReconcileReentry`.
mod common;
use common::*;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::distribution::{Recipient, Share};
use mindoodb_core::keys::DEFAULT_KEY;
use mindoodb_core::uri::{decode_key_distribution, encode};
use mindoodb_core::Tenant;
use serde_json::json;

const KEY: &str = "shared-project-key";

fn write(db: &Db, title: &str) -> String {
    let values = json!({ "title": title }).as_object().unwrap().clone();
    db.create_doc(NewDoc { key_id: Some(KEY), values, ..Default::default() }).unwrap().id
}
fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

/// One user has a key in two versions and a document for each, the other has neither key.
struct Lab {
    creator: Tenant,
    reader: Tenant,
    docs: Vec<String>,
}
impl Lab {
    fn new() -> Self {
        let creator = tenant();
        let reader = second_device(&creator);
        let db = creator.open_db("projects").unwrap();
        creator.keys().create(T, KEY, Some(1000)).unwrap();
        let old = write(&db, "Encrypted under v1");
        creator.keys().create(T, KEY, Some(2000)).unwrap();
        let docs = sorted(vec![old, write(&db, "Encrypted under v2")]);
        pull(&reader.open_db("projects").unwrap(), &db);
        drop(db);
        Self { creator, reader, docs }
    }
    fn name(&self) -> &str {
        &self.reader.user().username
    }
    fn wrapped(&self) -> Recipient {
        self.creator.wrap_key_for_devices(KEY, self.name()).unwrap()
    }
    /// Gives the reader the key or takes it back.
    fn publish(&self, give: bool) {
        let (push, pull) = if give { (vec![self.wrapped()], vec![]) } else { (vec![], vec![self.name().to_string()]) };
        let share = Share { key_id: KEY, versions: self.creator.key_versions(KEY), title: Some(KEY), comment: None, push, pull };
        self.creator.publish_key(&people().admin_key, &share).unwrap();
    }
    /// The keys that came and went with the directory.
    fn reconcile(&self) -> (Vec<String>, Vec<String>) {
        pull(&self.reader.open_db("directory").unwrap(), &self.creator.open_db("directory").unwrap());
        let d = self.reader.reconcile_keys().unwrap();
        (d.imported, d.removed)
    }
    fn seen(&self) -> Vec<String> {
        sorted(self.reader.open_db("projects").unwrap().doc_ids(&[]).unwrap())
    }
    fn has(&self) -> usize {
        self.reader.key_versions(KEY).len()
    }
    fn titles(&self, t: &Tenant) -> Vec<String> {
        let db = t.open_db("projects").unwrap();
        let title = |id: &String| db.get(id).unwrap().get("title").unwrap().unwrap().as_str().unwrap().to_string();
        sorted(self.docs.iter().map(title).collect())
    }
}

// ts: MultiKeyDeliveryReveal › creator (key-holder) can read documents encrypted under both key versions
// ts: MultiKeyDeliveryReveal › wraps every version to every device and the manifest matches the KeyBag
// ts: MultiKeyDeliveryReveal › round-trips the request through an mdb://key-distribution URI
// ts: MultiKeyDeliveryReveal › reader cannot see the docs until the key is distributed, then both appear
// ts: MultiKeyDeliveryReveal › auto-reconciles the current user's KeyBag on directory bring-up (no explicit reconcile call)
#[test]
fn a_key_comes_and_goes() {
    let (lab, titles) = (Lab::new(), ["Encrypted under v1", "Encrypted under v2"]);
    assert_eq!(lab.titles(&lab.creator), titles);
    let (versions, wrapped) = (lab.creator.key_versions(KEY), lab.wrapped());
    let prints = sorted(versions.iter().map(|v| v.fingerprint.clone()).collect());
    assert_eq!((prints.len(), wrapped.wraps.len()), (2, 1));
    let for_device = json!(wrapped.wraps.values().next().unwrap());
    assert_eq!(sorted(for_device.as_object().unwrap().keys().cloned().collect()), prints);
    // Someone without administrator rights prepares it and sends it as a link.
    let request = json!({ "v": 1, "tenantId": T, "keyId": KEY,
        "keyVersions": versions.iter().map(|v| json!({ "createdAt": v.created_at, "fingerprint": v.fingerprint })).collect::<Vec<_>>(),
        "pushto": [{ "username": wrapped.username, "devices": wrapped.wraps }], "pullfrom": [] });
    let uri = encode("key-distribution", &request).unwrap();
    assert!(uri.starts_with("mdb://key-distribution/") && decode_key_distribution(&uri).unwrap() == request);

    assert!(lab.seen().is_empty());
    assert_eq!(lab.reader.open_db("projects").unwrap().unreadable_docs().unwrap(), 2);
    lab.publish(true);
    assert_eq!(lab.reconcile(), (vec![KEY.into()], vec![]));
    assert_eq!((lab.has(), lab.seen()), (2, lab.docs.clone()));
    assert_eq!(lab.titles(&lab.reader), titles);
    assert_eq!(lab.reconcile(), (vec![], vec![]));

    lab.publish(false);
    assert_eq!(lab.reconcile(), (vec![], vec![KEY.into()]));
    assert!(lab.has() == 0 && lab.seen().is_empty());
    for id in &lab.docs {
        assert!(why(lab.reader.open_db("projects").unwrap().get(id)).contains("not found"));
    }
    assert!(lab.reader.keys().get(T, DEFAULT_KEY).is_some());
}

// ts: MultiKeyDeliveryReveal › pull is whole-key: revocation removes every same-id version (incl. ones obtained elsewhere)
// ts: MultiKeyDeliveryReveal › a $publicinfos-only sync server resolves the revoked-key blacklist by signing key, in hash space (§13)
#[test]
fn taking_a_key_back() {
    let lab = Lab::new();
    lab.publish(true);
    lab.reconcile();
    lab.reader.keys().set(T, KEY, vec![7; 32], Some(3000)).unwrap();
    assert_eq!(lab.has(), 3);
    lab.publish(false);
    assert_eq!(lab.reconcile().1, [KEY]);
    assert_eq!(lab.has(), 0);
    let device = &lab.reader.user().user_signing_public_key;
    let revoked = |t: &Tenant| t.revoked_keys(device).unwrap().into_iter().collect::<Vec<_>>();
    assert_eq!(revoked(&lab.reader), [KEY]);

    // A server knows neither the tenant's key nor names.
    let mut keys = bag();
    keys.delete(T, DEFAULT_KEY);
    let server = Tenant::open(T, admin_pem(), &people().other, PW, keys, None).unwrap();
    copy_directory(&lab.creator, &server);
    let user = server.user_of_device(device).unwrap().unwrap();
    assert!(user != lab.name() && !server.grants(&user).unwrap()[0].1["identity_hashes"].as_array().unwrap().is_empty());
    assert_eq!(revoked(&server), [KEY]);
}

// ts: KeyVisibilityReconciliation › emits cursor-based KeyBag changes without key material
// ts: KeyVisibilityReconciliation › reconciles a key that arrives while another reconcile is still running
// ts: KeyBagReconcileReentry › finishes when a database's visibility pass opens a database
#[test]
fn a_key_arrives_while_databases_are_read() {
    let lab = Lab::new();
    let key = lab.creator.keys().get(T, KEY).unwrap().to_vec();
    let cursor = lab.reader.keys().cursor();
    std::thread::scope(|s| {
        let readers = ["projects", "userdirectory", "other"].map(|db| {
            let t = &lab.reader;
            s.spawn(move || (0..20).for_each(|_| _ = t.open_db(db).unwrap().doc_ids(&[]).unwrap()))
        });
        lab.reader.keys().set(T, KEY, key, None).unwrap();
        readers.into_iter().for_each(|r| r.join().unwrap());
    });
    // The newer of the two versions only: both are listed, one opens.
    let db = lab.reader.open_db("projects").unwrap();
    assert_eq!((lab.seen().len(), lab.docs.iter().filter(|d| db.get(d).is_ok()).count()), (2, 1));
    lab.reader.keys().delete(T, KEY);
    assert!(lab.seen().is_empty());
    let bag = lab.reader.keys();
    let changes: Vec<_> = bag.changes_since(cursor).iter().map(|c| (c.key_id.as_str(), c.added, c.versions_left)).collect();
    assert_eq!(changes, [(KEY, true, 1), (KEY, false, 0)]);
}
