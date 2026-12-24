//! Documents as Automerge changes in encrypted, signed entries.
use crate::crypto::{sha256_hex, unb64, Identity, KeyRing};
use crate::entry::{Entry, EntryMeta};
use crate::ids;
use crate::trust::{Reason, Trust};
use crate::{now_ms, Store};
use anyhow::{anyhow, bail, ensure, Result};
use automerge::{transaction::Transactable, AutoCommit, AutoSerde, Change, ObjId, ObjType, Prop, ReadDoc, ScalarValue, ROOT};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Creates the empty list `_attachments`. Must never change: the entry id of
/// every document with a chosen id depends on it.
const FIRST_CHANGE: &str = "hW9Kg7Ve+0UBLwAIAAAAAAAAAMABAQAAAAUVDjQBQgJWAnACfwxfYXR0YWNobWVudHMBfwJ/AH8A";

pub struct Document {
    pub id: String,
    pub deleted: bool,
    pub am: AutoCommit,
    /// Entries that were left out, with the reason.
    pub refused: Vec<(String, Reason)>,
    key_id: String,
    /// Automerge hash -> entry id, needed for `dependencyIds`.
    entry_ids: HashMap<String, String>,
}

impl Document {
    /// Replays the entries that `trust` accepts. `None` replays everything and is
    /// meant for tools; applications always pass the directory.
    pub fn load(store: &Store, keys: &KeyRing, doc_id: &str, trust: Option<Trust>) -> Result<Self> {
        Self::load_until(store, keys, doc_id, None, |m| trust.map_or(Ok(None), |t| t.directory.judge(m, t.db_id)))
    }

    /// Replays what `judge` has no objection to, as of the author time `until`.
    pub fn load_until(
        store: &Store,
        keys: &KeyRing,
        doc_id: &str,
        until: Option<i64>,
        judge: impl Fn(&EntryMeta) -> Result<Option<Reason>>,
    ) -> Result<Self> {
        let mut entries = store.doc_entries(doc_id)?;
        // Snapshots and attachment chunks are derived or side data.
        entries.retain(|e| e.meta.is_replay() && until.is_none_or(|t| e.meta.created_at <= t));
        entries.sort_by(|a, b| a.meta.replay_order().cmp(&b.meta.replay_order()));
        let refused = refuse(&mut entries, judge)?;
        let mut am = AutoCommit::new();
        let mut buf = Vec::new();
        let mut entry_ids = HashMap::new();
        let mut key_id = "default".to_string();
        let mut deleted = false;
        for e in &entries {
            let m = &e.meta;
            key_id.clone_from(&m.decryption_key_id);
            match m.entry_type.as_str() {
                "doc_delete" => deleted = true,
                "doc_undelete" => deleted = false,
                _ => {}
            }
            if let Some((_, h)) = m.id.rsplit_once('_') {
                entry_ids.insert(h.to_string(), m.id.clone());
            }
            buf.extend(keys.decrypt(&m.decryption_key_id, &e.data)?);
        }
        if buf.is_empty() {
            bail!("document {doc_id} not found or without trusted entries ({} refused)", refused.len());
        }
        am.load_incremental(&buf)?;
        Ok(Self { id: doc_id.into(), deleted, am, refused, key_id, entry_ids })
    }

    pub fn to_json(&self) -> Result<Value> {
        Ok(serde_json::to_value(AutoSerde::from(&self.am))?)
    }

    /// New document; returns it with its `doc_create` entry (not stored yet).
    pub fn create(keys: &KeyRing, who: &Identity, fields: &[(&str, Value)]) -> Result<(Self, Entry)> {
        Self::create_as(&ids::doc_id(None), "default", keys, who, fields)
    }

    pub fn create_as(id: &str, key_id: &str, keys: &KeyRing, who: &Identity, fields: &[(&str, Value)]) -> Result<(Self, Entry)> {
        let mut d = Self {
            id: id.into(),
            deleted: false,
            am: AutoCommit::new(),
            refused: vec![],
            key_id: key_id.into(),
            entry_ids: HashMap::new(),
        };
        d.am.put_object(ROOT, "_attachments", ObjType::List)?;
        let e = d.write("doc_create", keys, who, fields, &[])?;
        Ok((d, e))
    }

    /// New document under an id of the caller's choice. Its first change is the
    /// same everywhere, so two devices that create it apart end up with one
    /// document. Fields must follow as a separate change.
    pub fn create_named(id: &str, key_id: &str, keys: &KeyRing, who: &Identity) -> Result<(Self, Entry)> {
        let valid = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
        ensure!(id.starts_with(|c: char| c.is_ascii_lowercase()) && id.chars().all(valid), "invalid document id {id:?}");
        let mut d = Self {
            id: id.into(),
            deleted: false,
            am: AutoCommit::new(),
            refused: vec![],
            key_id: key_id.into(),
            entry_ids: HashMap::new(),
        };
        d.am.load_incremental(&unb64(FIRST_CHANGE)?)?;
        let change = d.am.get_changes(&[]).pop().ok_or_else(|| anyhow!("no first change"))?;
        let e = d.entry("doc_create", keys, who, change, now_ms())?;
        Ok((d, e))
    }

