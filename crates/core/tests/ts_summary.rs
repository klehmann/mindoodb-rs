//! The summary of a database (`DocumentSummaryStore.test.ts` and the smaller suites
//! around it).
mod common;
use common::*;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::expr::field;
use mindoodb_core::summary::extract::{evaluation_doc, extract, field_value};
use mindoodb_core::summary::{Coverage, Position, Progress, Summary, SummaryConfig, UpdateOptions};
use mindoodb_core::{load, value};
use serde_json::{json, Map, Value};
use std::cell::{Cell, RefCell};

const SETUP: &str = "dbsetup";

fn map(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}
/// With a configuration as it is in the setup document.
fn config(v: Value) -> SummaryConfig {
    SummaryConfig::from_json(&v).unwrap()
}
fn fields(data: Value, c: Value) -> Value {
    extract(&map(data), &config(c).resolved()).into()
}
fn create(db: &Db, v: Value) -> String {
    db.create_docs(&[NewDoc { values: map(v), ..Default::default() }]).unwrap().remove(0).id
}
fn change(db: &Db, id: &str, v: Value) {
    let v: Vec<(&str, Value)> = v.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    db.change(&mut db.get(id).unwrap(), &v).unwrap();
}
fn get(s: &Summary, id: &str) -> Value {
    s.get(id).unwrap().map_or(Value::Null, |e| e.fields.into())
}
fn all(s: &Summary) -> Value {
    s.entries().unwrap().into_iter().map(|e| (e.doc_id, Value::Object(e.fields))).collect::<Map<_, _>>().into()
}
/// Stops after the first batch.
fn first_batch(s: &Summary, batch: usize) {
    assert!(!s.update_with(&UpdateOptions { batch, progress: Some(&|_| false), until: None }).unwrap());
}

// ts: DocumentSummaryStore › auto-includes scalar and scalar-array top-level fields
#[test]
fn simple_fields_are_included() {
    let data = json!({
        "name": "Alice", "age": 42, "active": true, "nothing": null, "tags": ["a", "b"],
        "nested": { "deep": 1 }, "mixedArray": [1, { "x": 2 }], "_internal": "hidden"
    });
    assert_eq!(fields(data, json!({})), json!({ "name": "Alice", "age": 42, "active": true, "nothing": null, "tags": ["a", "b"] }));
}

// ts: DocumentSummaryStore › applies the size cap only to auto-included values
#[test]
fn the_cap_is_for_automatic_fields() {
    let big = "x".repeat(50);
    let got =
        fields(json!({ "small": "ok", "bigAuto": big, "bigIncluded": big }), json!({ "maxValueBytes": 20, "include": ["bigIncluded"] }));
    assert_eq!(got, json!({ "small": "ok", "bigIncluded": big }));
    // The same when it is read from a document.
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let id = create(&db, json!({ "small": "ok", "bigAuto": big, "bigIncluded": big, "list": vec![1; 30] }));
    let s = db.summary_with(config(json!({ "maxValueBytes": 20, "include": ["bigIncluded"] }))).unwrap();
    s.update().unwrap();
    assert_eq!(get(&s, &id), json!({ "small": "ok", "bigIncluded": big }));
}

// ts: DocumentSummaryStore › resolves explicit include paths (nested, non-scalar) under their dot-path key
#[test]
fn paths_are_included_whole() {
    let got = fields(
        json!({ "meta": { "owner": "bob" }, "payload": { "rich": [1, 2, 3] }, "name": "x" }),
        json!({ "include": ["meta.owner", "payload"] }),
    );
    assert_eq!(got, json!({ "meta.owner": "bob", "payload": { "rich": [1, 2, 3] }, "name": "x" }));
}

// ts: DocumentSummaryStore › lets exclude win over auto-include and include (covering nested paths)
#[test]
fn excluding_wins() {
    let got = fields(
        json!({ "name": "Alice", "secret": { "inner": "s" }, "meta": { "owner": "bob" } }),
        json!({ "include": ["secret.inner", "meta.owner"], "exclude": ["secret", "name"] }),
    );
    assert_eq!(got, json!({ "meta.owner": "bob" }));
}

// ts: DocumentSummaryStore › reports configuration-level coverage for field paths
#[test]
fn the_configuration_tells_what_is_covered() {
    let c = config(json!({ "include": ["meta.owner"], "exclude": ["secret"] }));
    let covered = ["name", "name.sub", "meta.other", "meta.owner", "meta.owner.deep", "secret", "secret.inner", "_internal"];
    assert_eq!(covered.map(|p| c.covers(p)), [true, false, false, true, true, false, false, false]);
    let c = config(json!({ "autoInclude": false, "include": ["meta.owner"] }));
    assert_eq!(["name", "meta.owner"].map(|p| c.covers(p)), [false, true]);
}

