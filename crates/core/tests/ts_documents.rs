//! Creating, deleting and restoring documents. Counterparts of the TypeScript
//! suites about the options of `createDocument` and `changeDoc`, bulk operations
//! and the life of a document.
mod common;
use automerge::{AutoCommit, ReadDoc};
use common::*;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::Gone;
use mindoodb_core::keys::{DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::{EntryMeta, Tenant};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::sleep;
use std::time::Duration;

/// A directory for one test.
struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("mdbrs-docs-{}", mindoodb_core::ids::uuid_v4())))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn main_db(t: &Tenant) -> Db<'_> {
    t.open_db("main").unwrap()
}
fn values(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}
fn named(id: &str) -> NewDoc<'_> {
    NewDoc { id: Some(id), ..Default::default() }
}
fn with(v: Value) -> NewDoc<'static> {
    NewDoc { values: values(v), ..Default::default() }
}
fn read(db: &Db, id: &str) -> Value {
    let mut v = db.get(id).unwrap().to_json().unwrap();
    v.as_object_mut().unwrap().retain(|k, _| !k.starts_with('_'));
    v
}
fn metas(db: &Db, id: &str) -> Vec<EntryMeta> {
    let mut m = db.store().doc_metas(id).unwrap();
    m.sort_by_key(|m| (m.created_at, m.dependency_ids.len()));
    m
}
fn pause() {
    sleep(Duration::from_millis(5));
}
fn deleted_ids(db: &Db) -> Vec<String> {
    db.deleted_doc_ids(&[]).unwrap()
}
fn all_ids(db: &Db) -> Vec<String> {
    db.doc_ids(&[]).unwrap()
}

// ts: CreateDocumentInitialValues › seeds initial values into the created document
// ts: CreateDocumentInitialValues › ignores reserved/internal field names
// ts: CreateDocumentInitialValues › rejects initialValues together with a custom id
// ts: CreateDocumentInitialValues › treats initialValues with only reserved keys as no values (custom id allowed)
#[test]
fn initial_values() {
    let t = tenant();
    let db = main_db(&t);
    let v = json!({ "form": "CRMContact", "name": "ACME GmbH", "myeditors": ["cn=alice/o=acme"] });
    let doc = db.create_doc(with(v.clone())).unwrap();
    assert_eq!(doc.get("name").unwrap(), Some(json!("ACME GmbH")));
    assert_eq!(read(&db, &doc.id), v);
    assert_eq!(metas(&db, &doc.id).len(), 1);

    let doc = db.create_doc(with(json!({ "_attachments": ["malicious"], "_private": 1, "ok": "yes" }))).unwrap();
    assert_eq!(doc.to_json().unwrap(), json!({ "_attachments": [], "ok": "yes" }));

    let bad = db.create_doc(NewDoc { values: values(json!({ "theme": "dark" })), ..named("appsettings") });
    assert!(why(bad).contains("not supported together with a custom id"));
    assert!(db.find("appsettings").unwrap().is_none());
    let doc = db.create_doc(NewDoc { values: values(json!({ "_attachments": ["x"] })), ..named("withreserved") }).unwrap();
    assert_eq!((doc.id.as_str(), doc.to_json().unwrap()), ("withreserved", json!({ "_attachments": [] })));
}

// ts: CreateDocumentOptions › returns a document with the caller-provided id and round-trips through getDocument
// ts: CreateDocumentOptions › rejects invalid custom document id %j
// ts: CreateDocumentOptions › accepts ids that exercise the full allowed character set
// ts: CreateDocumentOptions › is idempotent when the document already exists locally
// ts: CreateDocumentOptions › undeletes a tombstoned custom-id document instead of creating a replacement
// ts: CreateDocumentOptions › returns an existing UUID7 document is not affected by id-only existence check
#[test]
fn chosen_ids() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = db.create_doc(named("appsettings")).unwrap();
    assert_eq!(doc.id, "appsettings");
    db.change(&mut doc, &[("theme", json!("dark")), ("count", json!(1))]).unwrap();
    assert_eq!(read(&db, "appsettings"), json!({ "theme": "dark", "count": 1 }));
    for bad in ["1bad", "bad-name", "bad.id", "bad|id", "", "AppSettings", "Bad_Case"] {
        assert!(why(db.create_doc(named(bad))).contains("invalid document id"), "{bad}");
    }
    assert_eq!(db.create_doc(named("a_b9_x")).unwrap().id, "a_b9_x");

    let entries = metas(&db, "appsettings").len();
    assert_eq!(db.create_doc(named("appsettings")).unwrap().get("count").unwrap(), Some(json!(1)));
    assert_eq!(metas(&db, "appsettings").len(), entries);
    db.delete("appsettings").unwrap();
    let again = db.create_doc(named("appsettings")).unwrap();
    assert!(!again.deleted);
    assert_eq!(again.get("count").unwrap(), Some(json!(1)));
    assert!(all_ids(&db).contains(&"appsettings".into()));

    let [a, b] = [(); 2].map(|()| db.create_doc(NewDoc::default()).unwrap().id);
    assert_ne!(a, b);
}