    pub fn change(&mut self, keys: &KeyRing, who: &Identity, fields: &[(&str, Value)]) -> Result<Entry> {
        self.edit(keys, who, fields, &[])
    }
    /// Sets fields and takes others away.
    pub fn edit(&mut self, keys: &KeyRing, who: &Identity, fields: &[(&str, Value)], remove: &[&str]) -> Result<Entry> {
        self.write("doc_change", keys, who, fields, remove)
    }

    fn write(&mut self, kind: &str, keys: &KeyRing, who: &Identity, fields: &[(&str, Value)], remove: &[&str]) -> Result<Entry> {
        let now = now_ms();
        for (k, v) in fields {
            match (v, self.am.get(ROOT, *k)?) {
                (Value::String(s), Some((automerge::Value::Object(ObjType::Text), id))) => self.am.update_text(&id, s)?,
                _ => put(&mut self.am, &ROOT, Prop::from(*k), v, false)?,
            }
        }
        for k in remove {
            if self.am.get(ROOT, *k)?.is_some() {
                self.am.delete(ROOT, *k)?;
            }
        }
        if kind == "doc_change" {
            self.am.put(ROOT, "_lastModified", now)?;
        }
        self.am.commit();
        let change = self.am.get_last_local_change().ok_or_else(|| anyhow!("no change was made"))?;
        self.entry(kind, keys, who, change, now)
    }

    /// The signed entry for a change of this document.
    fn entry(&mut self, kind: &str, keys: &KeyRing, who: &Identity, change: Change, now: i64) -> Result<Entry> {
        let hash = change.hash().to_string();
        let deps: Vec<String> = change.deps().iter().map(|h| h.to_string()).collect();
        let plain = change.raw_bytes().to_vec();
        let data = keys.encrypt(&self.key_id, &plain)?;
        let id = ids::doc_entry_id(&self.id, &hash, &deps);
        let dependency_ids =
            deps.iter().map(|h| self.entry_ids.get(h).cloned().ok_or_else(|| anyhow!("no entry for change {h}"))).collect::<Result<_>>()?;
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
                extra: [("entryVersion".to_string(), Value::from(2))].into_iter().collect(),
            },
            data,
        };
        e.sign(who)?;
        Ok(e)
    }
}

/// Writes a value as the TypeScript side does: strings become mergeable text,
/// lists and maps replace what was there.
fn put(am: &mut AutoCommit, at: &ObjId, key: Prop, v: &Value, insert: bool) -> Result<()> {
    let kind = match v {
        Value::String(_) => ObjType::Text,
        Value::Array(_) => ObjType::List,
        Value::Object(_) => ObjType::Map,
        _ => {
            let scalar = match v {
                Value::Bool(b) => ScalarValue::Boolean(*b),
                Value::Number(n) => n.as_i64().map_or_else(|| ScalarValue::F64(n.as_f64().unwrap_or(0.0)), ScalarValue::Int),
                _ => ScalarValue::Null,
            };
            match key {
                Prop::Seq(i) if insert => am.insert(at, i, scalar)?,
                key => am.put(at, key, scalar)?,
            }
            return Ok(());
        }
    };
    let id = match key {
        Prop::Seq(i) if insert => am.insert_object(at, i, kind)?,
        key => am.put_object(at, key, kind)?,
    };
    match v {
        Value::String(s) => am.splice_text(&id, 0, 0, s)?,
        Value::Array(list) => {
            for (i, v) in list.iter().enumerate() {
                put(am, &id, Prop::Seq(i), v, true)?;
            }
        }
        Value::Object(map) => {
            for (k, v) in map {
                put(am, &id, Prop::from(k.as_str()), v, false)?;
            }
        }
        _ => unreachable!("handled above"),
    }
    Ok(())
}

/// Removes entries that do not count, together with everything that builds on them.
fn refuse(entries: &mut Vec<Entry>, judge: impl Fn(&EntryMeta) -> Result<Option<Reason>>) -> Result<Vec<(String, Reason)>> {
    let mut out: Vec<(String, Reason)> = vec![];
    let mut bad: HashSet<String> = HashSet::new();
    let mut created = false;
    for e in entries.iter() {
        let second = e.meta.entry_type == "doc_create" && created;
        let reason = match judge(&e.meta)? {
            None if second => Some(Reason::OpTypeMismatch),
            r => r,
        };
        match reason {
            Some(r) => {
                bad.insert(e.meta.id.clone());
                out.push((e.meta.id.clone(), r));
            }
            None => created |= e.meta.entry_type == "doc_create",
        }
    }
    // Until nothing changes: clocks can order a change before what it builds on.
    loop {
        let more: Vec<String> = entries
            .iter()
            .filter(|e| !bad.contains(&e.meta.id) && e.meta.dependency_ids.iter().any(|d| bad.contains(d)))
            .map(|e| e.meta.id.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        for id in more {
            bad.insert(id.clone());
            out.push((id, Reason::CascadeDependent));
        }
    }
    entries.retain(|e| !bad.contains(&e.meta.id));
    Ok(out)
}
