//! Databases as a whole: kept in memory only, narrowed to some ids, with documents that
//! cannot be read, and single encrypted fields. Counterpart of the TypeScript suites
//! EphemeralDatabase, IdPrefixFiltering, InaccessibleDocumentCount and EncryptedFields.
mod common;
use common::*;
use mindoodb_core::copy::CopyOptions;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::fields;
use mindoodb_core::keys::DEFAULT_KEY;
use mindoodb_core::Tenant;
use serde_json::json;
use std::path::Path;

// ---- EphemeralDatabase

fn on_disk(dir: &Path) -> Tenant {
    open_in(Some(dir.to_path_buf()))
}
fn new_on_disk(dir: &Path) -> Tenant {
    let t = on_disk(dir);
    t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
    t
}
fn doc_ids(db: &Db) -> Vec<String> {
    db.doc_ids(&[]).unwrap()
}

// ts: EphemeralDatabase › get their own stores, apart from the live database of the same id
#[test]
fn an_ephemeral_database_is_another() {
    let t = tenant();
    let live = t.open_db("mailbox").unwrap();
    let kept = live.create(None, &[]).unwrap().id;
    let ephemeral = t.open_ephemeral_db("mailbox").unwrap();
    assert!(ephemeral.is_ephemeral() && !live.is_ephemeral() && !ephemeral.is_same(&live));
    assert!(doc_ids(&ephemeral).is_empty());
    let deposited = ephemeral.create(None, &[]).unwrap().id;
    assert_eq!(doc_ids(&t.open_ephemeral_db("mailbox").unwrap()), vec![deposited.clone()]);
    assert_eq!(doc_ids(&t.open_db("mailbox").unwrap()), vec![kept.clone()]);
    assert!(t.open_db("mailbox").unwrap().is_same(&live));
    // A copy from one to the other is one between databases.
    let copy = ephemeral.copy_doc(&deposited, &live, &CopyOptions { history: true, ..Default::default() }).unwrap().doc_id;
    assert_eq!(live.doc_ids(&[]).unwrap().len(), 2);
    ephemeral.purge(&deposited).unwrap();
    assert!(live.get(&copy).is_ok() && live.get(&kept).is_ok());
}

// ts: EphemeralDatabase › persist no derived cache
#[test]
fn an_ephemeral_database_writes_no_files() {
    let dir = Dir::new("ephemeral");
    let t = new_on_disk(&dir.0);
    t.open_db("notes").unwrap().create(None, &[]).unwrap();
    let files = || {
        let mut all: Vec<_> = std::fs::read_dir(&dir.0).unwrap().map(|e| e.unwrap().file_name()).collect();
        all.sort();
        all
    };
    let before = files();
    assert!(before.iter().any(|f| f == "notes"));
    let ephemeral = t.open_ephemeral_db("outgoing-copy").unwrap();
    let mut doc = ephemeral.create(None, &[]).unwrap();
    ephemeral.edit(&mut doc, |d| d.add_attachment("a", "b", &[1; 200_000][..]).map(|_| ())).unwrap();
    let file = doc.attachments().unwrap().remove(0).attachment_id;
    assert_eq!(ephemeral.read_attachment(&doc, &file).unwrap().len(), 200_000);
    assert_eq!(files(), before);
}

// ts: EphemeralDatabase › closeDB with ephemeral drops the instance; the next open starts empty
#[test]
fn closing_an_ephemeral_database() {
    let t = tenant();
    let first = t.open_ephemeral_db("mailbox").unwrap();
    first.create(None, &[]).unwrap();
    assert!(t.open_ephemeral_db("mailbox").unwrap().is_same(&first));
    assert!(t.close_ephemeral_db("mailbox"));
    assert!(!t.close_ephemeral_db("mailbox"));
    let second = t.open_ephemeral_db("mailbox").unwrap();
    assert!(!second.is_same(&first) && doc_ids(&second).is_empty());
    // What is written to the old one would be lost.
    assert!(why(first.create(None, &[])).contains("closed"));
}