// ts: DocumentSummaryStore › skips encrypted-convention fields in auto-include; explicit include wins
#[test]
fn encrypted_fields_only_on_request() {
    let data = json!({ "name": "Alice", "notes_encrypted": "AAAA-ciphertext", "notes_encrypted_key": "projectKey" });
    assert_eq!(fields(data.clone(), json!({})), json!({ "name": "Alice" }));
    assert_eq!(fields(data, json!({ "include": ["notes_encrypted"] }))["notes_encrypted"], "AAAA-ciphertext");
}

// ts: DocumentSummaryStore › stores a slim _attachments projection (no createdBy/lastChunkId/decryptionKeyId)
// ts: DocumentSummaryStore › omits the attachment projection when disabled, excluded, or empty
#[test]
fn attachments_are_slim() {
    let slim = json!({ "attachmentId": "att-1", "fileName": "report.pdf", "mimeType": "application/pdf", "size": 1234, "createdAt": 111 });
    let mut full = slim.clone();
    for (k, v) in [("createdBy", "-----BEGIN PUBLIC KEY-----"), ("lastChunkId", "chunk-9"), ("decryptionKeyId", "default")] {
        full[k] = v.into();
    }
    let data = json!({ "name": "Alice", "_attachments": [full] });
    assert_eq!(fields(data.clone(), json!({})), json!({ "name": "Alice", "_attachments": [slim] }));
    for off in [json!({ "includeAttachments": false }), json!({ "exclude": ["_attachments"] })] {
        assert_eq!(fields(data.clone(), off), json!({ "name": "Alice" }));
    }
    assert_eq!(fields(json!({ "_attachments": [] }), json!({})), json!({}));
    let read = json!({ "_attachments": [{ "fileName": "scan.png", "extractedText": "words" }] });
    assert_eq!(fields(read, json!({})), json!({ "_attachments": [{ "fileName": "scan.png", "hasExtractedText": true }] }));
}

// ts: DocumentSummaryStore › stores a slim _encryptFor projection (no addedBy/removedBy/keyFingerprint)
// ts: DocumentSummaryStore › keeps the device recipient kind and defaults an unknown kind to user
#[test]
fn readers_are_slim() {
    let data = json!({ "name": "Alice", "_encryptFor": {
        "CN=alice/O=acme": { "kind": "user", "label": "cn=Alice/o=Acme", "addedAt": 111, "addedBy": "-----BEGIN", "keyFingerprint": "fp-alice" },
        "CN=bob/O=acme": { "kind": "user", "label": "cn=Bob/o=Acme", "addedAt": 112, "addedBy": "-----BEGIN", "removedAt": 222, "removedBy": "-----BEGIN" }
    }});
    assert_eq!(
        fields(data, json!({}))["_encryptFor"],
        json!({
            "CN=alice/O=acme": { "kind": "user", "label": "cn=Alice/o=Acme", "addedAt": 111 },
            "CN=bob/O=acme": { "kind": "user", "label": "cn=Bob/o=Acme", "addedAt": 112, "removedAt": 222 }
        })
    );
    let kinds = json!({ "_encryptFor": {
        "fp-laptop": { "kind": "device", "label": "Alice's laptop", "addedAt": 1 }, "CN=carol/O=acme": { "kind": "bogus", "addedAt": 2 }
    }});
    assert_eq!(
        fields(kinds, json!({}))["_encryptFor"],
        json!({ "fp-laptop": { "kind": "device", "label": "Alice's laptop", "addedAt": 1 }, "CN=carol/O=acme": { "kind": "user", "addedAt": 2 } })
    );
}

// ts: DocumentSummaryStore › omits the recipient projection when disabled, excluded, absent, or malformed
// ts: DocumentSummaryStore › resolves recipient paths and lookups on the summary field map
#[test]
fn readers_can_be_left_out_and_looked_up() {
    let data = json!({ "_encryptFor": { "CN=alice/O=acme": { "kind": "user", "addedAt": 1 } } });
    for off in [json!({ "includeRecipients": false }), json!({ "exclude": ["_encryptFor"] })] {
        assert_eq!(fields(data.clone(), off), json!({}));
    }
    for none in [json!({ "_encryptFor": {} }), json!({ "_encryptFor": ["nope"] }), json!({})] {
        assert_eq!(fields(none, json!({})), json!({}));
    }
    let f = map(fields(data.clone(), json!({})));
    assert_eq!(field_value(&f, "_encryptFor"), Some(&data["_encryptFor"]));
    assert_eq!(field_value(&f, "_encryptFor.CN=alice/O=acme"), Some(&json!({ "kind": "user", "addedAt": 1 })));
}

// ts: DocumentSummaryStore › covers managed fields and uncovers ciphertext fields
#[test]
fn managed_fields_are_covered() {
    let covers = |c: Value, p: &str| config(c).covers(p);
    for p in ["_attachments", "_lastModified", "_encryptFor", "_encryptFor.CN=alice/O=acme"] {
        assert!(covers(json!({}), p), "{p}");
    }
    for p in ["notes_encrypted", "notes_encrypted_key"] {
        assert!(!covers(json!({}), p), "{p}");
    }
    assert!(covers(json!({ "include": ["notes_encrypted"] }), "notes_encrypted"));
    assert!(!covers(json!({ "includeAttachments": false }), "_attachments"));
    assert!(!covers(json!({ "includeRecipients": false }), "_encryptFor"));
    assert!(covers(json!({ "includeRecipients": false, "include": ["_encryptFor"] }), "_encryptFor"));
    assert!(!covers(json!({ "exclude": ["_encryptFor"] }), "_encryptFor"));
}

