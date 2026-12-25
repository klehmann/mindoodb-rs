//! A tenant as a server keeps it: who may read what, and which entries it takes
//! (reference: `ServerNetworkContentAddressedStore.ts`). Knows nothing of HTTP.
use crate::mail::Counters;
use crate::purges::Purges;
use anyhow::Result;
use mindoodb_core::builtin::{self, is_personal_doc};
use mindoodb_core::crypto::{b64, rsa_wrap, sha256_hex, Witness};
use mindoodb_core::join::Delivery;
use mindoodb_core::keys::{Version, PUBLIC_INFOS_KEY};
use mindoodb_core::login::{same_key, Logins, Token};
use mindoodb_core::personal::{asked_to_purge, refuse_purge, Access, Deposit};
use mindoodb_core::rights::{JOIN_REQUESTS_DB, USER_DIRECTORY_DB};
use mindoodb_core::sealed::Block;
use mindoodb_core::tenant::Kind;
use mindoodb_core::transfer::{Ack, Class, Rejected, PURGE_REQUEST_PREFIX};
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
    /// None for a device to be erased.
    access: Option<Access>,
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
    mail: Mutex<HashMap<(String, Kind), Counters>>,
}

/// The first entry of a document, stored or on its way.
struct Origin {
    author: String,
    at: i64,
}

impl Host {
    pub fn new(tenant: Tenant, logins: Logins, witness: Witness, purges: Purges) -> Result<Self> {
        let host = Self { tenant, logins, witness, purges: Mutex::new(purges), mail: Mutex::default() };
        host.purge(&mut host.purges.lock().unwrap())?;
        Ok(host)
    }

