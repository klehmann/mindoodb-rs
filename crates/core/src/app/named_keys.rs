//! Keys with a name, which only some people of the tenant have. See `crate::distribution`.
use super::App;
use crate::crypto::{random, stored_iterations, EncryptedPrivateKey, PBKDF2_ITERATIONS};
use crate::distribution::{Distribution, Recipient, Share};
use crate::keys::{KeyBag, Version, DEFAULT_KEY, GUEST_SHARE_PREFIX};
use crate::trust::HEAD;
use crate::{clock, names};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Documents that are created with it can only be read by these people.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NamedKey {
    pub id: String,
    pub title: String,
    pub comment: Option<String>,
    /// Who has it. Empty if it is not shared: whoever imported it has it.
    pub people: Vec<String>,
    /// Whether this device has it.
    pub is_here: bool,
    /// Whether administrators give it to people. Otherwise it was made or imported on this device.
    pub is_shared: bool,
    /// Those on this device, newest first. New documents are written with the first one, and each opens what was written
    /// with it.
    pub versions: Vec<KeyVersion>,
}

/// A key can have several versions under its name, each on its own: from `renew_key`, or imported from elsewhere.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyVersion {
    /// The same on all devices, and says nothing about the key itself.
    pub id: String,
    /// When it was made, in milliseconds since 1970. None if nobody noted it.
    pub created: Option<i64>,
    /// When it came to this device.
    pub added: Option<i64>,
}

/// Keys in a file, each version encrypted with a password. The same as in Haven.
#[derive(Serialize, Deserialize)]
struct KeyFile {
    version: u32,
    keys: Vec<KeyInFile>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyInFile {
    #[serde(rename = "type")]
    kind: String,
    tenant_id: String,
    key_id: String,
    encrypted_key: EncryptedPrivateKey,
}

/// Not the one of all members, nor those that the database makes for itself.
fn can_be_named(id: &str) -> bool {
    !id.trim().is_empty() && !id.starts_with('$') && !id.starts_with(GUEST_SHARE_PREFIX) && id != DEFAULT_KEY
}

impl App {
    /// Without the keys that everybody gets.
    fn named_keys(&self) -> Result<Vec<Distribution>> {
        let mut all = self.tenant.key_distributions()?;
        all.retain(|d| d.key_id != DEFAULT_KEY && !d.key_id.starts_with('$'));
        Ok(all)
    }
    fn distribution(&self, id: &str) -> Result<Distribution> {
        let found = self.named_keys()?.into_iter().find(|d| d.key_id == id);
        found.with_context(|| format!("there is no key \"{id}\""))
    }
    fn has_key(&self, id: &str) -> bool {
        self.tenant.keys().get(self.tenant.id(), id).is_some()
    }
    fn versions_of_key(&self, id: &str) -> Vec<KeyVersion> {
        let keys = self.tenant.keys();
        let one = |v: &Version| KeyVersion { id: v.fingerprint(), created: v.created_at, added: v.added_at };
        keys.versions(self.tenant.id(), id).into_iter().map(one).collect()
    }
    /// A new version, which counts as the newest even if another one came from a device whose clock is ahead. Returns its id.
    fn add_version(&self, id: &str) -> Result<String> {
        let (mut keys, tenant) = (self.tenant.keys(), self.tenant.id());
        let newest = keys.versions(tenant, id).first().and_then(|v| v.created_at);
        let created = clock::now().max(newest.map_or(0, |at| at.saturating_add(1)));
        let version = Version { key: random::<32>().to_vec(), created_at: Some(created), added_at: Some(clock::now()) };
        let print = version.fingerprint();
        keys.set_added(tenant, id, version)?;
        Ok(print)
    }
    /// Returns whether it was there.
    fn drop_version(&self, id: &str, version: &str) -> bool {
        let (mut keys, tenant) = (self.tenant.keys(), self.tenant.id());
        let at = keys.versions(tenant, id).iter().position(|v| v.fingerprint() == version);
        at.inspect(|at| keys.delete_version(tenant, id, *at)).is_some()
    }
    /// The people of a key as they shall be from now on.
    fn write_key(&self, d: &Distribution, people: &[String], gone: &[String]) -> Result<()> {
        let admin = self.need_admin()?;
        let mut push: Vec<Recipient> = vec![];
        for name in people {
            // Whoever was removed from the tenant has no device that could open it.
            if self.tenant.user_devices(name)?.is_empty() {
                continue;
            }
            push.push(match self.tenant.wrap_key_for_user(&d.key_id, name)? {
                Some(r) => r,
                None => self.tenant.wrap_key_for_devices(&d.key_id, name)?,
            });
        }
        let versions = self.tenant.key_versions(&d.key_id);
        let (title, comment) = (d.title.as_deref(), d.comment.as_deref());
        self.tenant.publish_key(&admin, &Share { key_id: &d.key_id, versions, title, comment, push, pull: gone.to_vec() })
    }
    fn names_of_key(d: &Distribution) -> Result<(Vec<String>, Vec<String>)> {
        let names = |hashes: &[String], names: &Option<Vec<String>>| match names {
            None if !hashes.is_empty() => bail!("the names of those with the key \"{}\" cannot be read", d.key_id),
            names => Ok(names.clone().unwrap_or_default()),
        };
        Ok((names(&d.push_hashes, &d.push_names)?, names(&d.pull_hashes, &d.pull_names)?))
    }