// ts: CreateDocumentOptions › converges when two independent replicas create the same custom id
// ts: CreateDocumentOptions › produces a stable doc_create entry id for custom-id documents across separate DB instances
#[test]
fn same_id_on_two_devices() {
    let t = tenant();
    let b = second_device(&t);
    let (a, b) = (main_db(&t), main_db(&b));
    let (mut one, mut two) = (a.create_doc(named("appsettings")).unwrap(), b.create_doc(named("appsettings")).unwrap());
    let first = |db: &Db| metas(db, "appsettings").iter().map(|m| m.id.clone()).collect::<Vec<_>>();
    assert_eq!(first(&a).len(), 1);
    assert_eq!(first(&a), first(&b));
    a.change(&mut one, &[("fromA", json!("hello-from-A"))]).unwrap();
    b.change(&mut two, &[("fromB", json!("hello-from-B"))]).unwrap();
    pull(&b, &a);
    pull(&a, &b);
    let both = json!({ "fromA": "hello-from-A", "fromB": "hello-from-B" });
    assert_eq!(read(&a, "appsettings"), both);
    assert_eq!(read(&b, "appsettings"), both);
}

// ts: CreateDocumentOptions › preserves the legacy createEncryptedDocument behavior via the decryptionKeyId option
// ts: CreateDocumentOptions › preserves the legacy createDocumentWithSigningKey behavior via signingKeyPair/signingKeyPassword
// ts: CreateDocumentOptions › rejects partial signing-key options
// ts: CreateDocumentOptions › still rejects custom-id creation in admin-only databases when the current user isn't admin
#[test]
fn other_keys() {
    let mut keys = bag();
    keys.set(T, "team-key", vec![7; 32], None).unwrap();
    let t = Tenant::open(T, admin_pem(), &people().me, PW, keys, None).unwrap();
    t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
    let db = main_db(&t);
    let team = db.create_doc(NewDoc { key_id: Some("team-key"), ..Default::default() }).unwrap();
    assert_eq!(team.key_id(), "team-key");
    assert_eq!(db.get(&team.id).unwrap().key_id(), "team-key");
    assert!(db.create_doc(NewDoc { key_id: Some("unknown"), ..Default::default() }).is_err());

    let signed = db.create_doc(NewDoc { signer: Some(&people().admin_key), ..Default::default() }).unwrap();
    assert_eq!(signed.key_id(), DEFAULT_KEY);
    assert_eq!(metas(&db, &signed.id)[0].created_by_public_key, admin_pem());
    // Only an unlocked key can sign, so there are no halves to mix up.
    assert!(people().admin.unlock("").is_err());

    let directory = t.open_db("directory").unwrap();
    let new = || NewDoc { key_id: Some(PUBLIC_INFOS_KEY), ..named("direntry") };
    assert!(why(directory.create_doc(new())).contains("admin"));
    assert!(directory.find("direntry").unwrap().is_none());
    directory.create_doc(NewDoc { signer: Some(&people().admin_key), ..new() }).unwrap();
}

// ts: CustomIdInitialChange › is a non-empty Uint8Array
// ts: CustomIdInitialChange › decodes to the expected hash, actor, time, and deps
// ts: CustomIdInitialChange › performs exactly one op that creates the empty `_attachments` list
// ts: CustomIdInitialChange › loads into a fresh Automerge document with the empty MindooDoc shape
// ts: CustomIdInitialChange › merges deterministically when applied into independent replicas
#[test]
fn first_change_of_chosen_ids() {
    const HASH: &str = "b55efb45769e62bff921fd6f4fbb325a446d788ded077ec2a625c32e7631a190";
    let t = tenant();
    let db = main_db(&t);
    let mut doc = db.create_doc(named("appsettings")).unwrap();
    let change = doc.am.get_changes(&[]).pop().unwrap();
    assert!(!change.raw_bytes().is_empty());
    assert_eq!((change.hash().to_string().as_str(), change.actor_id().to_string().as_str()), (HASH, "00000000000000c0"));
    assert_eq!((change.seq(), change.start_op().get(), change.timestamp(), change.deps().len()), (1, 1, 0, 0));
    assert_eq!(change.len(), 1);
    assert_eq!(doc.to_json().unwrap(), json!({ "_attachments": [] }));

    let mut a = AutoCommit::load(change.raw_bytes()).unwrap();
    let mut b = AutoCommit::new();
    b.apply_changes([change]).unwrap();
    a.merge(&mut b).unwrap();
    for am in [&mut a, &mut b] {
        assert_eq!(am.get_heads().iter().map(ToString::to_string).collect::<Vec<_>>(), [HASH]);
        assert_eq!(am.keys(automerge::ROOT).collect::<Vec<_>>(), ["_attachments"]);
    }
}