// ts: DocumentSummaryStore › mirrors lastModified as _lastModified in the evaluation doc
// ts: DocumentSummaryStore › expands dot-path keys into nested objects for expression evaluation
#[test]
fn expressions_see_a_document() {
    let doc = |v: Value, at| Value::Object(evaluation_doc(map(v), at));
    assert_eq!(doc(json!({ "name": "x" }), Some(123)), json!({ "name": "x", "_lastModified": 123 }));
    let nested = json!({ "name": "x", "meta": { "owner": "bob" }, "_lastModified": 123 });
    assert_eq!(doc(json!({ "name": "x", "meta.owner": "bob" }), Some(123)), nested);
    let flat = json!({ "name": "x", "meta.owner": "bob", "meta.tags": ["a"] });
    assert_eq!(doc(flat, None), json!({ "name": "x", "meta": { "owner": "bob", "tags": ["a"] } }));
    assert_eq!(doc(json!({ "name": "x" }), None), json!({ "name": "x" }));
}

// ts: DocumentSummaryStore › looks up summary values path-aware (flat dot-key first, then traversal)
#[test]
fn values_are_found_under_both_names() {
    let f = map(json!({ "name": "x", "meta.owner": "bob", "info": { "city": "Berlin" } }));
    let got = ["name", "meta.owner", "info.city", "missing.path"].map(|p| field_value(&f, p).cloned());
    assert_eq!(got, [Some(json!("x")), Some(json!("bob")), Some(json!("Berlin")), None]);
}

// ts: DocumentSummaryStore › sanitizes untyped setup-document values into a SummaryConfig
#[test]
fn nonsense_in_the_setup_is_left_out() {
    for v in [json!(null), json!("nope"), json!([])] {
        assert_eq!(SummaryConfig::from_json(&v), None);
    }
    let c = config(json!({
        "autoInclude": false, "maxValueBytes": 512, "include": ["meta.owner", 42, "tags"], "exclude": "not-an-array",
        "includeAttachments": false, "includeRecipients": false, "unknownProp": true
    }));
    assert_eq!(
        serde_json::to_value(c).unwrap(),
        json!({
            "autoInclude": false, "maxValueBytes": 512, "include": ["meta.owner", "tags"],
            "includeAttachments": false, "includeRecipients": false
        })
    );
}

// ts: DocumentSummaryStore › changes the config fingerprint when the recipient projection is toggled
// ts: SummaryTimestamps › changes the config fingerprint so older persisted buffers are rebuilt
#[test]
fn the_fingerprint_follows_the_configuration() {
    let print = |v| config(v).resolved().fingerprint();
    assert_ne!(print(json!({})), print(json!({ "includeRecipients": false })));
    // Order does not matter, and indexes change no row.
    assert_eq!(print(json!({ "include": ["a", "b"], "indexes": ["x"] })), print(json!({ "include": ["b", "a"] })));
    let version: Value = serde_json::from_str(&print(json!({}))).unwrap();
    assert_eq!(version[0], 2);
}

// ts: DocumentSummaryStore › builds entries from the changefeed and maintains them incrementally
#[test]
fn the_summary_follows_the_feed() {
    let t = tenant();
    let db = t.open_db("summary-db").unwrap();
    let a = create(&db, json!({ "name": "Alice", "amount": 10 }));
    let b = create(&db, json!({ "name": "Bob", "amount": 20 }));
    let s = Summary::stored(&db, None).unwrap();
    s.update().unwrap();
    assert_eq!(s.len().unwrap(), 2);
    assert_eq!((get(&s, &a), get(&s, &b)), (json!({ "name": "Alice", "amount": 10 }), json!({ "name": "Bob", "amount": 20 })));
    assert_eq!(s.coverage(), Coverage::Full);
    change(&db, &a, json!({ "amount": 99 }));
    let c = create(&db, json!({ "name": "Carol" }));
    let looked = Cell::new(0);
    let count = |p: Progress| {
        looked.set(p.processed);
        true
    };
    s.update_with(&UpdateOptions { progress: Some(&count), ..Default::default() }).unwrap();
    assert_eq!(looked.get(), 2);
    assert_eq!(s.len().unwrap(), 3);
    assert_eq!((&get(&s, &a)["amount"], &get(&s, &c)["name"]), (&json!(99), &json!("Carol")));
}

