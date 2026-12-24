//! Who may sign what, derived from the tenant's `directory` database
//! (docs/accesscontrol.md §5.4, §6.4, §6.5, §6.13 in the TypeScript repo).
//!
//! The root admin key is the only fixed anchor. From it follow delegated admin
//! keys, trusted witnesses and user grants, each with the times at which they
//! were valid. Entries are judged at their trusted time, so revoking a device
//! does not rewrite its earlier work.
//!
//! Not supported yet, therefore refused (never accepted unchecked): devices
//! certified by a person (userkeys.md §9.6), guest tickets, join requests, and
//! policy rules about WHAT an author may do.
use crate::crypto::{sha256_hex, KeyRing};
use crate::entry::{Entry, EntryMeta};
use crate::{now_ms, Store};
use anyhow::{Context, Result};
use automerge::{AutoCommit, AutoSerde};
use serde_json::Value;
use std::collections::HashMap;

pub const DIRECTORY_DB: &str = "directory";
/// "Now" as a decision time: the newest known directory state.
pub const HEAD: i64 = i64::MAX;
const CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;
const ADMIN_KEY: &str = "acl_adminkey_";
const WITNESS: &str = "acl_trustedwitness_";
const DEFAULT_POLICY: &str = "acl_defaultpolicy";

/// Why an entry does not count.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    InvalidSignature,
    UntrustedAuthor,
    InvalidWitnessReceipt,
    /// Builds on an entry that does not count.
    CascadeDependent,
    /// A second `doc_create`.
    OpTypeMismatch,
}

/// Document state after one entry; `data` is None while deleted.
struct Revision {
    at: i64,
    data: Option<Value>,
}

/// PEM without whitespace, the form in which keys are compared.
pub(crate) fn norm(pem: &str) -> String {
    pem.split_whitespace().collect()
}

impl EntryMeta {
    /// Order in which a document's entries are replayed.
    pub(crate) fn replay_order(&self) -> (i64, &str) {
        (self.received_at.unwrap_or(self.created_at), &self.id)
    }
    pub(crate) fn is_replay(&self) -> bool {
        matches!(self.entry_type.as_str(), "doc_create" | "doc_change" | "doc_delete" | "doc_undelete")
    }
    fn receipt_time(&self) -> Option<i64> {
        self.received_by_public_key.as_ref().and(self.received_date_signature.as_ref()).and(self.received_at)
    }
}

#[derive(Default)]
pub struct Directory {
    root: String,
    /// Signing key -> [from, to) spans in which some grant listed it.
    grants: HashMap<String, Vec<(i64, i64)>>,
    witnesses: HashMap<String, Vec<(i64, i64)>>,
    admins: HashMap<String, Vec<Revision>>,
    /// A default policy exists and does not switch the checks off.
    enforced: bool,
    /// From this trusted time on, entries need the signature over the metadata.
    metadata_signature_since: Option<i64>,
    /// Current user grants, groups and settings by document id, oldest first.
    pub(crate) records: Vec<(String, Value)>,
    /// Documents left out for lack of a key.
    pub unreadable: Vec<String>,
    /// Directory entries that were ignored.
    pub refused: Vec<(String, Reason)>,
}