// ts: IdPrefix › accepts prefixes matching DOC_ID_PREFIX_REGEX
// ts: IdPrefix › rejects invalid idPrefix %j
// ts: IdPrefix › rejects id and idPrefix together
// ts: IdPrefix › rejects invalid inputs in createDocuments before any write
// ts: IdPrefix › rejects uppercase custom document ids
// ts: IdPrefix › generates ids of the form <prefix>_<24-char-objectid>
// ts: IdPrefix › creates exactly ONE store entry with initialValues baked into the doc_create
// ts: IdPrefix › creates one store entry per document on the bulk path as well
// ts: IdPrefix › generates lexicographically increasing ids for consecutive creates with the same prefix
// ts: IdPrefix › still generates plain (unprefixed) sortable ObjectId ids by default
#[test]
fn id_prefixes() {
    let t = tenant();
    let db = main_db(&t);
    fn prefix(p: &str) -> NewDoc<'_> {
        NewDoc { id_prefix: Some(p), ..Default::default() }
    }
    let hex = |s: &str| s.len() == 24 && s.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f'));
    for bad in ["", "1cls", "cls_", "with_underscore", "abcdefghijk", "über", "a-b", "a.b", "Z9", "Cls"] {
        assert!(why(db.create_doc(prefix(bad))).contains("invalid idPrefix"), "{bad}");
    }
    assert!(why(db.create_doc(NewDoc { id: Some("appsettings"), ..prefix("cls") })).contains("mutually exclusive"));
    assert!(why(db.create_docs(&[prefix("ok"), prefix("not_ok")])).contains("invalid idPrefix"));
    assert!(why(db.create_docs(&[NewDoc { id: Some("fixed"), ..prefix("cls") }])).contains("mutually exclusive"));
    assert!(why(db.create_doc(named("AppSettings"))).contains("Custom document IDs must match"));
    assert!(all_ids(&db).is_empty());
    for good in ["a", "cls", "term", "z9", "abcdefghij"] {
        let id = db.create_doc(prefix(good)).unwrap().id;
        assert!(id.strip_prefix(good).and_then(|r| r.strip_prefix('_')).is_some_and(hex), "{id}");
        assert_eq!(db.get(&id).unwrap().id, id);
    }

    let v = json!({ "type": "classGroup", "name": "5b" });
    let doc = db.create_doc(NewDoc { values: values(v.clone()), ..prefix("cls") }).unwrap();
    let entries = metas(&db, &doc.id);
    assert_eq!((entries.len(), entries[0].entry_type.as_str(), entries[0].dependency_ids.len()), (1, "doc_create", 0));
    assert!(entries[0].id.starts_with(&format!("{}_d_0_", doc.id)), "{}", entries[0].id);
    assert_eq!(read(&db, &doc.id), v);
    let two = db.create_docs(&["A", "B"].map(|n| NewDoc { values: values(json!({ "name": n })), ..prefix("cls") })).unwrap();
    assert!(two[0].id != two[1].id && two.iter().all(|d| metas(&db, &d.id).len() == 1));

    let ids: Vec<String> = (0..5).map(|_| db.create_doc(prefix("sort")).unwrap().id).collect();
    assert!(ids.is_sorted());
    let plain: Vec<String> = (0..2).map(|_| db.create_doc(NewDoc::default()).unwrap().id).collect();
    assert!(plain[0] != plain[1] && plain.iter().all(|id| hex(id)));

    // Listings by prefix.
    assert_eq!(db.doc_ids(&["sort"]).unwrap(), ids);
    assert_eq!(db.doc_ids(&["cls_", "sort"]).unwrap().len(), 4 + 5);
    assert_eq!(db.doc_ids(&["so"]).unwrap(), Vec::<String>::new());
    assert_eq!(db.doc_ids(&["_"]).unwrap().len(), all_ids(&db).len());
}

