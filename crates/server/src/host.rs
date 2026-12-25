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
use mindoodb_core::transfer::{Ack, Class, Rejected};
use mindoodb_core::trust::{Directory, DIRECTORY_DB, HEAD};
use mindoodb_core::{Entry, EntryMeta, Store, Tenant};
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

/// The entries of a store that a device may see.
#[derive(Default)]
pub struct View {
    /// Document keys the user has lost.
    revoked: HashSet<String>,
    /// A device to be erased sees at most the document that says so.
    only: Option<Option<String>>,
    /// Only documents of the user's own.
    own: Option<Own>,
}
impl View {
    pub fn is_open(&self) -> bool {
        self.knows_all() && self.own.is_none()
    }
    /// Without `own`: for questions about ids the device has already. Would the answer
    /// be no, it would offer the entries again and again.
    pub fn knows_all(&self) -> bool {
        self.revoked.is_empty() && self.only.is_none()
    }
    pub fn admits(&self, m: &EntryMeta) -> bool {
        self.only.as_ref().is_none_or(|doc| doc.as_deref() == Some(&m.doc_id)) && !self.revoked.contains(&m.decryption_key_id)
    }
    /// `store` is the one the entry is in.
    pub fn shows(&self, store: &Store, m: &EntryMeta) -> Result<bool> {
        Ok(self.admits(m) && self.own.as_ref().map_or(Ok(true), |o| o.has(store, &m.doc_id))?)
    }
    /// Another one for a limited view. When the limit goes, clients start over instead
    /// of missing what they were not shown.
    pub fn epoch(&self, store: &Store) -> String {
        format!("{}{}", store.epoch, if self.own.is_some() { ":scope:own" } else { "" })
    }
}

/// Which documents belong to the person behind a device (`docReadScope: "own"`).
struct Own {
    key: String,
    directory: Arc<Directory>,
    /// Attachments name their document, which is in the other store. That one is
    /// always locked second.
    docs: Option<Arc<Mutex<Store>>>,
    decided: Mutex<HashMap<String, bool>>,
}
impl Own {
    fn is_mine(&self, creator: (&str, i64)) -> bool {
        self.directory.is_same_person(creator, (&self.key, HEAD))
    }
    /// No for a document whose first entry is not here.
    fn has(&self, store: &Store, doc: &str) -> Result<bool> {
        if let Some(known) = self.decided.lock().unwrap().get(doc) {
            return Ok(*known);
        }
        let creator = match &self.docs {
            Some(docs) => docs.lock().unwrap().creator(doc)?,
            None => store.creator(doc)?,
        };
        let mine = creator.is_some_and(|(key, at)| self.is_mine((&key, at)));
        self.decided.lock().unwrap().insert(doc.into(), mine);
        Ok(mine)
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
    pub fn enter(&self, who: &Token, db: &str, kind: Kind) -> Result<View, Refused> {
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
        let own = self.tenant.is_limited_to_own(key, db)?.then(|| -> Result<Own> {
            let docs = if kind == Kind::Attachments { Some(self.store(db, Kind::Docs)?) } else { None };
            Ok(Own { key: key.clone(), directory: self.tenant.directory()?, docs, decided: Mutex::default() })
        });
        Ok(View { revoked, only: None, own: own.transpose()? })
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
        let view = self.enter(who, db, kind)?;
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
        for asked in self.tenant.purge_requests()? {
            let (request, db, docs) = (asked.doc, asked.request.db_id, asked.request.doc_ids);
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
        let mut files = files.lock().unwrap();
        let mut docs = docs.lock().unwrap();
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
        if let Some(own) = &self.view.own {
            // A file may arrive before its document: then its own author decides.
            let creator = if m.entry_type == "doc_create" { None } else { created };
            if !own.is_mine(creator.unwrap_or((author, judged_at))) {
                return no(Class::Policy, "writes into a document outside the principal's read scope");
            }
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