// ts: DocumentSummaryStore › removes entries for deleted documents (tombstones)
// ts: DocumentSummaryStore › removes entries immediately via removeDocument (purge integration)
#[test]
fn deleted_and_purged_documents_go() {
    let t = tenant();
    let db = t.open_db("summary-db").unwrap();
    let [a, b, c] = ["Alice", "Bob", "Carol"].map(|n| create(&db, json!({ "name": n })));
    let (s, own) = (db.summary().unwrap(), Summary::stored(&db, None).unwrap());
    s.update().unwrap();
    own.update().unwrap();
    db.delete(&a).unwrap();
    s.update().unwrap();
    assert_eq!((s.len().unwrap(), get(&s, &a)), (2, Value::Null));
    db.purge(&b).unwrap();
    assert_eq!((s.len().unwrap(), get(&s, &b)), (1, Value::Null));
    // One that nobody told finds out.
    assert_ne!(get(&own, &b), Value::Null);
    own.update().unwrap();
    assert_eq!(all(&own), json!({ c.clone(): { "name": "Carol" } }));
    own.remove(&c).unwrap();
    assert!(own.is_empty().unwrap());
    db.undelete(&a).unwrap();
    s.update().unwrap();
    assert_eq!(get(&s, &a)["name"], "Alice");
}

// ts: DocumentSummaryStore › supports interruption via onProgress and resumes from the cursor
#[test]
fn an_update_can_be_interrupted() {
    let t = tenant();
    let db = t.open_db("summary-db").unwrap();
    (0..12).for_each(|i| drop(create(&db, json!({ "name": format!("doc-{i}") }))));
    let s = Summary::stored(&db, None).unwrap();
    first_batch(&s, 5);
    assert_eq!(s.len().unwrap(), 5);
    s.update().unwrap();
    assert_eq!(s.len().unwrap(), 12);
}

// ts: DocumentSummaryStore › persists to bucket cache and restores without reprocessing the feed
#[test]
fn the_file_saves_reading_the_documents() {
    let dir = Dir::new("summary");
    let id = {
        let t = tenant_in(&dir);
        let db = t.open_db("main").unwrap();
        let id = create(&db, json!({ "name": "Alice", "amount": 1 }));
        create(&db, json!({ "name": "Bob secret", "amount": 2 }));
        db.summary().unwrap().update().unwrap();
        t.save_caches().unwrap();
        id
    };
    let file = std::fs::read(dir.0.join("main/summary.cache")).unwrap();
    assert!(!file.windows(5).any(|w| w == b"Alice" || w == b"SQLit"), "the file must be encrypted");
    let t = open_in(Some(dir.0.clone()));
    let db = t.open_db("main").unwrap();
    let read = db.store().payloads_read();
    let s = db.summary().unwrap();
    let processed = Cell::new(None);
    let note = |p: Progress| {
        processed.set(Some(p.processed));
        true
    };
    s.update_with(&UpdateOptions { progress: Some(&note), ..Default::default() }).unwrap();
    assert_eq!((processed.get(), db.store().payloads_read()), (Some(0), read));
    assert_eq!((s.len().unwrap(), get(&s, &id)), (2, json!({ "name": "Alice", "amount": 1 })));
    assert_eq!(s.coverage(), Coverage::Full);
    // Someone else's or a broken file is only a missing one.
    std::fs::write(dir.0.join("main/summary.cache"), b"nonsense, long enough").unwrap();
    let s = Summary::stored(&db, None).unwrap();
    s.update().unwrap();
    assert_eq!(s.len().unwrap(), 2);
    t.wipe().unwrap();
    assert!(!dir.0.join("main/summary.cache").exists());
}
fn tenant_in(dir: &Dir) -> mindoodb_core::Tenant {
    let t = open_in(Some(dir.0.clone()));
    t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
    t
}

// ts: DocumentSummaryStore › re-extracts all entries after a runtime config change (backfill)
#[test]
fn another_configuration_reads_again() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let id = create(&db, json!({ "name": "Alice", "secret": "s3cret" }));
    let s = Summary::stored(&db, None).unwrap();
    s.update().unwrap();
    assert_eq!(get(&s, &id)["secret"], "s3cret");
    s.set_config(config(json!({ "exclude": ["secret"] }))).unwrap();
    assert_eq!((s.coverage(), s.covers("secret").unwrap()), (Coverage::Rebuilding, false));
    s.update().unwrap();
    assert_eq!((s.coverage(), get(&s, &id)), (Coverage::Full, json!({ "name": "Alice" })));
}

// ts: DocumentSummaryStore › restarts a backfill when the config changes again mid-backfill, so earlier entries are re-extracted
#[test]
fn a_change_of_configuration_while_reading_again() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    (0..3).for_each(|i| drop(create(&db, json!({ "name": format!("doc-{i}"), "secret": format!("s-{i}") }))));
    let s = Summary::stored(&db, None).unwrap();
    s.update().unwrap();
    s.set_config(config(json!({ "exclude": ["secret"] }))).unwrap();
    let changed = Cell::new(false);
    let change = |_: Progress| {
        if !changed.replace(true) {
            s.set_config(config(json!({ "exclude": ["name"] }))).unwrap();
        }
        true
    };
    s.update_with(&UpdateOptions { batch: 1, progress: Some(&change), until: None }).unwrap();
    assert_eq!(s.coverage(), Coverage::Full);
    for e in s.entries().unwrap() {
        assert_eq!(e.fields.keys().collect::<Vec<_>>(), ["secret"]);
    }
}