// ts: IdPrefix › syncs prefix-created documents to another replica
// ts: AssumeUniqueId › syncs flag-created documents to another replica
#[test]
fn new_documents_on_two_devices() {
    let t = tenant();
    let b = second_device(&t);
    let (a, b) = (main_db(&t), main_db(&b));
    let v = json!({ "type": "learner", "name": "Kim" });
    let prefixed = NewDoc { id_prefix: Some("cls"), values: values(v.clone()), ..Default::default() };
    let unique = NewDoc { assume_unique_id: true, values: values(v.clone()), ..named("lrn_syncme0011223344556677") };
    for new in [prefixed, unique] {
        let id = a.create_doc(new).unwrap().id;
        pull(&b, &a);
        assert_eq!(read(&b, &id), v);
        b.change(&mut b.get(&id).unwrap(), &[("fromB", json!("hello-from-B"))]).unwrap();
        pull(&a, &b);
        assert_eq!(read(&a, &id), json!({ "type": "learner", "name": "Kim", "fromB": "hello-from-B" }));
    }
}

// ts: AssumeUniqueId › rejects assumeUniqueId without a caller-provided id
// ts: AssumeUniqueId › still rejects initialValues with a custom id WITHOUT the flag (single create)
// ts: AssumeUniqueId › keeps the caller id and creates exactly ONE store entry with initialValues baked in
// ts: AssumeUniqueId › bulk-creates cross-referencing documents with one entry each and stable ids
// ts: AssumeUniqueId › keeps the two-entry convergent behavior on the bulk path WITHOUT the flag
// ts: AssumeUniqueId › is idempotent: re-creating the same id returns the existing doc without a new entry
#[test]
fn unique_ids() {
    let t = tenant();
    let db = main_db(&t);
    let flag = || NewDoc { assume_unique_id: true, ..Default::default() };
    let needs = "assumeUniqueId requires a caller-provided id";
    assert!(why(db.create_doc(flag())).contains(needs));
    assert!(why(db.create_doc(NewDoc { id_prefix: Some("cls"), ..flag() })).contains(needs));
    assert!(why(db.create_docs(&[flag()])).contains(needs));
    let fixed = NewDoc { values: values(json!({ "name": "x" })), ..named("lrn_fixedid1") };
    assert!(why(db.create_doc(fixed)).contains("initialValues is not supported together with a custom id"));

    let id = "lrn_a1b2c3d4e5f60718293a4b5c";
    let kim = |name: &str| NewDoc { id: Some(id), values: values(json!({ "type": "learner", "name": name })), ..flag() };
    assert_eq!(db.create_doc(kim("Kim")).unwrap().id, id);
    assert_eq!(db.create_doc(kim("second")).unwrap().get("name").unwrap(), Some(json!("Kim")));
    let entries = metas(&db, id);
    assert_eq!((entries.len(), entries[0].dependency_ids.len()), (1, 0));
    assert!(entries[0].id.starts_with(&format!("{id}_d_0_")));
    assert_eq!(read(&db, id), json!({ "type": "learner", "name": "Kim" }));

    let class = "cls_0f1e2d3c4b5a690817263544";
    let learners = ["lrn_00112233445566778899aabb", "lrn_ffeeddccbbaa998877665544"];
    let mut new = vec![NewDoc { id: Some(class), values: values(json!({ "name": "5b", "learnerIds": learners })), ..flag() }];
    new.extend(learners.iter().map(|id| NewDoc { id: Some(id), values: values(json!({ "classGroupIds": [class] })), ..flag() }));
    let docs = db.create_docs(&new).unwrap();
    assert_eq!(docs.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), [class, learners[0], learners[1]]);
    assert!(docs.iter().all(|d| metas(&db, &d.id).len() == 1));
    assert_eq!(read(&db, class)["learnerIds"], json!(learners));
    assert_eq!(read(&db, learners[0])["classGroupIds"], json!([class]));

    db.create_docs(&[NewDoc { values: values(json!({ "name": "settings" })), ..named("cfg_convergentbulkdoc") }]).unwrap();
    assert_eq!(metas(&db, "cfg_convergentbulkdoc").len(), 2);
}

