//! Documents as Automerge changes in encrypted, signed entries.
use crate::crypto::{sha256_hex, unb64, Identity, KeyRing};
use crate::edit::{self, At, DocumentUpdate, Draft, FieldType, Move, Path, RichSpan};
use crate::entry::{Entry, EntryMeta};
use crate::files::{self, Files};
use crate::ids;
use crate::trust::{Reason, Trust};
use crate::value::{self, As};
use crate::{now_ms, plan, Store};
use anyhow::{anyhow, ensure, Result};
use automerge::transaction::{CommitOptions, Transactable};
use automerge::{AutoCommit, Change, ChangeHash, ObjType, ROOT};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Creates the empty list `_attachments`. Must never change: the entry id of
/// every document with a chosen id depends on it.
const FIRST_CHANGE: &str = "hW9Kg7Ve+0UBLwAIAAAAAAAAAMABAQAAAAUVDjQBQgJWAnACfwxfYXR0YWNobWVudHMBfwJ/AH8A";

/// Why there is no document to work with. Find out with `Error::downcast_ref`.
#[derive(Clone, Debug, PartialEq)]
pub enum Gone {
    Deleted(String),
    /// Not there, or nothing in it counts.
    NotFound(String),
}
impl std::error::Error for Gone {}
impl std::fmt::Display for Gone {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Gone::Deleted(id) => write!(f, "document {id} is deleted"),
            Gone::NotFound(id) => write!(f, "document {id} not found or without trusted entries"),
        }
    }
}

