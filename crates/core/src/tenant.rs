//! An open tenant: one user's identity and keys, the databases and the directory
//! that says whom to trust (reference: `BaseMindooTenant.ts`).
use crate::crypto::{verify_ed25519, Identity, KeyRing};
use crate::doc::Document;
use crate::keys::{KeyBag, PUBLIC_INFOS_KEY};
use crate::trust::{norm, Directory, Trust, DIRECTORY_DB, HEAD};
use crate::user::{PrivateUserId, PublicUserId};
use crate::{ids, validate, Entry, Store};
use anyhow::{bail, ensure, Result};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

type SharedStore = Arc<Mutex<Store>>;

pub struct Tenant {
    id: String,
    root_admin_pem: String,
    user: PublicUserId,
    who: Identity,
    keys: Mutex<KeyBag>,
    /// None keeps everything in memory.
    dir: Option<PathBuf>,
    stores: Mutex<HashMap<(String, Kind), SharedStore>>,
    /// With the store position it was read at.
    directory: Mutex<Option<(i64, Arc<Directory>)>>,
}

/// Each database has two stores.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Docs,
    Attachments,
}
impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Docs => "docs",
            Kind::Attachments => "attachments",
        }
    }
}

impl Tenant {
    /// `user` works in the tenant and must not be its administrator: that key is
    /// only for changes to the directory.
    pub fn open(id: &str, root_admin_pem: &str, user: &PrivateUserId, password: &str, keys: KeyBag, dir: Option<PathBuf>) -> Result<Self> {
        ensure!(
            norm(root_admin_pem) != norm(&user.user_signing_key_pair.public_key),
            "Invalid openTenant configuration: currentUser must not be the administration identity"
        );
        ensure!(keys.get(id, PUBLIC_INFOS_KEY).is_some(), "Missing required directory access key {PUBLIC_INFOS_KEY} of tenant {id}");
        Ok(Self {
            id: id.into(),
            root_admin_pem: root_admin_pem.into(),
            user: user.to_public(),
            who: user.unlock(password)?,
            keys: Mutex::new(keys),
            dir,
            stores: Mutex::default(),
            directory: Mutex::default(),
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn root_admin(&self) -> &str {
        &self.root_admin_pem
    }
    pub fn user(&self) -> &PublicUserId {
        &self.user
    }
    /// The bag, for adding and removing keys. Holds a lock.
    pub fn keys(&self) -> MutexGuard<'_, KeyBag> {
        self.keys.lock().unwrap()
    }
    pub(crate) fn ring(&self) -> KeyRing {
        self.keys().ring(&self.id)
    }

    pub fn encrypt(&self, plain: &[u8], key_id: &str) -> Result<Vec<u8>> {
        self.ring().encrypt(key_id, plain)
    }
    pub fn decrypt(&self, data: &[u8], key_id: &str) -> Result<Vec<u8>> {
        self.ring().decrypt(key_id, data)
    }
    pub fn sign(&self, message: &[u8]) -> Vec<u8> {
        self.who.sign(message)
    }
    /// False also for a correct signature of someone the tenant does not trust now.
    pub fn verify(&self, message: &[u8], signature: &[u8], pem: &str) -> Result<bool> {
        Ok(self.is_trusted(pem)? && verify_ed25519(pem, message, signature)?)
    }
    /// The administrator or a device with a grant, as of now.
    pub fn is_trusted(&self, pem: &str) -> Result<bool> {
        let d = self.directory()?;
        Ok(d.is_admin_at(pem, HEAD) || d.is_granted_at(pem, HEAD))
    }

    /// The entries of a database, whether or not the user may open it. For servers;
    /// others use `open_db`.
    pub fn store(&self, db_id: &str, kind: Kind) -> Result<SharedStore> {
        validate::database_id(db_id)?;
        let mut stores = self.stores.lock().unwrap();
        let key = (db_id.to_string(), kind);
        if let Some(s) = stores.get(&key) {
            return Ok(s.clone());
        }
        let store = match &self.dir {
            Some(d) => Store::open_dir(d.join(db_id).join(kind.name()))?,
            None => Store::in_memory()?,
        };
        let store = Arc::new(Mutex::new(store));
        stores.insert(key, store.clone());
        Ok(store)
    }
    /// The same database for the same id, as long as the tenant is open. Fails for
    /// one the tenant's rules keep the user out of.
    pub fn open_db(&self, db_id: &str) -> Result<Db<'_>> {
        validate::database_id(db_id)?;
        if let Some(why) = self.denies_db(&self.who.signing_public_pem, db_id)? {
            bail!(why);
        }
        Ok(Db { tenant: self, id: db_id.into(), store: self.store(db_id, Kind::Docs)?, until: None })
    }
    /// Read-only view of what authors had written until `at`.
    pub fn open_db_at(&self, db_id: &str, at: i64) -> Result<Db<'_>> {
        Ok(Db { until: Some(at), ..self.open_db(db_id)? })
    }