// ts: BulkDocumentOperations › creates many uuid7 documents with initial values in one batch
// ts: BulkDocumentOperations › creates custom-id documents WITH initialValues in one batch (bulk-only extension)
// ts: BulkDocumentOperations › keeps custom-id documents mergeable with single-create replicas (shared seed ancestry)
// ts: BulkDocumentOperations › is idempotent for existing custom ids and applies initialValues as follow-up change
// ts: BulkDocumentOperations › ignores reserved/internal field names and undefined values in bulk initialValues
// ts: BulkDocumentOperations › rejects the whole batch on an invalid custom id without writing anything
// ts: BulkDocumentOperations › returns an empty array for an empty batch
// ts: BulkDocumentOperations › survives a fresh reload of the database (entries fully persisted)
#[test]
fn create_many() {
    let t = tenant();
    let db = main_db(&t);
    let notes: Vec<NewDoc> = (0..25).map(|i| with(json!({ "title": format!("Note {i}"), "position": i }))).collect();
    let docs = db.create_docs(&notes).unwrap();
    assert!(docs.iter().enumerate().all(|(i, d)| d.get("position").unwrap() == Some(json!(i))));
    assert_eq!(read(&db, &docs[7].id), json!({ "title": "Note 7", "position": 7 }));
    let ids = all_ids(&db);
    assert!(ids.len() == 25 && docs.iter().all(|d| ids.contains(&d.id)));

    let fixed = |id, v| NewDoc { values: values(v), ..named(id) };
    let docs =
        db.create_docs(&[fixed("bulksettings", json!({ "theme": "dark" })), fixed("bulkprofile", json!({ "name": "ACME" }))]).unwrap();
    assert_eq!((docs[0].id.as_str(), docs[1].get("name").unwrap()), ("bulksettings", Some(json!("ACME"))));
    assert_eq!(read(&db, "bulksettings"), json!({ "theme": "dark" }));
    assert_eq!(db.create_doc(named("bulksettings")).unwrap().get("theme").unwrap(), Some(json!("dark")));
    // The shared first change, then the values.
    let first = metas(&db, "bulksettings").into_iter().find(|m| m.entry_type == "doc_create").unwrap();
    assert!(first.id.ends_with("b55efb45769e62bff921fd6f4fbb325a446d788ded077ec2a625c32e7631a190"));

    db.create_docs(&[fixed("bulksettings", json!({ "extra": "value" }))]).unwrap();
    assert_eq!(read(&db, "bulksettings"), json!({ "theme": "dark", "extra": "value" }));

    let reserved = json!({ "_attachments": ["malicious"], "_private": 1, "ok": "yes" });
    let docs = db.create_docs(&[with(reserved.clone()), fixed("undefinedvalues", reserved)]).unwrap();
    assert_eq!(docs[0].to_json().unwrap(), json!({ "_attachments": [], "ok": "yes" }));
    assert_eq!(read(&db, "undefinedvalues"), json!({ "ok": "yes" }));

    let before = all_ids(&db).len();
    assert!(why(db.create_docs(&[with(json!({ "a": 1 })), named("invalid id with spaces")])).contains("invalid document id"));
    assert_eq!(all_ids(&db).len(), before);
    assert!(db.create_docs(&[]).unwrap().is_empty());

    let dir = TempDir::new();
    let write = |t: &Tenant| {
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let new = [fixed("reloadcheck", json!({ "v": 42 })), with(json!({ "v": 43 }))];
        main_db(t).create_docs(&new).unwrap()[1].id.clone()
    };
    let id = write(&open_in(Some(dir.0.clone())));
    let t = open_in(Some(dir.0.clone()));
    assert_eq!((read(&main_db(&t), "reloadcheck"), read(&main_db(&t), &id)), (json!({ "v": 42 }), json!({ "v": 43 })));
}

// ts: BulkDocumentOperations › bulk-deletes documents in one batch and skips missing/deleted ones
// ts: BulkDocumentOperations › bulk-deleted documents can be undeleted again
#[test]
fn delete_many() {
    let t = tenant();
    let db = main_db(&t);
    let docs = db.create_docs(&(0..10).map(|i| with(json!({ "n": i }))).collect::<Vec<_>>()).unwrap();
    let mut ids: Vec<&str> = docs.iter().map(|d| d.id.as_str()).collect();
    db.delete(ids[3]).unwrap();
    ids.push("00000000-0000-0000-0000-000000000000");
    db.delete_all(&ids).unwrap();
    ids.pop();
    assert!(all_ids(&db).is_empty());
    let gone = deleted_ids(&db);
    assert!(gone.len() == 10 && ids.iter().all(|id| gone.iter().any(|g| g == id)));
    assert_eq!(metas(&db, ids[3]).len(), 2);
    db.undelete(ids[0]).unwrap();
    assert_eq!(read(&db, ids[0]), json!({ "n": 0 }));
}