pub struct Document {
    pub id: String,
    pub deleted: bool,
    pub am: AutoCommit,
    /// Entries that were left out, with the reason.
    pub refused: Vec<(String, Reason)>,
    /// When its newest entry was written.
    pub last_modified: i64,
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
        entries.retain(|e| e.meta.is_replay());
        if let Some(t) = until {
            // Clocks differ: what builds on something later is later, too.
            let mut later: HashSet<String> = HashSet::new();
            loop {
                let before = entries.len();
                entries.retain(|e| {
                    let ok = e.meta.created_at <= t && !e.meta.dependency_ids.iter().any(|d| later.contains(d));
                    if !ok {
                        later.insert(e.meta.id.clone());
                    }
                    ok
                });
                if entries.len() == before {
                    break;
                }
            }
        }
        entries.sort_by(|a, b| a.meta.replay_order().cmp(&b.meta.replay_order()));
        let refused = refuse(&mut entries, |e| &e.meta, judge)?;
        let mut am = AutoCommit::new();
        let mut buf = Vec::new();
        let mut entry_ids = HashMap::new();
        let mut key_id = "default".to_string();
        let deleted = plan::is_deleted(entries.iter().map(|e| &e.meta));
        let mut last_modified = 0;
        for e in &entries {
            let m = &e.meta;
            last_modified = last_modified.max(m.created_at);
            key_id.clone_from(&m.decryption_key_id);
            if let Some((_, h)) = m.id.rsplit_once('_') {
                entry_ids.insert(h.to_string(), m.id.clone());
            }
            buf.extend(keys.decrypt(&m.decryption_key_id, &e.data)?);
        }
        if buf.is_empty() {
            return Err(Gone::NotFound(doc_id.into()).into());
        }
        am.load_incremental(&buf)?;
        Ok(Self { id: doc_id.into(), deleted, am, refused, last_modified, key_id, entry_ids })
    }

    pub fn to_json(&self) -> Result<Value> {
        value::read(&self.am, &ROOT, ObjType::Map, As::Plain)
    }
    pub fn get(&self, path: impl Into<Path>) -> Result<Option<Value>> {
        edit::get(&self.am, &path.into())
    }
    pub fn field_type(&self, path: impl Into<Path>) -> Result<Option<FieldType>> {
        edit::field_type(&self.am, &ROOT, &path.into())
    }
    /// A text with its formatting.
    pub fn spans(&self, path: impl Into<Path>) -> Result<Vec<RichSpan>> {
        edit::spans(&self.am, &path.into())
    }
    pub fn key_id(&self) -> &str {
        &self.key_id
    }
    /// The state the document is in, to base later edits on.
    pub fn heads(&mut self) -> Vec<String> {
        self.am.get_heads().iter().map(ToString::to_string).collect()
    }
    /// Marks that stay at their character while the text around it changes, on every
    /// device. `heads` reads the text as it was then.
    pub fn cursors(&self, path: impl Into<Path>, at: &[At], to: Move, heads: Option<&[String]>) -> Result<Vec<String>> {
        edit::cursors(&self.am, &path.into(), at, to, heads.map(edit::heads).transpose()?.as_deref())
    }
    /// Where the marks are now, or were at `heads`.
    pub fn resolve_cursors(&self, path: impl Into<Path>, cursors: &[String], heads: Option<&[String]>) -> Result<Vec<usize>> {
        edit::resolve_cursors(&self.am, &path.into(), cursors, heads.map(edit::heads).transpose()?.as_deref())
    }
    /// Whether the document was read with this entry, or decided against it.
    pub(crate) fn knows(&self, entry_id: &str) -> bool {
        entry_id.rsplit_once('_').is_some_and(|(_, hash)| self.entry_ids.contains_key(hash))
            || self.refused.iter().any(|(id, _)| id == entry_id)
    }

    /// New document; returns it with its `doc_create` entry (not stored yet).
    pub fn create(keys: &KeyRing, who: &Identity, fields: &[(&str, Value)]) -> Result<(Self, Entry)> {
        Self::create_as(&ids::doc_id(None), "default", keys, who, fields)
    }

    pub fn create_as(id: &str, key_id: &str, keys: &KeyRing, who: &Identity, fields: &[(&str, Value)]) -> Result<(Self, Entry)> {
        Self::create_with(id, key_id, keys, who, None, |d| edit::set_all(d, fields))
    }
    pub(crate) fn create_with(
        id: &str,
        key_id: &str,
        keys: &KeyRing,
        who: &Identity,
        files: Option<&Files>,
        f: impl FnOnce(&mut Draft) -> Result<()>,
    ) -> Result<(Self, Entry)> {
        let mut d = Self {
            id: id.into(),
            deleted: false,
            am: AutoCommit::new(),
            refused: vec![],
            last_modified: 0,
            key_id: key_id.into(),
            entry_ids: HashMap::new(),
        };
        let e = d.write("doc_create", keys, who, None, files, |d| {
            d.set("_attachments", Value::Array(vec![]))?;
            f(d)
        })?;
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
            last_modified: 0,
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
        self.write("doc_change", keys, who, None, None, |d| {
            edit::set_all(d, fields)?;
            remove.iter().try_for_each(|k| d.remove(*k))
        })
    }

    /// A patch or several kinds of edits.
    pub fn update(&mut self, keys: &KeyRing, who: &Identity, update: impl Into<DocumentUpdate>) -> Result<Entry> {
        let update = update.into();
        update.check()?;
        self.write("doc_change", keys, who, update.base()?.as_deref(), None, |d| d.apply(&update))
    }

    /// One change and its entry. `base` makes it against an older state and merges
    /// it. When anything fails the document stays as it was.
    pub(crate) fn write(
        &mut self,
        kind: &str,
        keys: &KeyRing,
        who: &Identity,
        base: Option<&[ChangeHash]>,
        files: Option<&Files>,
        f: impl FnOnce(&mut Draft) -> Result<()>,
    ) -> Result<Entry> {
        let now = now_ms();
        let before = self.am.get_heads();
        let older = base.filter(|b| b.len() != before.len() || !before.iter().all(|h| b.contains(h)));
        let mut fork = older.map(|b| self.am.fork_at(b)).transpose()?;
        let am = fork.as_mut().unwrap_or(&mut self.am);
        let done = f(&mut Draft::new(am, files)).and_then(|()| {
            if kind != "doc_create" {
                am.put(ROOT, "_lastModified", now)?;
            }
            Ok(())
        });
        if let Err(e) = done {
            am.rollback();
            return Err(e);
        }
        let options = || CommitOptions::default().with_time(now / 1000);
        if am.commit_with(options()).is_none() {
            // Nothing differs, even the time is the same.
            am.empty_change(options());
        }
        let change = am.get_last_local_change().ok_or_else(|| anyhow!("no change was made"))?;
        if let Some(fork) = &mut fork {
            self.am.merge(fork)?;
        }
        let entry = self.entry(kind, keys, who, change, now);
        if entry.is_err() {
            self.back_to(&before)?;
        }
        entry
    }
    /// Takes back changes that could not be stored: nothing may build on them.
    pub(crate) fn back_to(&mut self, heads: &[ChangeHash]) -> Result<()> {
        self.am = self.am.fork_at(heads)?;
        Ok(())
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
        // A deleted document needs none of its files.
        let attachment_refs = if kind == "doc_delete" { None } else { files::refs(&self.am)? };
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
                attachment_refs,
                provenance: None,
                recipients: None,
                extra: [("entryVersion".to_string(), Value::from(2))].into_iter().collect(),
            },
            data,
        };
        e.sign(who)?;
        match kind {
            "doc_delete" => self.deleted = true,
            "doc_undelete" => self.deleted = false,
            _ => {}
        }
        self.last_modified = now;
        Ok(e)
    }
}

/// Removes entries that do not count, together with everything that builds on them.
pub(crate) fn refuse<T>(
    entries: &mut Vec<T>,
    meta: impl Fn(&T) -> &EntryMeta,
    judge: impl Fn(&EntryMeta) -> Result<Option<Reason>>,
) -> Result<Vec<(String, Reason)>> {
    let mut out: Vec<(String, Reason)> = vec![];
    let mut bad: HashSet<String> = HashSet::new();
    let mut created = false;
    for e in entries.iter().map(&meta) {
        let second = e.entry_type == "doc_create" && created;
        let reason = match judge(e)? {
            None if second => Some(Reason::OpTypeMismatch),
            r => r,
        };
        match reason {
            Some(r) => {
                bad.insert(e.id.clone());
                out.push((e.id.clone(), r));
            }
            None => created |= e.entry_type == "doc_create",
        }
    }
    // Until nothing changes: clocks can order a change before what it builds on.
    loop {
        let more: Vec<String> = entries
            .iter()
            .map(&meta)
            .filter(|e| !bad.contains(&e.id) && e.dependency_ids.iter().any(|d| bad.contains(d)))
            .map(|e| e.id.clone())
            .collect();
        if more.is_empty() {
            break;
        }
        for id in more {
            bad.insert(id.clone());
            out.push((id, Reason::CascadeDependent));
        }
    }
    entries.retain(|e| !bad.contains(&meta(e).id));
    Ok(out)
}