// ts: DocumentSummaryStore › schedules a backfill on restore when the config fingerprint differs, resumable after interruption
#[test]
fn a_file_of_another_configuration_is_used_until_it_is_read_again() {
    let dir = Dir::new("summary-config");
    let t = tenant_in(&dir);
    let db = t.open_db("main").unwrap();
    (0..10).for_each(|i| drop(create(&db, json!({ "name": format!("doc-{i}"), "secret": format!("s-{i}") }))));
    let s = Summary::stored(&db, None).unwrap();
    s.update().unwrap();
    s.save().unwrap();
    drop(s);
    let s = Summary::stored(&db, Some(config(json!({ "exclude": ["secret"] })))).unwrap();
    first_batch(&s, 4);
    assert_eq!((s.coverage(), s.len().unwrap()), (Coverage::Rebuilding, 10));
    let left = |s: &Summary| s.entries().unwrap().iter().filter(|e| e.fields.contains_key("secret")).count();
    assert_eq!(left(&s), 6);
    // Another start in between goes on where this one was.
    s.save().unwrap();
    drop(s);
    let s = Summary::stored(&db, Some(config(json!({ "exclude": ["secret"] })))).unwrap();
    let processed = Cell::new(0);
    let note = |p: Progress| {
        processed.set(p.processed);
        true
    };
    s.update_with(&UpdateOptions { progress: Some(&note), ..Default::default() }).unwrap();
    assert_eq!((processed.get(), s.coverage(), left(&s)), (6, Coverage::Full, 0));
    assert!(s.entries().unwrap().iter().all(|e| e.fields.contains_key("name")));
}

// ts: DocumentSummaryStore › stores the slim attachment projection for real attachments
#[test]
fn real_attachments_are_slim() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let id = create(&db, json!({ "name": "WithFile" }));
    db.edit(&mut db.get(&id).unwrap(), |d| d.add_attachment("test.bin", "application/octet-stream", &[1u8, 2, 3][..]).map(|_| ())).unwrap();
    let s = Summary::stored(&db, None).unwrap();
    s.update().unwrap();
    let a = &get(&s, &id)["_attachments"];
    assert_eq!(a.as_array().unwrap().len(), 1);
    let mut names: Vec<&String> = a[0].as_object().unwrap().keys().collect();
    names.sort();
    assert_eq!(names, ["attachmentId", "createdAt", "fileName", "mimeType", "size"]);
    assert_eq!((&a[0]["fileName"], &a[0]["size"]), (&json!("test.bin"), &json!(3)));
}

// ts: DocumentSummaryStore › is lazily attached to BaseMindooDB via getSummaryStore
#[test]
fn a_database_has_one_summary() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    create(&db, json!({ "name": "Alice" }));
    db.summary().unwrap().update().unwrap();
    // Also through another handle, but not for a private copy.
    assert_eq!(t.open_db("main").unwrap().summary().unwrap().len().unwrap(), 1);
    assert_eq!(Summary::stored(&db, None).unwrap().len().unwrap(), 0);
    let other = t.open_ephemeral_db("main").unwrap();
    other.summary().unwrap().update().unwrap();
    assert!(other.summary().unwrap().is_empty().unwrap());
}

// ts: DocumentSummaryStore › round-trips the config via setSummarySetup/getSummarySetup
#[test]
fn the_configuration_is_a_document() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    assert_eq!(db.summary_setup().unwrap(), None);
    let c = config(json!({ "exclude": ["secret"], "include": ["meta.owner"] }));
    db.set_summary_setup(Some(&c)).unwrap();
    assert_eq!(db.summary_setup().unwrap(), Some(c));
    assert_eq!(db.get(SETUP).unwrap().to_json().unwrap()["summarySetup"], json!({ "exclude": ["secret"], "include": ["meta.owner"] }));
    db.set_summary_setup(None).unwrap();
    assert_eq!(db.summary_setup().unwrap(), None);
}

// ts: DocumentSummaryStore › seeds the summary config from the setup document when none is passed in code
// ts: DocumentSummaryStore › ignores the setup document when an explicit config was passed
// ts: DocumentSummaryStore › keeps the setup document itself out of the summary
#[test]
fn the_setup_counts_unless_code_says_otherwise() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    db.set_summary_setup(Some(&config(json!({ "exclude": ["secret"] })))).unwrap();
    let id = create(&db, json!({ "name": "Alice", "secret": "s3cret" }));
    let s = Summary::stored(&db, None).unwrap();
    assert!(!s.covers("secret").unwrap());
    s.update().unwrap();
    assert_eq!(all(&s), json!({ id.clone(): { "name": "Alice" } }));
    let s = Summary::stored(&db, Some(SummaryConfig::default())).unwrap();
    s.update().unwrap();
    assert_eq!(all(&s), json!({ id: { "name": "Alice", "secret": "s3cret" } }));
}