// ts: DocumentLifecycle › deletes non-destructively and restores the same body on undelete
// ts: DocumentLifecycle › supports repeated delete and undelete cycles
// ts: DocumentLifecycle › is idempotent when undeleting a live document
// ts: DocumentLifecycle › throws when undeleting an unknown document
// ts: DocumentLifecycle › uses createDocument({ id }) to resurrect tombstoned custom-id documents
#[test]
fn delete_and_restore() {
    let t = tenant();
    let db = main_db(&t);
    let v = json!({ "title": "Keep me", "nested": { "value": 42 } });
    let id = db.create_doc(with(v.clone())).unwrap().id;
    let before = db.get(&id).unwrap().last_modified;
    pause();
    db.undelete(&id).unwrap();
    assert_eq!(metas(&db, &id).len(), 1);

    db.delete(&id).unwrap();
    assert_eq!(deleted_ids(&db), std::slice::from_ref(&id));
    let e = db.get(&id).err().unwrap();
    assert!(e.to_string().contains("deleted"));
    assert_eq!(e.downcast_ref(), Some(&Gone::Deleted(id.clone())));
    assert!(db.find(&id).unwrap().is_none());
    let snapshot = db.get_at(&id, i64::MAX).unwrap().unwrap();
    assert!(snapshot.deleted && snapshot.last_modified > before);
    let mut body = snapshot.to_json().unwrap();
    body.as_object_mut().unwrap().retain(|k, _| !["_attachments", "_lastModified"].contains(&k.as_str()));
    assert_eq!(body, v);
    assert!(!db.get_at(&id, before).unwrap().unwrap().deleted);
    assert!(db.get_at(&id, before - 1).unwrap().is_none());
    assert!(why(db.delete(&id)).contains("already deleted"));

    db.undelete(&id).unwrap();
    assert_eq!(read(&db, &id), v);
    assert!(all_ids(&db).contains(&id) && deleted_ids(&db).is_empty());
    db.delete(&id).unwrap();
    db.undelete(&id).unwrap();
    assert_eq!(read(&db, &id), v);
    assert_eq!(metas(&db, &id).len(), 5);

    assert!(why(db.undelete("MissingDoc")).contains("not found"));
    assert!(why(db.delete("MissingDoc")).contains("not found"));
    db.create_doc(named("appsettings")).unwrap();
    db.change(&mut db.get("appsettings").unwrap(), &[("theme", json!("dark"))]).unwrap();
    db.delete("appsettings").unwrap();
    let back = db.create_doc(named("appsettings")).unwrap();
    assert!(!back.deleted && back.get("theme").unwrap() == Some(json!("dark")));
}

// ts: DocumentLifecycle › resolves concurrent lifecycle terminals by latest createdAt
#[test]
fn restored_on_the_other_device() {
    let t = tenant();
    let b = second_device(&t);
    let (a, b) = (main_db(&t), main_db(&b));
    a.create_doc(named("sharedlifecycle")).unwrap();
    pull(&b, &a);
    a.delete("sharedlifecycle").unwrap();
    pull(&b, &a);
    pause();
    b.undelete("sharedlifecycle").unwrap();
    pull(&a, &b);
    assert!(!a.get("sharedlifecycle").unwrap().deleted);

    // Two that do not know each other: the newer one counts, on both sides.
    a.delete("sharedlifecycle").unwrap();
    pull(&b, &a);
    b.undelete("sharedlifecycle").unwrap();
    pause();
    let mut old = a.get_at("sharedlifecycle", i64::MAX).unwrap().unwrap();
    assert!(old.deleted);
    a.change(&mut old, &[("x", json!(1))]).expect_err("deleted here");
    pull(&a, &b);
    pull(&b, &a);
    assert_eq!((all_ids(&a), all_ids(&b)), (vec!["sharedlifecycle".to_string()], vec!["sharedlifecycle".to_string()]));
}