    /// Whether a device may read a database, and what it sees there.
    pub fn enter(&self, who: &Token, db: &str, kind: Kind) -> Result<View, Refused> {
        let view = self.enter_to_put(who, db, kind)?;
        if view.access.as_ref().is_some_and(|a| a.deposit().is_some()) {
            return Err(Refused::Denied(format!("Database \"{db}\" allows this user to deposit sealed documents only, not to read")));
        }
        Ok(view)
    }
    /// The same, also for a device that may only drop documents there. Makes no files of a
    /// database for someone who is refused.
    pub fn enter_to_put(&self, who: &Token, db: &str, kind: Kind) -> Result<View, Refused> {
        mindoodb_core::validate::database_id(db).map_err(|e| Refused::Invalid(e.to_string()))?;
        let key = &who.device_signing_key;
        if who.wipe {
            let doc = if db == DIRECTORY_DB { self.tenant.wipe_doc(key)? } else { None };
            return Ok(View { only: Some(doc), ..Default::default() });
        }
        let access = self.tenant.db_access(key, db)?;
        if let Some(why) = access.refusal(db) {
            return Err(Refused::Denied(why));
        }
        let revoked = if db == DIRECTORY_DB { HashSet::new() } else { self.tenant.revoked_keys(key)? };
        let limited = access.reads() && self.tenant.is_limited_to_own(key, db)?;
        let own = limited.then(|| -> Result<Own> {
            let docs = if kind == Kind::Attachments { Some(self.store(db, Kind::Docs)?) } else { None };
            Ok(Own { key: key.clone(), directory: self.tenant.directory()?, docs, decided: Mutex::default() })
        });
        Ok(View { access: Some(access), revoked, only: None, own: own.transpose()? })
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
        let view = self.enter_to_put(who, db, kind)?;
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
        let mut entries = entries;
        // They refer to documents that may be deleted by the same request.
        entries.sort_by_key(|e| e.meta.doc_id.starts_with(PURGE_REQUEST_PREFIX));
        let is_personal = self.tenant.owner_of(db)?.is_some();
        let check = Check {
            host: self,
            who,
            db,
            kind,
            is_personal,
            now,
            view,
            rules: self.tenant.directory()?.rules_at(HEAD),
            batch: first_entries(&entries),
        };
        let (mut ack, mut good) = (Ack::default(), vec![]);
        for mut e in entries {
            if let Some((class, why)) = check.before_known(&e, &purges) {
                ack.rejected.push(rejected(e, class, &why));
                continue;
            }
            if let Some(stored) = known.get(&e.meta.id) {
                ack.receipts.push(stored.clone());
                continue;
            }
            let keeps = self.keeps_receipt(&e.meta, db);
            let judged_at = e.meta.received_at.filter(|_| keeps).unwrap_or(now);
            if let Some((class, why)) = check.refuse(&e, judged_at, &good)? {
                ack.rejected.push(rejected(e, class, &why));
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
        if is_personal && kind == Kind::Docs && !good.is_empty() {
            self.purge_personal(&mut purges, db)?;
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
    /// Carries out what the owner of a personal database asked to erase there.
    fn purge_personal(&self, purges: &mut Purges, db: &str) -> Result<()> {
        let store = self.store(db, Kind::Docs)?;
        let mut asked = vec![];
        {
            let (store, mut after) = (store.lock().unwrap(), PURGE_REQUEST_PREFIX.to_string());
            loop {
                let ids = store.doc_ids(&after, 500)?;
                let Some(last) = ids.last() else { break };
                after.clone_from(last);
                let more = after.starts_with(PURGE_REQUEST_PREFIX);
                for id in ids.into_iter().filter(|id| id.starts_with(PURGE_REQUEST_PREFIX) && !purges.is_done(&format!("{db}/{id}"))) {
                    asked.extend(store.doc_entries(&id)?.into_iter().find(|e| e.meta.entry_type == "doc_create"));
                }
                if !more {
                    break;
                }
            }
        }
        for request in asked {
            let Some(docs) = self.asked_to_purge(&request) else { continue };
            let docs: Vec<String> = docs.into_iter().filter(|d| !d.starts_with(PURGE_REQUEST_PREFIX)).collect();
            purges.add(db, &docs)?;
            docs.iter().try_for_each(|d| self.erase(db, d))?;
            purges.finish(format!("{db}/{}", request.meta.doc_id))?;
        }
        Ok(())
    }
    fn asked_to_purge(&self, request: &Entry) -> Option<Vec<String>> {
        asked_to_purge(&self.tenant.decrypt(&request.data, &request.meta.decryption_key_id).ok()?)
    }
    /// How many documents and senders of internal mail are remembered for a store.
    pub fn mail_counters(&self, db: &str, kind: Kind) -> (usize, usize) {
        self.mail.lock().unwrap().get(&(db.to_string(), kind)).map_or((0, 0), Counters::sizes)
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

fn rejected(e: Entry, class: Class, why: &str) -> Rejected {
    let gap = if why.starts_with(':') { "" } else { " " };
    Rejected { reason: format!("Entry {}{gap}{why}", e.meta.id), id: e.meta.id, class }
}

struct Check<'a> {
    host: &'a Host,
    who: &'a Token,
    db: &'a str,
    kind: Kind,
    is_personal: bool,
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

    /// `good`: entries of this request that are accepted already.
    fn refuse(&self, e: &Entry, judged_at: i64, good: &[Entry]) -> Result<Why> {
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
        let deposit = self.view.access.as_ref().and_then(Access::deposit);
        if let Some(d) = deposit {
            if let Some((class, why)) = self.refuse_deposit(e, d, good)? {
                return Ok(Some((class, format!(": {why}"))));
            }
        }
        if let Some(why) = self.view.access.as_ref().and_then(|a| a.refuses_write(self.db, &m.doc_id)) {
            return no(Class::Policy, &format!(": {why}"));
        }
        if self.is_personal && self.kind == Kind::Docs && m.doc_id.starts_with(PURGE_REQUEST_PREFIX) {
            let access = tenant.db_access(author, self.db)?;
            let asked = self.host.asked_to_purge(e);
            let docs = self.host.store(self.db, Kind::Docs)?;
            let history = |doc: &str| {
                let mut all = docs.lock().unwrap().doc_metas(doc)?;
                all.extend(good.iter().filter(|g| g.meta.doc_id == doc).map(|g| g.meta.clone()));
                Ok(all)
            };
            if let Some(why) = refuse_purge(m, &access, asked.as_deref(), history)? {
                return no(Class::Policy, &format!(": {why}"));
            }
        }
        if deposit.is_some() {
            // The right to drop documents is all it needs.
            return Ok(None);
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

    /// What someone may drop who reads nothing: new sealed documents of their own.
    fn refuse_deposit(&self, e: &Entry, d: &Deposit, good: &[Entry]) -> Result<Why> {
        let m = &e.meta;
        let no = |why: String| Ok(Some((Class::Policy, why)));
        if !d.doc_ids.is_empty() && !d.doc_ids.iter().any(|p| m.doc_id.starts_with(p)) {
            let all: Vec<String> = d.doc_ids.iter().map(|p| format!("\"{p}\"")).collect();
            return no(format!("deposited document ids must start with {}", all.join(" or ")));
        }
        if m.doc_id.is_empty() || m.decryption_key_id != format!("$sealed:{}", m.doc_id) {
            return no("deposit-only principals may only push documents sealed with their own key ($sealed:<docId>)".into());
        }
        if !same_key(&m.created_by_public_key, &self.who.device_signing_key) {
            return no("deposit-only principals may only push entries they signed themselves".into());
        }
        let is_new = m.entry_type == "doc_create";
        if m.entry_type == "attachment_chunk" {
            if self.kind != Kind::Attachments {
                return no("attachment chunks belong in the attachment store".into());
            }
        } else if !is_new {
            return no(format!("deposit-only principals may only create documents, not push {}", m.entry_type));
        } else {
            let wraps = Block::of(m).map_or(0, |b| b.all_wraps().count());
            if !(1..=d.max_recipients).contains(&wraps) {
                return no(format!("a deposited document needs 1 to {} recipient wraps (has {wraps})", d.max_recipients));
            }
            let docs = self.host.store(self.db, self.kind)?;
            let known = docs.lock().unwrap().has_doc(&m.doc_id)? || good.iter().any(|g| g.meta.doc_id == m.doc_id);
            if known {
                return Ok(Some((Class::Exists, format!("document {} already exists", m.doc_id))));
            }
        }
        let Some(limits) = d.limits else { return Ok(None) };
        let mut mail = self.host.mail.lock().unwrap();
        let counters = mail.entry((self.db.into(), self.kind)).or_default();
        let over = counters.count(limits, &m.doc_id, &m.created_by_public_key, e.data.len() as u64, is_new, self.now);
        Ok(over.map(|why| (Class::Policy, why)))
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
