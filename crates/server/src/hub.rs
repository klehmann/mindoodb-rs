//! The data directory of a server and the tenants in it (layout of the Node
//! server, see `TenantManager.ts`).
use crate::host::Host;
use crate::purges::Purges;
use anyhow::{ensure, Context, Result};
use mindoodb_core::crypto::{sha256_hex, Witness};
use mindoodb_core::keys::{KeyBag, WrappingKey, PUBLIC_INFOS_KEY};
use mindoodb_core::login::{admin_key_user, Known, Logins};
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{validate, Tenant};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// What a server tells about itself, and how it remembers others.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    pub name: String,
    pub signing_public_key: String,
    pub encryption_public_key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TenantConfig {
    #[serde(default)]
    admin_username: Option<String>,
    admin_signing_public_key: String,
    admin_encryption_public_key: String,
}

type Slot = Mutex<Option<Arc<Host>>>;

pub struct Hub {
    dir: PathBuf,
    identity: PrivateUserId,
    password: String,
    wrapping: WrappingKey,
    /// One lock per tenant, so that opening one does not hold up the others.
    open: Mutex<HashMap<String, Arc<Slot>>>,
}

impl Hub {
    pub fn open(dir: impl Into<PathBuf>, password: &str) -> Result<Self> {
        let dir = dir.into();
        let file = dir.join("server.identity.json");
        let identity: PrivateUserId = read_json(&file)?.with_context(|| format!("there is no server identity in {}", file.display()))?;
        identity.unlock(password).context("the server's identity cannot be unlocked, is the password right?")?;
        let wrapping = WrappingKey::derive(&identity.user_encryption_key_pair.private_key, password)?;
        Ok(Self { dir, identity, password: password.into(), wrapping, open: Mutex::default() })
    }

    pub fn info(&self) -> ServerInfo {
        let p = self.identity.to_public();
        ServerInfo { name: p.username, signing_public_key: p.user_signing_public_key, encryption_public_key: p.user_encryption_public_key }
    }
    fn tenant_dir(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }
    /// `id` must be a valid tenant id: it becomes part of a path.
    pub fn has(&self, id: &str) -> bool {
        validate::tenant_id(id).is_ok() && self.tenant_dir(id).join("config.json").is_file()
    }
    /// Read again each time: tenants are added to it while the server runs.
    fn keys(&self) -> Result<KeyBag> {
        match std::fs::read(self.dir.join("server.keybag")) {
            Ok(b) => KeyBag::load(self.wrapping.clone(), &b).context("server.keybag"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(KeyBag::new(self.wrapping.clone())),
            Err(e) => Err(e).context("server.keybag"),
        }
    }
    /// Lets a client find out whether this is its tenant before it logs in.
    pub fn fingerprints(&self, id: &str) -> Result<Vec<String>> {
        let bag = self.keys()?;
        let mut all: Vec<String> = bag.versions(id, PUBLIC_INFOS_KEY).iter().map(|v| short_hash(&v.key)).collect();
        all.sort();
        all.dedup();
        Ok(all)
    }

    /// A tenant in this directory; it stays open.
    pub fn host(&self, id: &str) -> Result<Arc<Host>> {
        ensure!(self.has(id), "Tenant {id} not found");
        let slot = self.open.lock().unwrap().entry(id.into()).or_default().clone();
        let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = &*slot {
            return Ok(h.clone());
        }
        let host = Arc::new(self.load(id).with_context(|| format!("tenant {id}"))?);
        *slot = Some(host.clone());
        Ok(host)
    }
    fn load(&self, id: &str) -> Result<Host> {
        let dir = self.tenant_dir(id);
        let config: TenantConfig = read_json(&dir.join("config.json"))?.context("config.json is missing")?;
        let servers: Vec<ServerInfo> = read_json(&self.dir.join("trusted-servers.json"))?.unwrap_or_default();
        let servers =
            servers.into_iter().map(|s| Known { name: s.name, signing_key: s.signing_public_key, encryption_key: s.encryption_public_key });
        let admin = Known {
            name: config.admin_username.filter(|n| !n.is_empty()).unwrap_or_else(|| admin_key_user(&config.admin_signing_public_key)),
            signing_key: config.admin_signing_public_key.clone(),
            encryption_key: config.admin_encryption_public_key,
        };
        let stores = Some(dir.join("stores"));
        let tenant = Tenant::open(id, &config.admin_signing_public_key, &self.identity, &self.password, self.keys()?, stores)?;
        let mut logins = Logins::default();
        logins.known.push(admin);
        let witness = Witness::of(&self.identity.unlock(&self.password)?);
        Host::new(tenant, logins, witness, servers.collect(), Purges::open(dir.join("purged-docs.json"))?)
    }
}

/// First 8 bytes of the SHA-256, as `ab:cd:…`.
fn short_hash(key: &[u8]) -> String {
    let hash = sha256_hex(key);
    (0..8).map(|i| &hash[i * 2..i * 2 + 2]).collect::<Vec<_>>().join(":")
}

fn read_json<T: DeserializeOwned>(file: &std::path::Path) -> Result<Option<T>> {
    match std::fs::read(file) {
        Ok(b) => Ok(Some(serde_json::from_slice(&b).with_context(|| format!("damaged file {}", file.display()))?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| file.display().to_string()),
    }
}