// ts: ConcurrentChangeDelete › deletes on both replicas and keeps the edit (sync $order, edit after delete: $editAfterDelete)
#[test]
fn edit_against_delete() {
    let t = tenant();
    let b = second_device(&t);
    let (editor, deleter) = (main_db(&t), main_db(&b));
    for (editor_first, edit_after_delete) in [(true, false), (false, false), (true, true), (false, true)] {
        let id = editor.create_doc(with(json!({ "title": "Original", "status": "draft" }))).unwrap().id;
        pull(&deleter, &editor);
        let edit = || {
            let new = [("title", json!("Edited")), ("note", json!("added while deleting"))];
            editor.change(&mut editor.get(&id).unwrap(), &new).unwrap()
        };
        if edit_after_delete {
            deleter.delete(&id).unwrap();
            pause();
            edit();
        } else {
            edit();
            pause();
            deleter.delete(&id).unwrap();
        }
        let mut order = [(&deleter, &editor), (&editor, &deleter)];
        if !editor_first {
            order.reverse();
        }
        order.iter().for_each(|(to, from)| pull(to, from));

        let v = json!({ "title": "Edited", "status": "draft", "note": "added while deleting" });
        for db in [&editor, &deleter] {
            assert!(!all_ids(db).contains(&id) && deleted_ids(db).contains(&id));
            assert!(why(db.get(&id)).contains("deleted"));
            let snapshot = db.get_at(&id, i64::MAX).unwrap().unwrap();
            assert!(snapshot.deleted);
            assert!(["title", "status", "note"].iter().all(|f| snapshot.get(*f).unwrap().as_ref() == Some(&v[f])));
            let mut kinds: Vec<_> = metas(db, &id).into_iter().map(|m| m.entry_type).collect();
            kinds.sort();
            assert_eq!(kinds, ["doc_change", "doc_create", "doc_delete"]);
        }
        deleter.undelete(&id).unwrap();
        assert_eq!(read(&deleter, &id), v);
        pull(&editor, &deleter);
        assert_eq!(read(&editor, &id), v);
    }
}

// ts: ChangeDocOptions › signs with the current user's key when options are omitted or empty
// ts: ChangeDocOptions › signs with signingKeyPair from the options
// ts: ChangeDocOptions › deprecated changeDocWithSigningKey signs like changeDoc with options
// ts: ChangeDocOptions › rejects %s without running the callback or writing
// ts: ChangeDocOptions › rejects a wrong signingKeyPassword without writing a change
#[test]
fn who_signs_a_change() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = db.create_doc(with(json!({ "title": "start" }))).unwrap();
    let signer = |db: &Db, id: &str| metas(db, id).pop().unwrap().created_by_public_key;
    pause();
    db.edit(&mut doc, |d| d.set("title", "mine")).unwrap();
    assert_eq!(signer(&db, &doc.id), people().me.user_signing_key_pair.public_key);
    pause();
    db.edit_with(&people().admin_key, &mut doc, |d| d.set("title", "by admin")).unwrap();
    assert_eq!(signer(&db, &doc.id), admin_pem());
    assert_eq!(read(&db, &doc.id), json!({ "title": "by admin" }));

    // A change needs an unlocked key: without the right password there is none, and
    // nothing gets as far as the callback.
    let ran = AtomicBool::new(false);
    for password in ["", "wrong-password"] {
        let r = people().admin.unlock(password).and_then(|who| {
            db.edit_with(&who, &mut doc, |d| {
                ran.store(true, Ordering::Relaxed);
                d.set("title", "must not be written")
            })
        });
        assert!(r.is_err());
    }
    assert!(!ran.load(Ordering::Relaxed));
    assert_eq!(metas(&db, &doc.id).len(), 3);
    assert_eq!(read(&db, &doc.id), json!({ "title": "by admin" }));
}

// ts: ChangeDocOptions › does not build the next change on a change that failed to persist
#[test]
fn a_failed_write_leaves_no_trace() {
    let dir = TempDir::new();
    // Not encrypted, so that the test can get at the file.
    let plain = mindoodb_core::store::SqliteStores::plain(dir.0.clone());
    let t = open_in(Some(dir.0.clone())).with_stores(Box::new(plain));
    t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
    let db = main_db(&t);
    let mut doc = db.create_doc(with(json!({ "title": "start" }))).unwrap();
    // The disk refuses.
    let files = walk(&dir.0);
    let file =
        files.iter().find(|f| f.to_string_lossy().contains("main") && f.extension().is_some_and(|e| e == "sqlite" || e == "db")).unwrap();
    let raw = rusqlite::Connection::open(file).unwrap();
    raw.execute_batch("CREATE TRIGGER full BEFORE INSERT ON entries BEGIN SELECT RAISE(ABORT, 'disk full'); END").unwrap();
    let base = doc.heads();
    assert!(db.edit(&mut doc, |d| d.set("title", "never persisted")).is_err());
    assert!(db.delete(&doc.id).is_err());
    assert_eq!(doc.heads(), base);
    raw.execute_batch("DROP TRIGGER full").unwrap();

    db.edit(&mut doc, |d| d.set("other", "persisted")).unwrap();
    let entries = metas(&db, &doc.id);
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().flat_map(|m| &m.dependency_ids).all(|d| entries.iter().any(|m| m.id == *d)));
    assert_eq!(read(&db, &doc.id), json!({ "title": "start", "other": "persisted" }));
}
fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let all = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path());
    all.flat_map(|p| if p.is_dir() { walk(&p) } else { vec![p] }).collect()
}