    /// Those that administrators made for some people, and those that only this device knows of.
    pub fn keys(&self) -> Result<Vec<NamedKey>> {
        let one = |d: Distribution, versions: Vec<KeyVersion>| NamedKey {
            title: d.title.unwrap_or_else(|| d.key_id.clone()),
            comment: d.comment,
            people: d.push_names.unwrap_or_default(),
            is_here: !versions.is_empty(),
            versions,
            is_shared: true,
            id: d.key_id,
        };
        let mut all: Vec<NamedKey> = self
            .named_keys()?
            .into_iter()
            .map(|d| {
                let v = self.versions_of_key(&d.key_id);
                one(d, v)
            })
            .collect();
        let mut local = self.tenant.keys().key_ids(self.tenant.id());
        local.retain(|id| can_be_named(id) && all.iter().all(|k| k.id != *id));
        all.extend(local.into_iter().map(|id| NamedKey {
            title: id.clone(),
            comment: None,
            people: vec![],
            is_here: true,
            is_shared: false,
            versions: self.versions_of_key(&id),
            id,
        }));
        Ok(all)
    }
    /// Makes a key for these people and the one at this device. The others get it with the next `sync` on both sides.
    pub fn create_key(&self, id: &str, title: Option<&str>, comment: Option<&str>, people: &[&str]) -> Result<()> {
        self.need_admin()?;
        let id = self.new_key_id(id)?;
        let mut all = vec![self.tenant.my_name()?];
        for name in people {
            let name = self.known(name)?;
            ensure!(!self.tenant.user_devices(&name)?.is_empty(), "{name} is not in the tenant any more");
            if !all.iter().any(|n| names::equal(n, &name)) {
                all.push(name);
            }
        }
        self.tenant.keys().create(self.tenant.id(), id, Some(clock::now()))?;
        let d = Distribution { key_id: id.into(), title: title.map(Into::into), comment: comment.map(Into::into), ..Default::default() };
        let done = self.write_key(&d, &all, &[]);
        if done.is_err() {
            self.tenant.keys().delete(self.tenant.id(), id);
        }
        done?;
        self.save_keys()
    }
    fn new_key_id<'a>(&self, id: &'a str) -> Result<&'a str> {
        let id = id.trim();
        ensure!(can_be_named(id), "\"{id}\" cannot be the name of a key");
        let is_there = self.has_key(id) || self.named_keys()?.iter().any(|d| d.key_id == id);
        ensure!(!is_there, "there is a key \"{id}\" already");
        Ok(id)
    }
    /// Makes a key that only this device has. Nobody has to be an administrator. Others get it in a file of `export_keys`,
    /// or with `share_key` from an administrator.
    pub fn create_local_key(&self, id: &str) -> Result<()> {
        let id = self.new_key_id(id)?;
        self.tenant.keys().create(self.tenant.id(), id, Some(clock::now()))?;
        let saved = self.save_keys();
        if saved.is_err() {
            self.tenant.keys().delete(self.tenant.id(), id);
        }
        saved
    }
    /// What is written from now on has a new key, the old one still opens what is there. If administrators give it to people,
    /// only they can do it, and the people get it with the next `sync`. Otherwise `export_keys` has to be repeated.
    pub fn renew_key(&self, id: &str) -> Result<()> {
        ensure!(self.has_key(id) && can_be_named(id), "this device does not have the key \"{id}\"");
        if self.named_keys()?.iter().any(|d| d.key_id == id) {
            return self.unshare_key(id, &[]);
        }
        let new = self.add_version(id)?;
        let saved = self.save_keys();
        if saved.is_err() {
            self.drop_version(id, &new);
        }
        saved
    }
    /// Takes a key from this device that no administrator gives to people. What was written with it can only be read here again
    /// after `import_keys`, and by nobody if no file and no other device has it.
    pub fn remove_local_key(&self, id: &str) -> Result<()> {
        ensure!(self.has_key(id) && can_be_named(id), "this device does not have the key \"{id}\"");
        ensure!(self.named_keys()?.iter().all(|d| d.key_id != id), "the key \"{id}\" would come back with the next sync");
        self.tenant.keys().delete(self.tenant.id(), id);
        self.save_keys()?;
        self.tenant.tell_of_keys();
        Ok(())
    }
    /// Takes a single version of a key from this device, see `NamedKey::versions`. What was written with it can only be read
    /// here again after importing it, and by nobody if no file and no other device has it. Not one that administrators give
    /// to people.
    pub fn remove_key_version(&self, id: &str, version: &str) -> Result<()> {
        let is_given = |d: &Distribution| d.key_id == id && d.versions.iter().any(|v| v.fingerprint == version);
        ensure!(!self.named_keys()?.iter().any(is_given), "this version of \"{id}\" would come back with the next sync");
        ensure!(can_be_named(id) && self.drop_version(id, version), "this device does not have this version of the key \"{id}\"");
        self.save_keys()?;
        self.tenant.tell_of_keys();
        Ok(())
    }
    /// The text of a file with a single version of a key, otherwise like `export_keys`.
    pub fn export_key_version(&self, id: &str, version: &str, password: &str) -> Result<String> {
        self.export_some(&[id], Some(version), password)
    }
    /// The text of a file with these keys in all their versions, for `import_keys` and for Haven. Whoever has the file and
    /// the password can read what was written with them.
    pub fn export_keys(&self, ids: &[&str], password: &str) -> Result<String> {
        self.export_some(ids, None, password)
    }
    fn export_some(&self, ids: &[&str], only: Option<&str>, password: &str) -> Result<String> {
        ensure!(!password.is_empty(), "keys need a password outside of the database");
        ensure!(!ids.is_empty(), "no keys to export");
        // Encrypting is slow, others use the keys meanwhile.
        let bag = self.tenant.keys().clone();
        let tenant = self.tenant.id();
        let mut keys = vec![];
        for id in ids {
            let versions = if can_be_named(id) { bag.versions(tenant, id) } else { vec![] };
            ensure!(!versions.is_empty(), "this device does not have the key \"{id}\"");
            let wanted = |v: &Version| only.is_none_or(|o| v.fingerprint() == o);
            let wanted: Vec<usize> = (0..versions.len()).filter(|i| wanted(versions[*i])).collect();
            ensure!(!wanted.is_empty(), "this device does not have this version of the key \"{id}\"");
            for v in wanted {
                let encrypted_key = bag.export(tenant, id, v, password)?.context("the key is gone")?;
                keys.push(KeyInFile { kind: "doc".into(), tenant_id: tenant.into(), key_id: id.to_string(), encrypted_key });
            }
        }
        Ok(serde_json::to_string(&KeyFile { version: 1, keys })?)
    }
    /// Takes over the keys of this tenant from a file of `export_keys` or of Haven, all or none, and returns their ids. Those
    /// that are here already stay, so an app can do it at every start. What is not a key with a name is left out.
    pub fn import_keys(&self, file: &str, password: &str) -> Result<Vec<String>> {
        let file: KeyFile = serde_json::from_str(file).context("this is no file with keys")?;
        ensure!(file.version == 1, "the file with keys is of a newer version");
        let tenant = self.tenant.id();
        let (mut ids, mut opened) = (vec![], vec![]);
        for k in &file.keys {
            if k.kind != "doc" || k.tenant_id != tenant || !can_be_named(&k.key_id) {
                continue;
            }
            // A file from somebody else must not keep the app busy for hours.
            ensure!(stored_iterations(&k.encrypted_key.iterations) <= 20 * PBKDF2_ITERATIONS, "the file with keys is damaged");
            let key = KeyBag::open_export(tenant, &k.key_id, &k.encrypted_key, password)?;
            ensure!(key.len() == 32, "the file with keys is damaged");
            opened.push((&k.key_id, key, k.encrypted_key.created_at));
            if !ids.contains(&k.key_id) {
                ids.push(k.key_id.clone());
            }
        }
        ensure!(!ids.is_empty(), "the file has no keys of this tenant");
        let is_new = {
            let mut keys = self.tenant.keys();
            let before = keys.cursor();
            for (id, key, created_at) in opened {
                keys.set(tenant, id, key, created_at)?;
            }
            keys.cursor() != before
        };
        self.save_keys()?;
        if is_new {
            self.tenant.tell_of_keys();
        }
        Ok(ids)
    }
    /// They can read all that was written with it, also before. Also for a key that only this device had so far.
    pub fn share_key(&self, id: &str, people: &[&str]) -> Result<()> {
        self.need_admin()?;
        ensure!(self.has_key(id) && can_be_named(id), "this device does not have the key \"{id}\"");
        let (d, mut all, mut gone) = match self.named_keys()?.into_iter().find(|d| d.key_id == id) {
            Some(d) => {
                let (all, gone) = Self::names_of_key(&d)?;
                (d, all, gone)
            }
            None => (Distribution { key_id: id.into(), ..Default::default() }, vec![self.tenant.my_name()?], vec![]),
        };
        for name in people {
            let name = self.known(name)?;
            ensure!(!self.tenant.user_devices(&name)?.is_empty(), "{name} is not in the tenant any more");
            gone.retain(|n| !names::equal(n, &name));
            if !all.iter().any(|n| names::equal(n, &name)) {
                all.push(name);
            }
        }
        self.write_key(&d, &all, &gone)
    }
    /// Their devices delete the key, and the others get a new one: what is written from then on stays closed even to
    /// somebody who kept a copy of the old one.
    pub fn unshare_key(&self, id: &str, people: &[&str]) -> Result<()> {
        self.need_admin()?;
        ensure!(self.has_key(id), "this device does not have the key \"{id}\"");
        let d = self.distribution(id)?;
        let (mut all, mut gone) = Self::names_of_key(&d)?;
        let me = self.tenant.my_name()?;
        for name in people {
            let name = self.known(name)?;
            ensure!(!names::equal(&name, &me), "the key would be gone from this device: let another administrator do it");
            all.retain(|n| !names::equal(n, &name));
            if !gone.iter().any(|n| names::equal(n, &name)) {
                gone.push(name);
            }
        }
        let new = self.add_version(id)?;
        let done = self.write_key(&d, &all, &gone);
        if done.is_err() {
            self.drop_version(id, &new);
        }
        done?;
        self.save_keys()
    }
    /// Nobody gets it any more. Whoever has it keeps it, and with it the documents.
    pub fn delete_key(&self, id: &str) -> Result<()> {
        self.tenant.delete_key_distribution(&*self.need_admin()?, &self.distribution(id)?.key_id)
    }
    /// The key of new documents in a database. None: everybody in the tenant can read them.
    pub fn database_key(&self, db: &str) -> Result<Option<String>> {
        Ok(self.tenant.directory()?.rules_for(HEAD).default_key(db).filter(|k| k != DEFAULT_KEY))
    }
    /// From the next `sync` on, all devices create documents in this database with the key, unless they name another one or
    /// readers. Those that are there stay as they are. Only counts while the tenant has limits, see `set_access`.
    pub fn set_database_key(&self, db: &str, key: Option<&str>) -> Result<()> {
        let admin = self.need_admin()?;
        ensure!(!db.is_empty() && !db.contains('*'), "a key is for one database");
        if let Some(key) = key {
            self.distribution(key)?;
            ensure!(self.access(Some(db))?.is_some(), "the tenant has no limits yet: say with `set_access` what people may do");
        }
        self.tenant.set_policy(&admin, Some(db), &[("defaultCreateKeyId", json!(key.unwrap_or(DEFAULT_KEY)))])
    }
}