// ts: EphemeralDatabase › closeDB with ephemeral leaves the live database open
#[test]
fn closing_the_ephemeral_one_only() {
    let t = tenant();
    let live = t.open_db("mailbox").unwrap();
    assert!(!t.close_ephemeral_db("mailbox"));
    assert!(t.open_db("mailbox").unwrap().is_same(&live));
    // Here the live one is in memory as well, and not meant to go away.
    assert!(why(t.close_db("mailbox")).contains("only in memory"));
}

// ts: EphemeralDatabase › closeDB flushes a live database's cache and reopens it from there
#[test]
fn closing_a_live_database() {
    let dir = Dir::new("close");
    let t = new_on_disk(&dir.0);
    let live = t.open_db("notes").unwrap();
    let ephemeral = t.open_ephemeral_db("notes").unwrap();
    let doc = live.create(None, &[("title", json!("survives the close"))]).unwrap();
    assert!(t.close_db("notes").unwrap());
    assert!(!t.close_db("notes").unwrap());
    assert!(t.open_ephemeral_db("notes").unwrap().is_same(&ephemeral));
    let again = t.open_db("notes").unwrap();
    assert!(!again.is_same(&live));
    assert_eq!(again.get(&doc.id).unwrap().get("title").unwrap(), Some(json!("survives the close")));
    // Two that number arrivals on their own would get in each other's way.
    assert!(why(live.create(None, &[])).contains("closed"));
    again.create(None, &[]).unwrap();
}

// ts: EphemeralDatabase › closeDB refuses the directory
#[test]
fn the_directory_stays_open() {
    assert!(why(tenant().close_db("directory")).contains("directory"));
}

// Time travel cannot even be asked for: it is a way to open the live database.
// ts: EphemeralDatabase › are refused for time travel and the directory
#[test]
fn no_ephemeral_directory() {
    let t = tenant();
    assert!(why(t.open_ephemeral_db("directory")).contains("ephemeral"));
    assert!(!t.open_db_at("notes", 1).unwrap().is_ephemeral());
}

// ---- IdPrefixFiltering

struct Mixed {
    cls: Vec<String>,
    stu: String,
    classroom: String,
}
fn mixed(db: &Db) -> Mixed {
    let new = |prefix| db.create_doc(NewDoc { id_prefix: Some(prefix), ..Default::default() }).unwrap().id;
    let (a, stu, b, classroom) = (new("cls"), new("stu"), new("cls"), new("classroom"));
    let mut cls = vec![a, b];
    cls.sort();
    Mixed { cls, stu, classroom }
}
fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}
fn changed(db: &Db, prefixes: &[&str]) -> Vec<String> {
    sorted(db.changes_since(0).unwrap().with_prefixes(prefixes).map(|c| c.unwrap().doc_id).collect())
}

// ts: IdPrefixFiltering › matches on the `<prefix>_` boundary, not a raw startsWith
// ts: IdPrefixFiltering › getAllDocumentIds({ idPrefix }) returns only boundary-matching ids
#[test]
fn listing_by_prefix() {
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    let m = mixed(&db);
    let list = |p: &str| sorted(db.doc_ids(&[p]).unwrap());
    assert_eq!(doc_ids(&db).len(), 4);
    assert_eq!(list("cls"), m.cls);
    assert_eq!(list("stu"), vec![m.stu.clone()]);
    assert_eq!(list("").len(), 4);
    assert!(list("nope").is_empty() && list("cl").is_empty());
    assert!(m.classroom.starts_with("classroom_") && list("classroom") == [m.classroom]);
    // An id that is the prefix, and one that only begins like it.
    for id in ["exact", "exactx_1"] {
        db.create_doc(NewDoc { id: Some(id), ..Default::default() }).unwrap();
    }
    assert_eq!(list("exact"), ["exact"]);
}