impl Directory {
    pub fn load(store: &Store, keys: &KeyRing, root_admin_pem: &str) -> Result<Self> {
        let mut d = Self { root: norm(root_admin_pem), ..Default::default() };
        let mut docs: Vec<(String, Vec<Entry>)> = vec![];
        let mut after = String::new();
        loop {
            let ids = store.doc_ids(&after, 500)?;
            let Some(last) = ids.last() else { break };
            after.clone_from(last);
            for id in ids {
                let mut entries = vec![];
                for e in store.doc_entries(&id)? {
                    if !e.meta.is_replay() {
                        continue;
                    }
                    match e.verify() {
                        Ok(()) => entries.push(e),
                        Err(_) => d.refused.push((e.meta.id, Reason::InvalidSignature)),
                    }
                }
                docs.push((id, entries));
            }
        }
        // First what only the root may write. It decides about all other entries.
        let (root_only, other): (Vec<_>, Vec<_>) =
            docs.into_iter().partition(|(id, _)| id.starts_with(ADMIN_KEY) || id.starts_with(WITNESS));
        // Witnesses as the admin check sees them: un-stamped entries count from
        // their author time, because the check must not depend on itself.
        let mut stamped_by: HashMap<String, Vec<(i64, i64)>> = HashMap::new();
        for (id, entries) in root_only {
            let (mine, foreign): (Vec<_>, Vec<_>) = entries.into_iter().partition(|e| norm(&e.meta.created_by_public_key) == d.root);
            d.refused.extend(foreign.into_iter().map(|e| (e.meta.id, Reason::UntrustedAuthor)));
            if id.starts_with(ADMIN_KEY) {
                let revs = replay(mine, keys, |m| m.received_at.unwrap_or(m.created_at))?;
                let key = revs.iter().rev().find_map(|r| text(r.data.as_ref()?, "signingPublicKey")).map(norm);
                // The document id is derived from the key it speaks for.
                if let Some(k) = key.filter(|k| id == admin_doc_id(k)) {
                    d.admins.insert(k, revs);
                }
            } else {
                let named = |v: &Value| {
                    let key = text(v, "witnessPublicKey").filter(|_| is_acl(v, "trustedwitness"));
                    key.map(norm).into_iter().collect::<Vec<_>>()
                };
                add_spans(&mut stamped_by, &replay(mine.clone(), keys, |m| m.received_at.unwrap_or(m.created_at))?, named);
                add_spans(&mut d.witnesses, &replay(mine, keys, |m| m.trusted_time(HEAD))?, named);
            }
        }
        for (id, entries) in other {
            let mut good = vec![];
            for e in entries {
                match d.judge_directory_entry(&e.meta, &stamped_by)? {
                    None => good.push(e),
                    Some(r) => d.refused.push((e.meta.id, r)),
                }
            }
            // Servers lack the tenant key. A grant or setting they cannot read
            // gives nothing, so it is left out. An access rule must not vanish
            // that way: then reading the directory fails.
            if !id.starts_with("acl_") && good.iter().any(|e| !keys.has(&e.meta.decryption_key_id)) {
                d.unreadable.push(id);
                continue;
            }
            let revs = replay(good, keys, |m| m.trusted_time(HEAD))?;
            add_spans(&mut d.grants, &revs, granted_keys);
            if let Some(v) = revs
                .last()
                .and_then(|r| r.data.as_ref())
                .filter(|v| matches!(v["form"].as_str(), Some("useroperation" | "group" | "dbsettings" | "tenantsettings")))
            {
                d.records.push((id.clone(), v.clone()));
            }
            if id == DEFAULT_POLICY {
                let head = revs.iter().rev().find_map(|r| r.data.as_ref()).filter(|v| is_acl(v, "defaultpolicy"));
                d.enforced = head.is_some_and(|v| v["disableAllAccessChecksAndPolicies"] != true);
                d.metadata_signature_since = head.and_then(|v| v["requireMetadataSignatureSince"].as_f64()).map(|v| v as i64);
            }
        }
        Ok(d)
    }

    /// A delegated admin's entry counts only with the receipt of a witness that
    /// was trusted then. An offline or backdated one never makes it in.
    fn judge_directory_entry(&self, m: &EntryMeta, witnesses: &HashMap<String, Vec<(i64, i64)>>) -> Result<Option<Reason>> {
        if norm(&m.created_by_public_key) == self.root {
            return Ok(None);
        }
        let Some(at) = m.receipt_time() else {
            return Ok(Some(Reason::UntrustedAuthor));
        };
        if !self.is_admin_at(&m.created_by_public_key, at) {
            return Ok(Some(Reason::UntrustedAuthor));
        }
        Ok((!receipt_ok(m, DIRECTORY_DB, witnesses)?).then_some(Reason::InvalidWitnessReceipt))
    }

    /// Root always; a delegated admin while its window covers `at`.
    pub fn is_admin_at(&self, pem: &str, at: i64) -> bool {
        let key = norm(pem);
        if key == self.root {
            return true;
        }
        let at = if at == HEAD { now_ms() } else { at };
        let mut window: Option<(i64, i64)> = None;
        for r in self.admins.get(&key).into_iter().flatten().filter(|r| r.at <= at) {
            let active = window.filter(|(from, to)| (*from..*to).contains(&r.at));
            window =
                r.data.as_ref().filter(|v| is_acl(v, "adminkey") && text(v, "signingPublicKey").is_some_and(|k| norm(k) == key)).map(|v| {
                    let ms = |k: &str| v[k].as_f64().map(|x| x as i64);
                    let asked = ms("validFrom");
                    // Neither end may lie before the revision that set it.
                    let from = match active {
                        Some((from, _)) if asked.is_none_or(|a| a <= r.at) => from,
                        _ => asked.unwrap_or(r.at).max(r.at),
                    };
                    (from, ms("validUntil").map_or(HEAD, |u| u.max(r.at)))
                });
        }
        window.is_some_and(|(from, to)| (from..to).contains(&at))
    }

    /// Whether a user grant listed the key as an active device at `at`.
    pub fn is_granted_at(&self, pem: &str, at: i64) -> bool {
        covers(&self.grants, pem, at)
    }
    pub fn is_witness_at(&self, pem: &str, at: i64) -> bool {
        covers(&self.witnesses, pem, at)
    }

    pub fn is_enforced(&self) -> bool {
        self.enforced
    }