// ts: DocumentSummaryStore › applies setup-document changes through the changefeed with a backfill
#[test]
fn a_new_setup_comes_with_the_feed() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let id = create(&db, json!({ "name": "Alice", "secret": "s3cret" }));
    let s = db.summary().unwrap();
    s.update().unwrap();
    assert_eq!(get(&s, &id)["secret"], "s3cret");
    db.set_summary_setup(Some(&config(json!({ "exclude": ["secret"] })))).unwrap();
    s.update().unwrap();
    assert_eq!((s.coverage(), get(&s, &id)), (Coverage::Full, json!({ "name": "Alice" })));
    db.set_summary_setup(None).unwrap();
    s.update().unwrap();
    assert_eq!(get(&s, &id)["secret"], "s3cret");
    // Deleting the document is the same as emptying it.
    db.set_summary_setup(Some(&config(json!({ "exclude": ["secret"] })))).unwrap();
    s.update().unwrap();
    db.delete(SETUP).unwrap();
    s.update().unwrap();
    assert_eq!(get(&s, &id)["secret"], "s3cret");
}

// ts: SummaryTimestamps › auto-includes top-level timestamps as ISO strings
// ts: SummaryTimestamps › converts timestamps inside explicitly included values
// ts: SummaryTimestamps › reads timestamps as ISO strings on the full-document path too
#[test]
fn dates_are_texts() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let at = value::timestamp;
    let id = create(
        &db,
        json!({
            "title": "x", "dueAt": at(1_790_856_000_000), "history": [at(0), at(1000)], "meta": { "at": at(0), "tags": ["a"] }
        }),
    );
    let s = Summary::stored(&db, None).unwrap();
    s.update().unwrap();
    let auto = json!({
        "title": "x", "dueAt": "2026-10-01T12:00:00.000Z", "history": ["1970-01-01T00:00:00.000Z", "1970-01-01T00:00:01.000Z"]
    });
    assert_eq!(get(&s, &id), auto);
    s.set_config(config(json!({ "autoInclude": false, "include": ["meta", "meta.at"] }))).unwrap();
    s.update().unwrap();
    let start = "1970-01-01T00:00:00.000Z";
    assert_eq!(get(&s, &id), json!({ "meta": { "at": start, "tags": ["a"] }, "meta.at": start }));
    let doc = db.get(&id).unwrap().to_json().unwrap();
    assert_eq!(field(&doc, "meta.at").as_deref(), Some(&json!(start)));
}

fn reads(db: &Db, s: &Summary) -> u64 {
    let before = db.store().payloads_read();
    s.update().unwrap();
    db.store().payloads_read() - before
}
fn small() -> SummaryConfig {
    config(json!({ "autoInclude": false, "include": ["name", "n"] }))
}

// ts: SummaryPreparedOnWrite › takes created and changed documents without loading them
// ts: SummaryPreparedOnWrite › uses the latest write of a document
#[test]
fn written_documents_are_not_read_again() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let s = db.summary_with(small()).unwrap();
    s.update().unwrap();
    let values: Vec<Value> = (0..5).map(|n| json!({ "name": format!("doc {n}"), "n": n, "other": "x" })).collect();
    let new: Vec<NewDoc> = values.into_iter().map(|v| NewDoc { values: map(v), ..Default::default() }).collect();
    let docs = db.create_docs(&new).unwrap();
    let one = create(&db, json!({ "name": "first", "n": 1 }));
    for n in [2, 99] {
        change(&db, &one, json!({ "n": n }));
    }
    assert_eq!(reads(&db, &s), 0);
    assert_eq!(s.len().unwrap(), 6);
    assert_eq!((get(&s, &docs[3].id), get(&s, &one)), (json!({ "name": "doc 3", "n": 3 }), json!({ "name": "first", "n": 99 })));
    // What someone else changes in between is in it.
    let other = second_device(&t);
    let theirs = other.open_db("main").unwrap();
    pull(&theirs, &db);
    change(&theirs, &one, json!({ "name": "theirs" }));
    change(&db, &one, json!({ "n": 100 }));
    pull(&db, &theirs);
    assert!(reads(&db, &s) > 0);
    assert_eq!(get(&s, &one), json!({ "name": "theirs", "n": 100 }));
}

// ts: SummaryPreparedOnWrite › removes deleted documents and re-extracts after a configuration change
// ts: SummaryPreparedOnWrite › loads documents written before the summary existed as before
#[test]
fn written_under_other_rules() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let early = create(&db, json!({ "name": "early", "n": 1 }));
    let s = db.summary_with(small()).unwrap();
    assert_eq!(reads(&db, &s), 1);
    assert_eq!(get(&s, &early)["name"], "early");
    let [keep, gone] = [("keep", "a"), ("gone", "b")].map(|(n, o)| create(&db, json!({ "name": n, "n": 1, "other": o })));
    db.delete(&gone).unwrap();
    s.set_config(config(json!({ "autoInclude": false, "include": ["other"] }))).unwrap();
    s.update().unwrap();
    assert_eq!(all(&s), json!({ early: {}, keep: { "other": "a" } }));
}

