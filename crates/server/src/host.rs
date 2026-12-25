//! A tenant as a server keeps it: who may read what, and which entries it takes
//! (reference: `ServerNetworkContentAddressedStore.ts`). Knows nothing of HTTP.
use crate::purges::Purges;
use anyhow::Result;
use mindoodb_core::builtin::{self, is_personal_doc};
use mindoodb_core::crypto::{b64, rsa_wrap, sha256_hex, Witness};
use mindoodb_core::join::Delivery;
use mindoodb_core::keys::{Version, PUBLIC_INFOS_KEY};
use mindoodb_core::login::{same_key, Logins, Token};
use mindoodb_core::rights::{JOIN_REQUESTS_DB, USER_DIRECTORY_DB};
use mindoodb_core::tenant::Kind;
use mindoodb_core::trust::{DIRECTORY_DB, HEAD};
use mindoodb_core::{Entry, EntryMeta, Store, Tenant};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// Why a whole request is refused.
#[derive(Debug)]
pub enum Refused {
    /// The request itself is wrong.
    Invalid(String),
    /// The device may not do this.
    Denied(String),
    Failed(anyhow::Error),
}
impl From<anyhow::Error> for Refused {
    fn from(e: anyhow::Error) -> Self {
        Self::Failed(e)
    }
}

/// What becomes of a refused entry: with `signature` it is lost for good, a right
/// (`policy`) may come back.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Class {
    Signature,
    UntrustedKey,
    RevokedKey,
    Policy,
    Purged,
}
#[derive(Debug, Serialize)]
pub struct Rejected {
    pub id: String,
    pub reason: String,
    #[serde(rename = "rejectionClass")]
    pub class: Class,
}
#[derive(Debug, Default, Serialize)]
pub struct Ack {
    /// The metadata as stored, for new entries and for known ones.
    pub receipts: Vec<EntryMeta>,
    pub rejected: Vec<Rejected>,
}

/// The entries of a store that a device may see.
#[derive(Debug, Default)]
pub struct View {
    /// Document keys the user has lost.
    revoked: HashSet<String>,
    /// A device to be erased sees at most the document that says so.
    only: Option<Option<String>>,
}
impl View {
    pub fn is_open(&self) -> bool {
        self.revoked.is_empty() && self.only.is_none()
    }
    pub fn shows(&self, m: &EntryMeta) -> bool {
        self.only.as_ref().is_none_or(|doc| doc.as_deref() == Some(&m.doc_id)) && !self.revoked.contains(&m.decryption_key_id)
    }
}

pub struct Host {
    pub tenant: Tenant,
    pub logins: Logins,
    witness: Witness,
    /// Locked while entries are checked and written: then nothing that is being
    /// purged slips in again, and an entry gets one receipt only.
    purges: Mutex<Purges>,
}

/// The first entry of a document, stored or on its way.
struct Origin {
    author: String,
    at: i64,
}

impl Host {
    pub fn new(tenant: Tenant, logins: Logins, witness: Witness, purges: Purges) -> Result<Self> {
        let host = Self { tenant, logins, witness, purges: Mutex::new(purges) };
        host.purge(&mut host.purges.lock().unwrap())?;
        Ok(host)
    }

    /// Whether a device may use a database, and what it sees there.
    pub fn enter(&self, who: &Token, db: &str) -> Result<View, Refused> {
        mindoodb_core::validate::database_id(db).map_err(|e| Refused::Invalid(e.to_string()))?;
        let key = &who.device_signing_key;
        if who.wipe {
            let doc = if db == DIRECTORY_DB { self.tenant.wipe_doc(key)? } else { None };
            return Ok(View { only: Some(doc), ..Default::default() });
        }
        if let Some(why) = self.tenant.refuses_db(key, db)? {
            return Err(Refused::Denied(why));
        }
        let revoked = if db == DIRECTORY_DB { HashSet::new() } else { self.tenant.revoked_keys(key)? };
        Ok(View { revoked, only: None })
    }

    /// What a device on a grant needs to open the tenant.
    pub fn deliver(&self, signing_key: &str) -> Result<Option<Delivery>> {
        let Some(device) = self.tenant.device_by_signing_key(signing_key)? else { return Ok(None) };
        // Copied: what follows needs the keys as well.
        let versions: Vec<Version> = self.tenant.keys().versions(self.tenant.id(), PUBLIC_INFOS_KEY).into_iter().cloned().collect();
        let wrap = |v: &Version| Ok(b64(&rsa_wrap(&device.encryption_public_key, &v.key)?));
        let mut wrapped = versions.iter().map(wrap).collect::<Result<Vec<_>>>()?;
        let Some(newest) = wrapped.first().cloned() else { return Ok(None) };
        if wrapped.len() == 1 {
            wrapped.clear();
        }
        let user = self.tenant.user_of_device(signing_key)?.unwrap_or_default();
        let grants = self.tenant.grants(&user)?;
        let first = grants.first().map(|(_, g)| g);
        Ok(Some(Delivery {
            tenant_id: self.tenant.id().into(),
            admin_signing_public_key: self.tenant.root_admin().into(),
            admin_encryption_public_key: self.logins.known.first().map(|a| a.encryption_key.clone()).unwrap_or_default(),
            wrapped_public_infos_key: newest,
            wrapped_public_infos_keys: wrapped,
            wrapped_join_response: device.welcome().map(String::from),
            username_hash: first.and_then(|g| g["username_hash"].as_str()).map(String::from),
            identity_hashes: first.and_then(|g| serde_json::from_value(g["identity_hashes"].clone()).ok()).unwrap_or_default(),
        }))
    }

