//! Documents as Automerge changes in encrypted, signed entries.
use crate::crypto::{hex, random, sha256_hex, Identity, KeyRing};
use crate::entry::{Entry, EntryMeta};
use crate::{now_ms, Store};
use anyhow::{anyhow, bail, Result};
use automerge::{transaction::Transactable, AutoCommit, AutoSerde, ObjType, ReadDoc, ScalarValue, ROOT};
use serde_json::Value;
use std::collections::HashMap;

/// 24 hex chars, the leading 4 bytes are the time in seconds.
pub fn new_doc_id() -> String {
    let mut b = random::<12>();
    b[..4].copy_from_slice(&((now_ms() / 1000) as u32).to_be_bytes());
    hex(&b)
}

fn entry_id(doc_id: &str, hash: &str, deps: &[String]) -> String {
    let mut deps = deps.to_vec();
    deps.sort();
    let print = if deps.is_empty() { "0".into() } else { sha256_hex(deps.join(",").as_bytes())[..8].to_string() };
    format!("{doc_id}_d_{print}_{hash}")
}

pub struct Document {
    pub id: String,
    pub deleted: bool,
    pub am: AutoCommit,
    key_id: String,
    /// Automerge hash -> entry id, needed for `dependencyIds`.
    entry_ids: HashMap<String, String>,
}

impl Document {
    pub fn load(store: &Store, keys: &KeyRing, doc_id: &str) -> Result<Self> {
        let entries = store.doc_entries(doc_id)?;
        let mut am = AutoCommit::new();
        let mut buf = Vec::new();
        let mut entry_ids = HashMap::new();
        let mut key_id = "default".to_string();
        let mut lifecycle = (i64::MIN, false);
        for e in &entries {
            let m = &e.meta;
            if m.entry_type == "attachment_chunk" {
                continue;
            }
            key_id.clone_from(&m.decryption_key_id);
            if m.entry_type != "doc_change" && m.entry_type != "doc_snapshot" && m.created_at >= lifecycle.0 {
                lifecycle = (m.created_at, m.entry_type == "doc_delete");
            }
            if let Some((_, h)) = m.id.rsplit_once('_') {
                entry_ids.insert(h.to_string(), m.id.clone());
            }
            buf.extend(keys.decrypt(&m.decryption_key_id, &e.data)?);
        }
        if buf.is_empty() {
            bail!("document {doc_id} not found");
        }
        am.load_incremental(&buf)?;
        Ok(Self { id: doc_id.into(), deleted: lifecycle.1, am, key_id, entry_ids })
    }

    pub fn to_json(&self) -> Result<Value> {
        Ok(serde_json::to_value(AutoSerde::from(&self.am))?)
    }

    /// New document; returns it with its `doc_create` entry (not stored yet).
    pub fn create(keys: &KeyRing, who: &Identity, fields: &[(&str, Value)]) -> Result<(Self, Entry)> {
        let mut d = Self { id: new_doc_id(), deleted: false, am: AutoCommit::new(), key_id: "default".into(), entry_ids: HashMap::new() };
        d.am.put_object(ROOT, "_attachments", ObjType::List)?;
        let e = d.write("doc_create", keys, who, fields)?;
        Ok((d, e))
    }

    pub fn change(&mut self, keys: &KeyRing, who: &Identity, fields: &[(&str, Value)]) -> Result<Entry> {
        self.write("doc_change", keys, who, fields)
    }

    fn write(&mut self, kind: &str, keys: &KeyRing, who: &Identity, fields: &[(&str, Value)]) -> Result<Entry> {
        let now = now_ms();
        for (k, v) in fields {
            match v {
                Value::String(s) => match self.am.get(ROOT, *k)? {
                    Some((automerge::Value::Object(ObjType::Text), id)) => self.am.update_text(&id, s)?,
                    _ => {
                        let id = self.am.put_object(ROOT, *k, ObjType::Text)?;
                        self.am.splice_text(&id, 0, 0, s)?;
                    }
                },
                Value::Bool(b) => self.am.put(ROOT, *k, *b)?,
                Value::Null => self.am.put(ROOT, *k, ScalarValue::Null)?,
                Value::Number(n) => match n.as_i64() {
                    Some(i) => self.am.put(ROOT, *k, i)?,
                    None => self.am.put(ROOT, *k, n.as_f64().unwrap_or(0.0))?,
                },
                _ => bail!("spike: only scalar fields can be written ({k})"),
            }
        }
        if kind == "doc_change" {
            self.am.put(ROOT, "_lastModified", now)?;
        }
        self.am.commit();
        let change = self.am.get_last_local_change().ok_or_else(|| anyhow!("no change was made"))?;
        let hash = change.hash().to_string();
        let deps: Vec<String> = change.deps().iter().map(|h| h.to_string()).collect();
        let plain = change.raw_bytes().to_vec();
        let data = keys.encrypt(&self.key_id, &plain)?;
        let id = entry_id(&self.id, &hash, &deps);
        let dependency_ids = deps
            .iter()
            .map(|h| self.entry_ids.get(h).cloned().ok_or_else(|| anyhow!("no entry for change {h}")))
            .collect::<Result<_>>()?;
        self.entry_ids.insert(hash, id.clone());
        let mut e = Entry {
            meta: EntryMeta {
                entry_type: kind.into(),
                id,
                content_hash: sha256_hex(&data),
                doc_id: self.id.clone(),
                dependency_ids,
                created_at: now,
                receipt_order: None,
                created_by_public_key: who.signing_public_pem.clone(),
                decryption_key_id: self.key_id.clone(),
                signature: String::new(),
                metadata_signature: None,
                original_size: plain.len() as i64,
                encrypted_size: data.len() as i64,
                received_at: None,
                received_by_public_key: None,
                received_date_signature: None,
                attachment_refs: None,
                provenance: None,
                recipients: None,
                extra: Default::default(),
            },
            data,
        };
        e.sign(who)?;
        Ok(e)
    }
}