// ts: SummaryStoreJournal › appends the changed entries instead of rewriting buckets, and restores
// ts: SummaryStoreJournal › keeps two writers apart and survives a failed write
#[test]
fn the_file_has_every_change() {
    let dir = Dir::new("summary-file");
    let t = tenant_in(&dir);
    let db = t.open_db("main").unwrap();
    let values: Vec<_> = (0..600).map(|i| map(json!({ "subject": format!("s{i}"), "body": "x".repeat(200) }))).collect();
    let new: Vec<NewDoc> = values.into_iter().map(|values| NewDoc { values, ..Default::default() }).collect();
    let ids: Vec<String> = db.create_docs(&new).unwrap().into_iter().map(|d| d.id).collect();
    let stored = || Summary::stored(&db, None).unwrap();
    // The first has the file, the other one a copy.
    let (a, b) = (stored(), stored());
    a.update().unwrap();
    b.update().unwrap();
    let (path, wal) = (dir.0.join("main/summary.cache"), dir.0.join("main/summary.cache-wal"));
    let size = |p: &std::path::Path| std::fs::metadata(p).unwrap().len();
    a.save().unwrap();
    let before = std::fs::read(&path).unwrap();
    assert_eq!(size(&wal), 0);
    change(&db, &ids[0], json!({ "subject": "changed" }));
    db.delete(&ids[1]).unwrap();
    a.update().unwrap();
    // Only what changed is written, and without a change nothing.
    let written = size(&wal);
    assert!((4096..100_000).contains(&written), "{written}");
    a.update().unwrap();
    assert_eq!(size(&wal), written);
    // As after a crash: nobody saved.
    let c = stored();
    let read = db.store().payloads_read();
    c.update().unwrap();
    let rows = (all(&c), all(&a));
    assert_eq!((rows.0, db.store().payloads_read()), (rows.1, read));
    assert_eq!((&get(&c, &ids[0])["subject"], get(&c, &ids[1])), (&json!("changed"), Value::Null));
    // A copy writes nothing.
    b.remove(&ids[5]).unwrap();
    b.save().unwrap();
    assert_eq!(size(&wal), written);
    a.save().unwrap();
    assert!(size(&wal) == 0 && std::fs::read(&path).unwrap() != before);
    // The next one has the file as soon as the first is gone.
    drop(a);
    let d = stored();
    change(&db, &ids[3], json!({ "subject": "later" }));
    d.update().unwrap();
    drop(d);
    let c = stored();
    assert_eq!((c.len().unwrap(), get(&c, &ids[3])["subject"].clone()), (599, json!("later")));
    // What was removed is nowhere in it, not even with the key.
    db.purge(&ids[3]).unwrap();
    drop(c);
    assert!(stored().get(&ids[3]).unwrap().is_none());
}

/// Damage inside of the file is found when that part is read. It is built again.
#[test]
fn a_damaged_file_is_built_again() {
    let dir = Dir::new("summary-damaged");
    let path = dir.0.join("main/summary.cache");
    let ids: Vec<String> = {
        let t = tenant_in(&dir);
        let db = t.open_db("main").unwrap();
        let ids = (0..400).map(|i| create(&db, json!({ "subject": format!("s{i}"), "body": "x".repeat(200) }))).collect();
        db.summary().unwrap().update().unwrap();
        t.save_caches().unwrap();
        ids
    };
    let mut bytes = std::fs::read(&path).unwrap();
    // The first pages have what is needed to open it.
    let from = bytes.len() / 2;
    bytes[from..].iter_mut().for_each(|b| *b ^= 1);
    std::fs::write(&path, bytes).unwrap();
    let t = open_in(Some(dir.0.clone()));
    let db = t.open_db("main").unwrap();
    let s = db.summary().unwrap();
    s.update().unwrap();
    if s.entries().is_err() {
        s.update().unwrap();
    }
    assert_eq!(s.len().unwrap(), 400);
    assert_eq!(get(&s, &ids[399])["subject"], "s399");
    s.save().unwrap();
    drop((s, db));
    drop(t);
    let t = open_in(Some(dir.0.clone()));
    let db = t.open_db("main").unwrap();
    let read = db.store().payloads_read();
    let s = db.summary().unwrap();
    s.update().unwrap();
    assert_eq!((s.len().unwrap(), db.store().payloads_read()), (400, read));
}