    pub fn store(&self, db: &str, kind: Kind) -> Result<Arc<Mutex<Store>>> {
        self.tenant.store(db, kind)
    }

    /// Checks entries and stores the good ones. One bad entry does not stop the others.
    pub fn put(&self, who: &Token, db: &str, kind: Kind, entries: Vec<Entry>, now: i64) -> Result<Ack, Refused> {
        let view = self.enter(who, db)?;
        if who.wipe {
            return Err(Refused::Denied("Device is targeted for remote wipe and may not push entries".into()));
        }
        let mut purges = self.purges.lock().unwrap();
        let store = self.store(db, kind)?;
        let ids: Vec<String> = entries.iter().map(|e| e.meta.id.clone()).collect();
        let known: HashMap<String, EntryMeta> = {
            let store = store.lock().unwrap();
            let present = store.present(&ids)?;
            let metas = present.iter().map(|id| store.get_meta(id));
            metas.filter_map(Result::transpose).map(|m| m.map(|m| (m.id.clone(), m))).collect::<Result<_>>()?
        };
        let check = Check { host: self, db, now, view, rules: self.tenant.directory()?.rules_at(HEAD), batch: first_entries(&entries) };
        let (mut ack, mut good) = (Ack::default(), vec![]);
        for mut e in entries {
            if let Some((class, why)) = check.before_known(&e, &purges) {
                ack.rejected.push(Rejected { reason: format!("Entry {} {why}", e.meta.id), id: e.meta.id, class });
                continue;
            }
            if let Some(stored) = known.get(&e.meta.id) {
                ack.receipts.push(stored.clone());
                continue;
            }
            let keeps = self.keeps_receipt(&e.meta, db);
            let judged_at = e.meta.received_at.filter(|_| keeps).unwrap_or(now);
            if let Some((class, why)) = check.refuse(&e, judged_at)? {
                ack.rejected.push(Rejected { reason: format!("Entry {} {why}", e.meta.id), id: e.meta.id, class });
                continue;
            }
            let has_version = e.meta.extra.get("entryVersion").is_some_and(|v| !v.is_null());
            if !keeps && has_version && !same_key(&e.meta.created_by_public_key, &self.witness.public_pem) {
                self.witness.stamp(&mut e.meta, db, now);
            }
            ack.receipts.push(e.meta.clone());
            good.push(e);
        }
        store.lock().unwrap().put(&good)?;
        if db == DIRECTORY_DB && !good.is_empty() {
            self.purge(&mut purges)?;
        }
        Ok(ack)
    }

    /// Another server that this one trusts; its receipts count here.
    fn is_server(&self, key: &str) -> bool {
        self.logins.servers.read().unwrap().iter().any(|s| same_key(&s.signing_key, key))
    }
    /// A receipt of this server or of one it trusts stays; any other is replaced.
    fn keeps_receipt(&self, m: &EntryMeta, db: &str) -> bool {
        let by = m.received_by_public_key.as_deref().unwrap_or_default();
        let trusted = same_key(by, &self.witness.public_pem) || self.is_server(by);
        trusted && m.verify_witness(db)
    }

    /// Carries out what administrators asked to erase.
    fn purge(&self, purges: &mut Purges) -> Result<()> {
        let mut did = false;
        for (request, db, docs) in self.tenant.purge_requests()? {
            if purges.is_done(&request) || mindoodb_core::validate::database_id(&db).is_err() {
                continue;
            }
            // Written down first, so that nobody can bring the documents back.
            purges.add(&db, &docs)?;
            for doc in docs.iter().filter(|d| !Purges::is_request(&db, d)) {
                self.erase(&db, doc)?;
            }
            purges.finish(request)?;
            did = true;
        }
        if did {
            // Attachments another document used may be free now.
            for (db, doc) in purges.all() {
                self.erase(&db, &doc)?;
            }
        }
        Ok(())
    }
    fn erase(&self, db: &str, doc: &str) -> Result<()> {
        let (docs, files) = (self.store(db, Kind::Docs)?, self.store(db, Kind::Attachments)?);
        let (mut docs, mut files) = (docs.lock().unwrap(), files.lock().unwrap());
        mindoodb_core::store::purge(&mut docs, &mut files, doc).map(|_| ())
    }
}