// ts: IdPrefixFiltering › getDeletedDocumentIds({ idPrefix }) filters deleted ids by prefix
#[test]
fn listing_deleted_ones_by_prefix() {
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    let m = mixed(&db);
    db.delete(&m.cls[0]).unwrap();
    db.delete(&m.stu).unwrap();
    assert_eq!(db.deleted_doc_ids(&["cls"]).unwrap(), m.cls[..1]);
    assert_eq!(db.deleted_doc_ids(&["stu"]).unwrap(), [m.stu]);
    assert_eq!(db.doc_ids(&["cls"]).unwrap(), m.cls[1..]);
}

// ts: IdPrefixFiltering › iterateChangeMetadataSince(null, { idPrefix }) yields only matching docIds
// ts: IdPrefixFiltering › iterateChangesSince(null, { idPrefix }) yields only matching documents
// ts: IdPrefixFiltering › countChangesSince(null, { idPrefix }) counts only matching changes
// ts: IdPrefixFiltering › tolerates a trailing `_` in idPrefix across reads and iteration
#[test]
fn changes_by_prefix() {
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    let m = mixed(&db);
    assert_eq!(changed(&db, &["cls"]), m.cls);
    let docs = db.changes_since(0).unwrap().with_prefixes(&["cls"]).map(|c| db.get(&c.unwrap().doc_id).unwrap().id).collect();
    assert_eq!(sorted(docs), m.cls);
    let count = |p: &[&str]| changed(&db, p).len();
    assert_eq!([count(&[]), count(&["cls"]), count(&["stu"]), count(&["classroom"]), count(&["cls", "stu"])], [4, 2, 1, 1, 3]);
    for p in ["cls_", "cls__"] {
        assert_eq!((sorted(db.doc_ids(&[p]).unwrap()), changed(&db, &[p])), (m.cls.clone(), m.cls.clone()));
    }
    assert_eq!((db.doc_ids(&["_"]).unwrap().len(), count(&["_"])), (4, 4));
}

// ---- InaccessibleDocumentCount

const PROJECT: &str = "project-key";
/// One document everybody reads and two with a key only the first device has.
fn with_hidden(reader: &Tenant) -> (String, Vec<String>) {
    let t = tenant();
    t.keys().set(T, PROJECT, vec![5; 32], None).unwrap();
    t.register_user(&people().admin_key, &people().other.to_public(), Some("laptop")).unwrap();
    copy_directory(&t, reader);
    let db = t.open_db("projects").unwrap();
    let open = db.create(None, &[("title", json!("Everyone can read this"))]).unwrap().id;
    let hidden = ["Hidden one", "Hidden two"].map(|title| {
        let values = json!({ "title": title }).as_object().unwrap().clone();
        db.create_doc(NewDoc { key_id: Some(PROJECT), values, ..Default::default() }).unwrap().id
    });
    assert_eq!(db.unreadable_docs().unwrap(), 0);
    pull(&reader.open_db("projects").unwrap(), &db);
    (open, hidden.into())
}
fn reader(dir: Option<&Path>) -> Tenant {
    Tenant::open(T, admin_pem(), &people().other, PW, bag(), dir.map(Path::to_path_buf)).unwrap()
}

// ts: InaccessibleDocumentCount › counts documents that were never readable here, which no listing reveals
// ts: InaccessibleDocumentCount › drops back to zero once the key arrives and the documents surface
// ts: InaccessibleDocumentCount › counts a document that loses its key, and forgets it when access returns
#[test]
fn documents_without_a_key() {
    let t = reader(None);
    let (open, hidden) = with_hidden(&t);
    let db = t.open_db("projects").unwrap();
    let hides = || {
        assert_eq!(doc_ids(&db), vec![open.clone()]);
        assert!(db.deleted_doc_ids(&[]).unwrap().is_empty());
        assert_eq!(db.unreadable_docs().unwrap(), 2);
    };
    let shows = || {
        assert_eq!(sorted(doc_ids(&db)), sorted([&hidden[..], std::slice::from_ref(&open)].concat()));
        assert_eq!(db.unreadable_docs().unwrap(), 0);
    };
    hides();
    t.keys().set(T, PROJECT, vec![5; 32], None).unwrap();
    shows();
    t.keys().delete(T, PROJECT);
    hides();
    t.keys().set(T, PROJECT, vec![5; 32], None).unwrap();
    shows();
}