// ts: ChangeDocOptions › throws DocumentDeletedError for a deleted document without running the callback
// ts: ChangeDocOptions › throws DocumentNotFoundError for a document the database does not hold
// ts: ChangeDocOptions › rejects changes in a read-only time travel snapshot
// ts: ChangeDocOptions › propagates an error thrown %s and writes nothing
#[test]
fn refused_changes() {
    let t = tenant();
    let db = main_db(&t);
    let never = |_: &mut mindoodb_core::edit::Draft| panic!("must not run");
    let mut doc = db.create_doc(with(json!({ "title": "start" }))).unwrap();
    let r = db.edit(&mut doc, |d| {
        d.set("title", "draft")?;
        anyhow::bail!("boom")
    });
    assert_eq!(why(r), "boom");
    assert_eq!(metas(&db, &doc.id).len(), 1);
    assert_eq!(doc.get("title").unwrap(), Some(json!("start")));
    db.edit(&mut doc, |d| d.set("title", "after")).unwrap();
    assert_eq!(read(&db, &doc.id), json!({ "title": "after" }));

    pause();
    let past = t.open_db_at("main", mindoodb_core::now_ms() + 1).unwrap();
    assert!(why(past.edit(&mut past.get(&doc.id).unwrap(), never)).contains("read-only mode"));

    // The copy in hand does not know yet that it was deleted.
    db.delete(&doc.id).unwrap();
    let e = db.edit(&mut doc, never).unwrap_err();
    assert_eq!(e.downcast_ref(), Some(&Gone::Deleted(doc.id.clone())));

    let mut foreign = t.open_db("other-db").unwrap().create_doc(NewDoc::default()).unwrap();
    let e = db.edit(&mut foreign, never).unwrap_err();
    assert_eq!(e.downcast_ref(), Some(&Gone::NotFound(foreign.id.clone())));
    assert!(!all_ids(&db).contains(&foreign.id));
}

// ts: ChangeDocOptions › reads its own pending writes and deletions
// ts: ChangeDocOptions › lets the last of set and delete on the same field win
// ts: ChangeDocOptions › writes an entry and bumps lastModified for an empty callback
#[test]
fn inside_a_change() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = db.create_doc(with(json!({ "title": "start", "old": 1, "a": 1, "b": 1 }))).unwrap();
    db.edit(&mut doc, |d| {
        d.set("title", "new")?;
        assert_eq!(d.get("title")?, Some(json!("new")));
        d.remove("old")?;
        assert_eq!(d.get("old")?, None);
        assert!(d.data()?.get("old").is_none());
        d.set("a", 2)?;
        d.remove("a")?;
        d.remove("b")?;
        d.set("b", 2)
    })
    .unwrap();
    assert_eq!(read(&db, &doc.id), json!({ "title": "new", "b": 2 }));

    let (entries, before) = (metas(&db, &doc.id).len(), doc.last_modified);
    pause();
    db.edit(&mut doc, |_| Ok(())).unwrap();
    assert_eq!(metas(&db, &doc.id).len(), entries + 1);
    assert!(db.get(&doc.id).unwrap().last_modified > before);
    // Even many in one millisecond are changes of their own.
    for _ in 0..20 {
        db.edit(&mut doc, |_| Ok(())).unwrap();
    }
    assert_eq!(metas(&db, &doc.id).len(), entries + 21);
}

/// Clocks differ: the past holds nothing that builds on something later.
#[test]
fn the_past_is_complete() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = db.create_doc(with(json!({ "n": 0 }))).unwrap();
    db.edit(&mut doc, |d| d.set("n", 1)).unwrap();
    db.edit(&mut doc, |d| d.set("n", 2)).unwrap();
    let ids: Vec<String> = metas(&db, &doc.id).into_iter().map(|m| m.id).collect();
    let mut entries = db.store().get(&ids).unwrap();
    let first = entries.iter().find(|e| e.meta.entry_type == "doc_create").unwrap().meta.id.clone();
    let now = mindoodb_core::now_ms();
    for e in entries.iter_mut().filter(|e| e.meta.dependency_ids == [first.clone()]) {
        e.meta.created_at = now + 3_600_000;
        e.sign(&people().me.unlock(PW).unwrap()).unwrap();
    }
    let other = t.open_db("other").unwrap();
    other.store().put(&entries).unwrap();
    assert_eq!(read(&other, &doc.id), json!({ "n": 2 }));
    let n = |at| other.get_at(&doc.id, at).unwrap().unwrap().get("n").unwrap();
    assert_eq!((n(now), n(now + 3_600_000)), (Some(json!(0)), Some(json!(2))));
}