fn first_entries(entries: &[Entry]) -> HashMap<String, Entry> {
    let created = entries.iter().filter(|e| e.meta.entry_type == "doc_create");
    created.map(|e| (e.meta.doc_id.clone(), e.clone())).collect()
}

type Why = Option<(Class, String)>;

struct Check<'a> {
    host: &'a Host,
    db: &'a str,
    now: i64,
    view: View,
    rules: mindoodb_core::access::Rules,
    /// New documents of this request: their first entries are not stored yet.
    batch: HashMap<String, Entry>,
}

impl Check<'_> {
    /// Holds for entries the server has as well.
    fn before_known(&self, e: &Entry, purges: &Purges) -> Why {
        if self.view.revoked.contains(&e.meta.decryption_key_id) {
            return Some((Class::RevokedKey, "carries a revoked decryptionKeyId and may not be pushed".into()));
        }
        let purged = purges.has(self.db, &e.meta.doc_id);
        purged.then(|| (Class::Purged, "belongs to a purged document and may not be pushed".into()))
    }

    fn refuse(&self, e: &Entry, judged_at: i64) -> Result<Why> {
        let (m, tenant) = (&e.meta, &self.host.tenant);
        let author = m.created_by_public_key.as_str();
        let directory = tenant.directory()?;
        let no = |class, why: &str| Ok(Some((class, why.to_string())));
        let mut write = builtin::Write {
            db: self.db,
            op: &m.entry_type,
            doc: &m.doc_id,
            signer: author,
            root_admin: tenant.root_admin(),
            is_admin: directory.is_admin_at(author, judged_at),
            ..Default::default()
        };
        // Join requests are not taken from outside at all yet, so no server key
        // may create them either.
        if self.db == DIRECTORY_DB || self.db == JOIN_REQUESTS_DB {
            if let Some(why) = builtin::refuse(&write) {
                return no(Class::Policy, &format!("denied: {why}"));
            }
        }
        if !tenant.is_trusted(author)? && !self.host.is_server(author) {
            return no(Class::UntrustedKey, "was not signed by a trusted user");
        }
        if sha256_hex(&e.data) != m.content_hash {
            return no(Class::Signature, "content hash does not match its payload");
        }
        if self.db != DIRECTORY_DB && m.metadata_signature.is_none() && directory.needs_metadata_signature(self.now) {
            return no(Class::Signature, "must carry a v2 metadata signature (tenant requires v2 as of the configured cutoff)");
        }
        if e.verify().is_err() {
            return no(Class::Signature, "has an invalid author signature");
        }
        let origin = self.origin(e)?;
        if self.db == USER_DIRECTORY_DB {
            // As in the reference, these rules count from now even with an older receipt.
            write.is_admin = directory.is_admin_at(author, self.now);
            write.signer_hash = directory.user_hash_at(author, self.now);
            write.creator_hash = origin.as_ref().and_then(|o| directory.user_hash_at(&o.author, self.now));
            let doc_hash = if is_personal_doc(&m.doc_id) { None } else { self.named_in(e)? };
            write.doc_hash = doc_hash.as_deref();
            if let Some(why) = builtin::refuse(&write) {
                return no(Class::Policy, &format!("denied by userdirectory invariant: {why}"));
            }
        }
        let created = origin.as_ref().map(|o| (o.author.as_str(), o.at));
        let may = tenant.may_write(&self.rules, e, self.db, created)?;
        if !may.allowed {
            return no(Class::Policy, &format!("denied by Tier 1 policy: {}", may.reason));
        }
        Ok(None)
    }

    /// Who created the entry's document. One that is stored counts more than what
    /// this request claims.
    fn origin(&self, e: &Entry) -> Result<Option<Origin>> {
        // Attachments name their document, which is in the other store.
        let docs = self.host.store(self.db, Kind::Docs)?;
        let stored = docs.lock().unwrap().doc_metas(&e.meta.doc_id)?;
        let of = |m: &EntryMeta, at| Origin { author: m.created_by_public_key.clone(), at };
        if let Some(m) = stored.iter().find(|m| m.entry_type == "doc_create") {
            return Ok(Some(of(m, m.received_at.unwrap_or(m.created_at))));
        }
        Ok(self.new_doc(e).map(|c| of(&c.meta, self.now)))
    }
    fn new_doc(&self, e: &Entry) -> Option<&Entry> {
        self.batch.get(&e.meta.doc_id).filter(|c| c.verify().is_ok())
    }
    /// `username_hash` of a document in the user directory.
    fn named_in(&self, e: &Entry) -> Result<Option<String>> {
        let docs = self.host.store(self.db, Kind::Docs)?;
        let stored = docs.lock().unwrap().doc_entries(&e.meta.doc_id)?.into_iter().find(|e| e.meta.entry_type == "doc_create");
        let first = stored.as_ref().or_else(|| self.new_doc(e));
        let plain = first.and_then(|f| self.host.tenant.decrypt(&f.data, &f.meta.decryption_key_id).ok());
        Ok(plain.and_then(|p| builtin::username_hash(&p).ok()).flatten())
    }
}