    /// Who is trusted, up to the last stored directory entry.
    // Reads the whole directory again after every change. Good for thousands of
    // entries; a larger directory needs an incremental version.
    pub fn directory(&self) -> Result<Arc<Directory>> {
        let store = self.store(DIRECTORY_DB, Kind::Docs)?;
        let store = store.lock().unwrap();
        let mut cached = self.directory.lock().unwrap();
        let at = store.max_order();
        match &*cached {
            Some((seen, d)) if *seen == at => Ok(d.clone()),
            _ => {
                let d = Arc::new(Directory::load(&store, &self.ring(), &self.root_admin_pem)?);
                *cached = Some((at, d.clone()));
                Ok(d)
            }
        }
    }
}

/// A database of an open tenant.
pub struct Db<'a> {
    tenant: &'a Tenant,
    id: String,
    store: Arc<Mutex<Store>>,
    until: Option<i64>,
}

impl Db<'_> {
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn tenant(&self) -> &Tenant {
        self.tenant
    }
    /// Both see the same data.
    pub fn is_same(&self, other: &Db) -> bool {
        Arc::ptr_eq(&self.store, &other.store) && self.until == other.until
    }
    pub fn is_read_only(&self) -> bool {
        self.until.is_some()
    }
    /// The store, for syncing. Holds a lock.
    pub fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap()
    }

    pub fn get(&self, doc_id: &str) -> Result<Document> {
        // Before the store is locked: the directory may be this very store.
        let directory = self.tenant.directory()?;
        let keys = self.tenant.ring();
        let d = if self.id == DIRECTORY_DB {
            // Directory entries follow their own rules, applied when it was read.
            Document::load_until(&self.store(), &keys, doc_id, self.until, |m| {
                Ok(directory.refused.iter().find(|(id, _)| *id == m.id).map(|(_, r)| *r))
            })?
        } else {
            let t = Trust { directory: &directory, db_id: &self.id };
            Document::load_until(&self.store(), &keys, doc_id, self.until, |m| t.directory.judge(m, t.db_id))?
        };
        ensure!(!d.deleted, "document {doc_id} is deleted");
        Ok(d)
    }

    /// None if there is no such document or it was deleted.
    pub fn find(&self, doc_id: &str) -> Result<Option<Document>> {
        let known = !self.store().doc_metas(doc_id)?.is_empty();
        Ok(if known { self.get(doc_id).ok() } else { None })
    }

    /// `id` None makes a new id. Fails for one that is taken.
    pub fn create(&self, id: Option<&str>, fields: &[(&str, Value)]) -> Result<Document> {
        self.create_as(&self.tenant.who, id, crate::keys::DEFAULT_KEY, fields)
    }
    pub fn change(&self, doc: &mut Document, fields: &[(&str, Value)]) -> Result<()> {
        self.change_as(&self.tenant.who, doc, fields)
    }

    pub(crate) fn create_as(&self, who: &Identity, id: Option<&str>, key_id: &str, fields: &[(&str, Value)]) -> Result<Document> {
        self.check_writable(who)?;
        let keys = self.tenant.ring();
        let Some(id) = id else {
            let (doc, entry) = Document::create_as(&ids::doc_id(None), key_id, &keys, who, fields)?;
            self.put(&[entry])?;
            return Ok(doc);
        };
        ensure!(self.store().doc_metas(id)?.is_empty(), "document {id} exists already");
        let (mut doc, first) = Document::create_named(id, key_id, &keys, who)?;
        let mut entries = vec![first];
        if !fields.is_empty() {
            entries.push(doc.change(&keys, who, fields)?);
        }
        self.put(&entries)?;
        Ok(doc)
    }
    pub(crate) fn change_as(&self, who: &Identity, doc: &mut Document, fields: &[(&str, Value)]) -> Result<()> {
        self.edit_as(who, doc, fields, &[])
    }
    pub(crate) fn edit_as(&self, who: &Identity, doc: &mut Document, fields: &[(&str, Value)], remove: &[&str]) -> Result<()> {
        self.check_writable(who)?;
        let entry = doc.edit(&self.tenant.ring(), who, fields, remove)?;
        self.put(&[entry])
    }
    fn put(&self, entries: &[Entry]) -> Result<()> {
        self.store().put(entries)?;
        Ok(())
    }
    fn check_writable(&self, who: &Identity) -> Result<()> {
        if self.is_read_only() {
            bail!("database \"{}\" is opened in time travel read-only mode", self.id);
        }
        // Everyone would ignore such an entry, so it must not be stored either.
        let ok = self.id != DIRECTORY_DB || self.tenant.directory()?.is_admin_at(&who.signing_public_pem, HEAD);
        ensure!(
            ok,
            "Signing key pair mismatch: the private key belongs to neither the root admin key nor an active delegated admin of this tenant"
        );
        Ok(())
    }
}