    /// Judges one entry of a data database. Expects a valid content hash and
    /// author signature (`Entry::verify`), which every pull checks.
    ///
    /// With access control on, an author must have been trusted at the entry's
    /// trusted time, and that time needs a valid receipt. With it off, tenants may
    /// have no trusted witness at all, so grants are judged as of now.
    pub fn judge(&self, m: &EntryMeta, db_id: &str) -> Result<Option<Reason>> {
        let claimed = m.received_at.is_some() || m.received_by_public_key.is_some() || m.received_date_signature.is_some();
        let receipt = claimed && receipt_ok(m, db_id, &self.witnesses)?;
        // An incomplete receipt is an invalid one: `receivedAt` picks the time an
        // author is judged at and is not covered by the author's signature.
        if self.enforced && claimed && !receipt {
            return Ok(Some(Reason::InvalidWitnessReceipt));
        }
        let at = if self.enforced || receipt { m.trusted_time(HEAD) } else { HEAD };
        let granted = self.is_granted_at(&m.created_by_public_key, if self.enforced { at } else { HEAD });
        if !granted && !self.is_admin_at(&m.created_by_public_key, at) {
            return Ok(Some(Reason::UntrustedAuthor));
        }
        if m.metadata_signature.is_none() && self.metadata_signature_since.is_some_and(|since| m.trusted_time(HEAD) >= since) {
            return Ok(Some(Reason::InvalidSignature));
        }
        Ok(None)
    }
}

/// Directory plus the database whose entries are judged.
#[derive(Clone, Copy)]
pub struct Trust<'a> {
    pub directory: &'a Directory,
    pub db_id: &'a str,
}

fn receipt_ok(m: &EntryMeta, db_id: &str, witnesses: &HashMap<String, Vec<(i64, i64)>>) -> Result<bool> {
    let (Some(at), Some(by)) = (m.receipt_time(), &m.received_by_public_key) else {
        return Ok(false);
    };
    Ok(m.receipt_scheme().is_none_or(|s| s == crate::receipt::SCHEME)
        && at <= now_ms().saturating_add(CLOCK_SKEW_MS)
        && covers(witnesses, by, at)
        && m.verify_witness(db_id))
}

fn covers(spans: &HashMap<String, Vec<(i64, i64)>>, pem: &str, at: i64) -> bool {
    // An open span ends at HEAD and includes it.
    spans.get(&norm(pem)).into_iter().flatten().any(|(from, to)| *from <= at && (at < *to || *to == HEAD))
}

fn add_spans(out: &mut HashMap<String, Vec<(i64, i64)>>, revs: &[Revision], keys: impl Fn(&Value) -> Vec<String>) {
    for (i, r) in revs.iter().enumerate() {
        let to = revs.get(i + 1).map_or(HEAD, |n| n.at);
        // Of several revisions at one time only the last counts.
        if to == r.at && i + 1 < revs.len() {
            continue;
        }
        for k in r.data.iter().flat_map(&keys) {
            out.entry(k).or_default().push((r.at, to));
        }
    }
}

/// States of one document in the order of `time`.
fn replay(mut entries: Vec<Entry>, keys: &KeyRing, time: impl Fn(&EntryMeta) -> i64) -> Result<Vec<Revision>> {
    entries.sort_by(|a, b| (time(&a.meta), a.meta.created_at, &a.meta.id).cmp(&(time(&b.meta), b.meta.created_at, &b.meta.id)));
    let (mut am, mut deleted, mut out) = (AutoCommit::new(), false, vec![]);
    for e in &entries {
        // Failing is safer than skipping: this could be a revocation.
        let plain = keys.decrypt(&e.meta.decryption_key_id, &e.data).with_context(|| format!("directory entry {}", e.meta.id))?;
        am.load_incremental(&plain).with_context(|| format!("directory entry {}", e.meta.id))?;
        match e.meta.entry_type.as_str() {
            "doc_delete" => deleted = true,
            "doc_create" | "doc_undelete" => deleted = false,
            _ => {}
        }
        let data = if deleted { None } else { Some(serde_json::to_value(AutoSerde::from(&am))?) };
        out.push(Revision { at: time(&e.meta), data });
    }
    Ok(out)
}

fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v[key].as_str().filter(|s| !s.trim().is_empty())
}
fn is_acl(v: &Value, kind: &str) -> bool {
    v["form"] == "accesscontrol" && v["type"] == kind
}

/// `acl_adminkey_` + fingerprint; the fingerprint is lower-case hex, which the
/// document id encoding leaves as it is.
fn admin_doc_id(normalized_pem: &str) -> String {
    format!("{ADMIN_KEY}{}", sha256_hex(normalized_pem.as_bytes()))
}

/// Active device keys of a grant document. Once the current list form exists it
/// decides alone, also when it is empty (that is a full revocation).
fn granted_keys(v: &Value) -> Vec<String> {
    if v["form"] != "useroperation" || v["type"] != "grantaccess" || !v["username_hash"].is_string() {
        return vec![];
    }
    let pems: Vec<&str> = if v["userKeyPairs"].is_array() || v["revokedUserKeyPairs"].is_array() {
        v["userKeyPairs"].as_array().into_iter().flatten().filter_map(|p| text(p, "signingPublicKey")).collect()
    } else if let Some(list) = v["userSigningPublicKeys"].as_array() {
        list.iter().filter_map(Value::as_str).collect()
    } else {
        text(v, "userSigningPublicKey").into_iter().collect()
    };
    let mut out: Vec<String> = pems.into_iter().map(norm).filter(|k| !k.is_empty()).collect();
    out.sort();
    out.dedup();
    out
}