// ts: InaccessibleDocumentCount › survives a restart that skips the visibility scan because the KeyBag is unchanged
// ts: InaccessibleDocumentCount › rebuilds the tally at open for a checkpoint written before it existed
#[test]
fn documents_without_a_key_after_a_restart() {
    let dir = Dir::new("hidden");
    let (open, _) = with_hidden(&reader(Some(&dir.0)));
    // The second time without what was kept of it.
    for _ in 0..2 {
        let t = reader(Some(&dir.0));
        let db = t.open_db("projects").unwrap();
        assert_eq!((doc_ids(&db), db.unreadable_docs().unwrap()), (vec![open.clone()], 2));
        db.summary().unwrap().update().unwrap();
        drop(t);
        std::fs::remove_file(dir.0.join("projects/summary.cache")).unwrap();
    }
}

// ---- EncryptedFields

// ts: EncryptedFields › prefers an explicit override
// ts: EncryptedFields › falls back to the companion field, then the tenant default
// ts: EncryptedFields › honors an explicit key override
// ts: EncryptedFields › resolves the key id from the companion field
#[test]
fn the_key_of_a_field() {
    let named = json!({ "x_encrypted": "aGVsbG8=", "x_encrypted_key": "companion" });
    fn key(data: &serde_json::Value, over: Option<&str>) -> String {
        fields::key_id(data, "x_encrypted", over).to_string()
    }
    assert_eq!([key(&named, Some("override")), key(&named, None), key(&named, Some(" "))], ["override", "companion", "companion"]);
    assert_eq!(key(&json!({}), None), DEFAULT_KEY);
    assert_eq!(key(&json!({ "x_encrypted_key": "   " }), None), DEFAULT_KEY);
    for (over, expected) in [(None, "companion"), (Some("override"), "override")] {
        let read = fields::decrypt(&named, "x_encrypted", over, |sealed, key| {
            assert_eq!(key, expected);
            Ok(sealed.to_vec())
        });
        assert_eq!(read.as_deref(), Some("hello"));
    }
}

// ts: EncryptedFields › decodes base64, decrypts, and utf8-decodes using the default key
// ts: EncryptedFields › returns null when the field is missing or blank
// ts: EncryptedFields › returns null when decryption fails (e.g. key not in key bag)
#[test]
fn encrypted_fields() {
    let t = tenant();
    t.keys().set(T, PROJECT, vec![5; 32], None).unwrap();
    let text = "{\"username\":\"Ada Größe\"}";
    let data = json!({
        "a_encrypted": t.encrypt_field(text, None).unwrap(),
        "b_encrypted": t.encrypt_field(text, Some(PROJECT)).unwrap(),
        "b_encrypted_key": PROJECT,
        "blank_encrypted": "",
        "bad_encrypted": "no base64!",
    });
    let read = |field: &str| t.decrypt_field(&data, field, None);
    assert_eq!([read("a_encrypted"), read("b_encrypted")], [Some(text.to_string()), Some(text.to_string())]);
    let nothing = ["missing_encrypted", "blank_encrypted", "bad_encrypted"].map(read);
    assert_eq!(nothing, [None, None, None]);
    // The wrong key, and one that is not here.
    assert_eq!(t.decrypt_field(&data, "a_encrypted", Some(PROJECT)), None);
    t.keys().delete(T, PROJECT);
    assert_eq!(t.decrypt_field(&data, "b_encrypted", None), None);
    // Without anything to read, no key is asked for.
    assert_eq!(fields::decrypt(&data, "blank_encrypted", None, |_, _| unreachable!()), None);
}