// ts: SummaryValueInterning › keeps every value right for repeated and unique fields, also after a restore
#[test]
fn every_value_survives() {
    let dir = Dir::new("summary-values");
    let t = tenant_in(&dir);
    let db = t.open_db("main").unwrap();
    let values = |i: usize| json!({ "folder": format!("f{}", i % 7), "subject": format!("subject {i}"), "tags": [format!("t{}", i % 3), format!("u{i}")] });
    let new: Vec<NewDoc> = (0..1300).map(|i| NewDoc { values: map(values(i)), ..Default::default() }).collect();
    let want: Map<String, Value> = db.create_docs(&new).unwrap().into_iter().enumerate().map(|(i, d)| (d.id, values(i))).collect();
    let s = Summary::stored(&db, None).unwrap();
    s.update().unwrap();
    assert_eq!(all(&s), Value::Object(want.clone()));
    s.save().unwrap();
    let s = Summary::stored(&db, None).unwrap();
    s.update().unwrap();
    assert_eq!(all(&s), Value::Object(want));
    let start = Position { seq: 0, ..s.position() };
    assert_eq!(s.changes_since(&start).unwrap().unwrap().entries.len(), 1300);
}

/// What a reader sees that was at a position when the program ended.
#[test]
fn positions_outlive_the_program() {
    let dir = Dir::new("summary-positions");
    let t = tenant_in(&dir);
    let db = t.open_db("main").unwrap();
    let [a, b] = ["a", "b"].map(|n| create(&db, json!({ "name": n })));
    let start = || {
        let s = Summary::stored(&db, None).unwrap();
        s.update().unwrap();
        s
    };
    let s = start();
    let mut at = s.position();
    drop(s);
    // Starting changes nothing, however often.
    for _ in 0..25 {
        let s = start();
        assert_eq!((s.position(), s.changes_since(&at).unwrap().unwrap().entries.len()), (at.clone(), 0));
    }
    change(&db, &a, json!({ "name": "a2" }));
    let s = start();
    let c = s.changes_since(&at).unwrap().unwrap();
    assert_eq!((c.entries.len(), &c.entries[0].fields["name"], c.removed.len()), (1, &json!("a2"), 0));
    at = c.position;
    db.delete(&b).unwrap();
    // This one has only a copy, as after a loss of power: its numbers mean nothing later.
    let crashed = start();
    let lost = crashed.position();
    assert_eq!(crashed.changes_since(&at).unwrap().unwrap().removed, std::slice::from_ref(&b));
    change(&db, &a, json!({ "name": "a3" }));
    drop(s);
    let s = start();
    assert_eq!(s.changes_since(&lost).unwrap(), None);
    let c = s.changes_since(&at).unwrap().unwrap();
    assert_eq!((c.entries.len(), c.removed), (1, vec![b]));
    s.reset().unwrap();
    s.update().unwrap();
    assert_eq!(s.changes_since(&at).unwrap(), None);
}

/// Keys that come and go change the summary although no document changed.
#[test]
fn the_summary_follows_the_keys() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    t.keys().create(T, "project", None).unwrap();
    let new = NewDoc { key_id: Some("project"), values: map(json!({ "n": 1 })), ..Default::default() };
    let id = db.create_docs(&[new]).unwrap().remove(0).id;
    let s = Summary::stored(&db, None).unwrap();
    s.update().unwrap();
    assert_eq!(s.len().unwrap(), 1);
    let key = t.keys().get(T, "project").unwrap().to_vec();
    t.keys().delete(T, "project");
    s.update().unwrap();
    assert_eq!(s.len().unwrap(), 0);
    assert_eq!(s.unreadable().unwrap()[0].0, id);
    t.keys().set(T, "project", key, None).unwrap();
    s.update().unwrap();
    assert_eq!((get(&s, &id), s.unreadable().unwrap().len()), (json!({ "n": 1 }), 0));
}

/// A document that is too large to read is left out, and says why.
#[test]
fn a_document_beyond_the_budget() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let small = create(&db, json!({ "n": "one" }));
    let big = create(&db, json!({ "n": "big", "body": value::text("x".repeat(200_000)) }));
    let s = Summary::stored(&db, None).unwrap();
    let messages = RefCell::new(vec![]);
    load::set_budget(Some(20 * 1024 * 1024)).unwrap();
    let done = s.update();
    messages.replace(s.unreadable().unwrap());
    load::set_budget(None).unwrap();
    done.unwrap();
    assert_eq!(all(&s), json!({ small: { "n": "one" } }));
    assert_eq!(messages.borrow()[0].0, big);
    s.update().unwrap();
    assert_eq!(get(&s, &big), json!({ "n": "big" }));
}

/// One for a single purpose leaves the file of the shared one alone.
#[test]
fn a_private_one_has_no_file() {
    let dir = Dir::new("summary-private");
    let t = tenant_in(&dir);
    let db = t.open_db("main").unwrap();
    create(&db, json!({ "name": "a" }));
    let path = dir.0.join("main/summary.cache");
    let own = |c: Value| {
        let s = Summary::new(&db, Some(config(c))).unwrap();
        s.update().unwrap();
        s.save().unwrap();
        s
    };
    own(json!({ "exclude": ["name"] }));
    assert!(!path.exists());
    let shared = db.summary().unwrap();
    shared.update().unwrap();
    shared.save().unwrap();
    let before = std::fs::read(&path).unwrap();
    own(json!({ "exclude": ["name"] }));
    assert!(std::fs::read(&path).unwrap() == before);
}
