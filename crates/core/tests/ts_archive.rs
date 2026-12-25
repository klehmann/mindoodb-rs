//! Document archives. Counterpart of the TypeScript suite DocumentArchive.
mod common;
use common::*;
use mindoodb_core::archive::*;
use mindoodb_core::copy::OriginStatus;
use mindoodb_core::db::Db;
use mindoodb_core::keys::{KeyBag, DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::tenant::Kind;
use mindoodb_core::{EntryMeta, Tenant};
use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;

const B: &str = "beta-tenant";

fn beta() -> Tenant {
    let mut keys = KeyBag::new(people().wrapping.clone());
    keys.set(B, DEFAULT_KEY, vec![4; 32], None).unwrap();
    keys.set(B, PUBLIC_INFOS_KEY, vec![5; 32], None).unwrap();
    let t = Tenant::open(B, &people().other.user_signing_key_pair.public_key, &people().me, PW, keys, None).unwrap();
    t.register_user(&people().other.unlock(PW).unwrap(), &people().me.to_public(), None).unwrap();
    t
}
fn seed(db: &Db, title: &str, revisions: usize) -> String {
    let mut doc = db.create(None, &[]).unwrap();
    db.change(&mut doc, &[("title", json!(title))]).unwrap();
    (1..=revisions).for_each(|i| db.change(&mut doc, &[("revision", json!(i))]).unwrap());
    doc.id
}
fn export(db: &Db, ids: &[&str]) -> Files {
    db.export_archive(ids, &ExportOptions::default()).unwrap()
}
fn import(db: &Db, files: Files) -> Imported {
    db.import_archive(&Archive::read(files).unwrap(), &ImportOptions::default()).unwrap()
}
fn metas(db: &Db, kind: Kind, id: &str) -> Vec<EntryMeta> {
    let mut m = db.tenant().store(db.id(), kind).unwrap().lock().unwrap().doc_metas(id).unwrap();
    m.sort_by(|a, b| a.id.cmp(&b.id));
    m
}
fn field(db: &Db, id: &str, key: &str) -> Value {
    db.get(id).unwrap().get(key).unwrap().unwrap_or(Value::Null)
}
fn kind_of(e: anyhow::Error) -> ArchiveError {
    e.downcast().unwrap()
}

// ts: DocumentArchive › writes the documented layout with a manifest, hashes and authors
#[test]
fn layout() {
    let t = tenant();
    let db = t.open_db("source-db").unwrap();
    let id = seed(&db, "Report", 2);
    let o =
        ExportOptions { location: Some("Local"), tenant_label: Some("Alpha"), note: Some("broken on two devices"), ..Default::default() };
    let files = db.export_archive(&[&id, &id], &o).unwrap();
    let json = |path: &str| serde_json::from_slice::<Value>(&files[path]).unwrap();
    let (m, key) = (json("manifest.json"), &t.user().user_signing_public_key);
    assert_eq!((&m["format"], &m["version"], &m["content"]), (&json!("mindoodb-document-archive"), &json!(1), &json!("plain")));
    assert_eq!(m["source"], json!({ "tenantId": T, "dbId": "source-db", "location": "Local", "tenantLabel": "Alpha" }));
    assert_eq!((&m["note"], &m["exportedBy"]["signingPublicKey"]), (&json!("broken on two devices"), &json!(key)));
    let docs = m["documents"].as_array().unwrap();
    assert_eq!((docs.len(), &docs[0]["docId"], &docs[0]["entryCount"]), (1, &json!(id), &json!(4)));
    assert_eq!((docs[0]["headEntryIds"].as_array().unwrap().len(), &docs[0]["deleted"]), (1, &json!(false)));
    for e in metas(&db, Kind::Docs, &id) {
        assert_eq!(json(&format!("documents/{id}/entries/{}.json", e.id)), json!(e));
        assert!(!files[&format!("documents/{id}/changes/{}.bin", e.id)].is_empty());
    }
    for path in files.keys().filter(|p| !p.starts_with("manifest.")) {
        let hash = m["files"][path].as_str().unwrap();
        assert!(hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    assert!(files.contains_key("manifest.sig"));
    assert_eq!(json("authors.json"), json!([{ "signingPublicKey": key, "username": "CN=testuser/O=testtenant", "entryCount": 4 }]));
}

// ts: DocumentArchive › imports into another tenant with the same entry ids, dependencies and verified provenance
#[test]
fn into_another_tenant() {
    let (t, b) = (tenant(), beta());
    let (from, to) = (t.open_db("source-db").unwrap(), b.open_db("target-db").unwrap());
    let id = seed(&from, "Report", 3);
    from.delete(&id).unwrap();
    from.undelete(&id).unwrap();
    let archive = Archive::read(export(&from, &[&id])).unwrap();
    assert_eq!(archive.signature, ManifestSignature::Verified);
    assert_eq!(to.check_archive(&archive).unwrap(), ImportCheck { existing: vec![], new: vec![id.clone()] });
    let done = to.import_archive(&archive, &ImportOptions::default()).unwrap();
    assert_eq!(done, Imported { doc_ids: vec![id.clone()], entries: 7, ..Default::default() });
    let (old, new) = (metas(&from, Kind::Docs, &id), metas(&to, Kind::Docs, &id));
    assert_eq!(new.len(), 7);
    for (old, new) in old.iter().zip(&new) {
        assert_eq!((&old.id, &old.dependency_ids), (&new.id, &new.dependency_ids));
        assert_eq!(new.created_by_public_key, b.user().user_signing_public_key);
        let o = new.origin().unwrap();
        let source = &o.record["source"];
        assert_eq!(
            (o.status, &o.record["sourceTenantId"], &o.record["sourceDbId"]),
            (OriginStatus::Verified, &json!(T), &json!("source-db"))
        );
        assert_eq!((&source["createdByPublicKey"], &source["createdAt"]), (&json!(old.created_by_public_key), &json!(old.created_at)));
    }
    assert_eq!((field(&to, &id, "title"), field(&to, &id, "revision")), (json!("Report"), json!(3)));
    let states = |db: &Db| db.history(&id).unwrap().map(|r| r.unwrap().doc.to_json().unwrap()).collect::<Vec<_>>();
    assert_eq!(states(&from), states(&to));
}

// ts: DocumentArchive › keeps a branched history with both heads
#[test]
fn branches() {
    let (t, b) = (tenant(), beta());
    let (db, peer) = (t.open_db("source-db").unwrap(), t.open_db("peer").unwrap());
    let id = seed(&db, "Base", 0);
    pull(&peer, &db);
    db.change(&mut db.get(&id).unwrap(), &[("left", json!("device A"))]).unwrap();
    peer.change(&mut peer.get(&id).unwrap(), &[("right", json!("device B"))]).unwrap();
    pull(&db, &peer);
    let archive = Archive::read(export(&db, &[&id])).unwrap();
    assert_eq!(archive.documents[0].summary.head_entry_ids.len(), 2);
    let to = b.open_db("target-db").unwrap();
    to.import_archive(&archive, &ImportOptions::default()).unwrap();
    assert_eq!(["title", "left", "right"].map(|k| field(&to, &id, k)), [json!("Base"), json!("device A"), json!("device B")]);
}

// ts: DocumentArchive › carries attachments, readable after the import
#[test]
fn attachments() {
    let (t, b) = (tenant(), beta());
    let from = t.open_db("source-db").unwrap().with_chunk_bytes(128);
    let (id, bytes) = (seed(&from, "With attachment", 0), (0..1000).map(|i| (i * 7 % 256) as u8).collect::<Vec<_>>());
    let mut file = String::new();
    from.edit(&mut from.get(&id).unwrap(), |d| {
        file = d.add_attachment("payload.bin", "application/octet-stream", &bytes[..])?.attachment_id;
        Ok(())
    })
    .unwrap();
    from.change(&mut from.get(&id).unwrap(), &[("title", json!("Renamed"))]).unwrap();
    let old = metas(&from, Kind::Attachments, &id);
    let files = export(&from, &[&id]);
    let folder = format!("documents/{id}/attachments/{file}/chunks/");
    assert_eq!((old.len(), files.keys().filter(|p| p.starts_with(&folder)).count()), (8, 8));
    let to = b.open_db("target-db").unwrap();
    assert_eq!(import(&to, files).chunks, 8);
    let new = metas(&to, Kind::Attachments, &id);
    assert!(new.iter().zip(&old).all(|(a, b)| a.id == b.id && a.origin().unwrap().status == OriginStatus::Verified));
    let doc = to.get(&id).unwrap();
    assert_eq!((doc.get("title").unwrap(), to.read_attachment(&doc, &file).unwrap()), (Some(json!("Renamed")), bytes));
}

// ts: DocumentArchive › imports into another database of the same tenant
#[test]
fn within_a_tenant() {
    let t = tenant();
    t.keys().set(T, "altkey", vec![3; 32], None).unwrap();
    let (from, to) = (t.open_db("source-db").unwrap(), t.open_db("other-db").unwrap());
    let new = mindoodb_core::db::NewDoc { key_id: Some("altkey"), ..Default::default() };
    let mut doc = from.create_doc(new).unwrap();
    from.change(&mut doc, &[("title", json!("Same tenant"))]).unwrap();
    let files = export(&from, &[&doc.id]);
    import(&to, files.clone());
    assert_eq!(field(&to, &doc.id, "title"), "Same tenant");
    let all = metas(&to, Kind::Docs, &doc.id);
    assert!(all.iter().all(|m| m.origin().unwrap().status == OriginStatus::Verified && m.decryption_key_id == "altkey"));
    // Under a key that is not here, nothing is written.
    let third = t.open_db("third").unwrap();
    let o = ImportOptions { key_id: Some("nokey"), ..Default::default() };
    assert!(why(third.import_archive(&Archive::read(files).unwrap(), &o)).contains("nokey"));
    assert!(metas(&third, Kind::Docs, &doc.id).is_empty());
}

// ts: DocumentArchive › refuses to import a document that exists in the target and writes nothing
#[test]
fn documents_that_exist() {
    let t = tenant();
    let (from, to) = (t.open_db("source-db").unwrap(), t.open_db("other-db").unwrap());
    let (old, new) = (seed(&from, "Exists", 0), seed(&from, "Fresh", 0));
    let archive = Archive::read(export(&from, &[&old, &new])).unwrap();
    let only = ImportOptions { doc_ids: Some(&[&old]), ..Default::default() };
    assert_eq!(to.import_archive(&archive, &only).unwrap().doc_ids, vec![old.clone()]);
    assert_eq!(to.check_archive(&archive).unwrap(), ImportCheck { existing: vec![old.clone()], new: vec![new.clone()] });
    let e = to.import_archive(&archive, &ImportOptions::default()).unwrap_err();
    assert_eq!(kind_of(e), ArchiveError::Exists(vec![old]));
    assert!(metas(&to, Kind::Docs, &new).is_empty());
    let stop = AtomicBool::new(true);
    let only = ImportOptions { doc_ids: Some(&[&new]), cancel: Some(&stop), ..Default::default() };
    assert!(to.import_archive(&archive, &only).unwrap().cancelled && metas(&to, Kind::Docs, &new).is_empty());
    assert!(from.export_archive(&[&new], &ExportOptions { cancel: Some(&stop), ..Default::default() }).is_err());
    assert!(t.open_db("directory").unwrap().import_archive(&archive, &ImportOptions::default()).is_err());
}

// ts: DocumentArchive › rejects a tampered archive
// ts: DocumentArchive › reports a forged manifest signature
// ts: DocumentArchive › refuses an unknown document id on export
#[test]
fn tampering() {
    let t = tenant();
    let db = t.open_db("source-db").unwrap();
    let id = seed(&db, "Report", 0);
    let files = export(&db, &[&id]);
    let read = |change: &dyn Fn(&mut Files)| {
        let mut files = files.clone();
        change(&mut files);
        Archive::read(files)
    };
    let refused = |change: &dyn Fn(&mut Files), text: &str| match kind_of(read(change).unwrap_err()) {
        ArchiveError::Format(s) => assert!(s.contains(text), "{s}"),
        e => panic!("{e}"),
    };
    let path = files.keys().find(|p| p.contains("/changes/")).unwrap().clone();
    refused(&|f| drop(f.insert(path.clone(), vec![1, 2, 3])), "was changed after the export");
    refused(&|f| drop(f.remove(&path)), "is missing");
    refused(&|f| drop(f.insert("extra.txt".into(), vec![1])), "not listed");
    // Whoever changes the manifest, too, gets past the hashes, but not past the signature.
    let edit = |f: &mut Files, change: &dyn Fn(&mut Value)| {
        let mut m: Value = serde_json::from_slice(&f["manifest.json"]).unwrap();
        change(&mut m);
        f.insert("manifest.json".into(), m.to_string().into_bytes());
    };
    assert_eq!(read(&|f| edit(f, &|m| m["note"] = json!("edited later"))).unwrap().signature, ManifestSignature::Invalid);
    assert_eq!(read(&|f| drop(f.remove("manifest.sig"))).unwrap().signature, ManifestSignature::Missing);
    refused(&|f| edit(f, &|m| m["version"] = json!(2)), "newer than");
    refused(&|f| edit(f, &|m| m["format"] = json!("zip")), "not a MindooDB");
    refused(&|f| edit(f, &|m| m["content"] = json!("sealed")), "not supported");
    refused(&|f| edit(f, &|m| m["documents"][0]["docId"] = json!("../../x")), "Unsafe id");
    refused(&|f| edit(f, &|m| m["documents"] = json!([m["documents"][0], m["documents"][0]])), "incomplete");
    assert!(why(db.export_archive(&["missing-doc"], &ExportOptions::default())).contains("does not exist"));
    assert!(db.export_archive(&[], &ExportOptions::default()).is_err());
}

// An archive shows everything, for whoever looks for a fault. Importing signs again,
// which must not make a stranger's change count.
#[test]
fn changes_that_did_not_count() {
    let (t, b) = (tenant(), beta());
    let db = t.open_db("source-db").unwrap();
    let id = seed(&db, "Report", 0);
    let mut doc = db.get(&id).unwrap();
    let bad = doc.change(&t.keys().ring(T), &people().other.unlock(PW).unwrap(), &[("title", json!("forged"))]).unwrap();
    db.store().put(&[bad]).unwrap();
    let archive = Archive::read(export(&db, &[&id])).unwrap();
    assert_eq!((archive.documents[0].entries.len(), archive.authors[1].username.as_ref()), (3, None));
    let (to, all) = (b.open_db("target-db").unwrap(), b.open_db("all").unwrap());
    let done = to.import_archive(&archive, &ImportOptions::default()).unwrap();
    assert_eq!((done.entries, done.refused, field(&to, &id, "title")), (2, 1, json!("Report")));
    all.import_archive(&archive, &ImportOptions { with_refused: true, ..Default::default() }).unwrap();
    assert_eq!(field(&all, &id, "title"), "forged");
}

#[test]
fn rules_of_the_target() {
    let t = tenant();
    let from = t.open_db("source-db").unwrap();
    let id = seed(&from, "Report", 0);
    let archive = Archive::read(export(&from, &[&id])).unwrap();
    t.set_policy(&people().admin_key, None, &[]).unwrap();
    t.set_policy(&people().admin_key, Some("locked"), &[("denyDocCreate", json!(true))]).unwrap();
    let to = t.open_db("locked").unwrap();
    assert!(why(to.import_archive(&archive, &ImportOptions::default())).contains("does not admit"));
    assert!(metas(&to, Kind::Docs, &id).is_empty());
    to.import_archive(&archive, &ImportOptions { skip_rules: true, ..Default::default() }).unwrap();
}
