//! Short forms for documents with readers.
#![allow(dead_code)]
use crate::common::*;
use mindoodb_core::crypto::fingerprint;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::Document;
use mindoodb_core::sealed::{Block, Reader, ReaderChange, ReaderOptions};
use mindoodb_core::{EntryMeta, Tenant};
use serde_json::{json, Map, Value};

pub fn values(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}
pub fn to(who: &[&Tenant]) -> Vec<Reader> {
    who.iter().map(|t| Reader::from(&t.user().username)).collect()
}
pub fn sealed(db: &Db, with: &[&Tenant], v: Value) -> Document {
    db.create_doc(NewDoc { readers: Some(to(with)), values: values(v), ..Default::default() }).unwrap()
}
pub fn message(db: &Db, group: &str, text: &str) -> anyhow::Result<String> {
    db.create_doc(NewDoc { group: Some(group), values: values(json!({ "text": text })), ..Default::default() }).map(|d| d.id)
}
pub const PLAIN: ReaderOptions = ReaderOptions { without_me: false, strict: false, without_history: false, signer: None };
pub const FROM_NOW: ReaderOptions = ReaderOptions { without_history: true, ..PLAIN };
pub fn add(db: &Db, doc: &str, who: &[&Tenant], o: &ReaderOptions) -> ReaderChange {
    db.add_readers(&mut db.get(doc).unwrap(), &to(who), o).unwrap()
}
pub fn remove(db: &Db, doc: &str, who: &[&Tenant]) -> ReaderChange {
    db.remove_readers(&mut db.get(doc).unwrap(), &to(who), &PLAIN).unwrap()
}
pub fn repair(db: &Db, doc: &str) {
    db.repair_readers(&mut db.get(doc).unwrap(), &PLAIN).unwrap();
}
pub fn field(db: &Db, id: &str, name: &str) -> Value {
    db.get(id).unwrap().get(name).unwrap().unwrap_or(Value::Null)
}
/// None if the document cannot be read.
pub fn text(db: &Db, id: &str) -> Option<String> {
    let doc = db.find(id).unwrap()?;
    Some(doc.get("text").unwrap()?.as_str()?.to_string())
}
pub fn seen(db: &Db) -> Vec<String> {
    let mut ids = db.doc_ids(&[]).unwrap();
    ids.sort();
    ids
}
pub fn sorted(ids: &[&str]) -> Vec<String> {
    let mut ids: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
    ids.sort();
    ids
}
pub fn metas(db: &Db, id: &str) -> Vec<EntryMeta> {
    db.store().doc_metas(id).unwrap()
}
pub fn newest(db: &Db, id: &str) -> Block {
    metas(db, id).iter().filter_map(Block::of).max_by_key(|b| b.epoch).unwrap()
}
pub fn prints(b: &Block) -> Vec<String> {
    let mut p: Vec<String> = b.all_wraps().map(|w| w.key_fingerprint.clone()).collect();
    p.sort();
    p
}
pub fn key_of(t: &Tenant) -> String {
    fingerprint(t.own_user_key().unwrap().unwrap().keys.current().unwrap().1.public_key())
}
pub fn keys_of(who: &[&Tenant]) -> Vec<String> {
    let mut p: Vec<String> = who.iter().map(|t| key_of(t)).collect();
    p.sort();
    p
}
pub fn is_hidden(db: &Db, id: &str) {
    assert!(!seen(db).contains(&id.to_string()));
    let e = why(db.get(id));
    assert!(e.contains("not found"), "{e}");
}
pub fn labels(doc: &Document) -> Vec<String> {
    let mut l: Vec<String> = doc.readers().unwrap().into_iter().filter_map(|r| r.label).collect();
    l.sort();
    l
}
