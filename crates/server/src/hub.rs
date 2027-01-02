//! The data directory of a server and the tenants in it (layout of the Node
//! server, see `TenantManager.ts`).
use crate::config::write_file;
use crate::guests::Desk;
use crate::host::{Host, Memory};
use crate::join_requests::Inbox;
use crate::purges::Purges;
use anyhow::{bail, ensure, Context, Result};
use mindoodb_core::crypto::{sha256_hex, Witness};
use mindoodb_core::keys::{KeyBag, WrappingKey, PUBLIC_INFOS_KEY};
use mindoodb_core::lock::Mutex;
use mindoodb_core::log;
use mindoodb_core::login::{admin_key_user, same_key, Known, LegacySignatures, Logins};
use mindoodb_core::store::{FileStores, MemoryStores, MixedStores, SqliteStores, Stores};
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{now_ms, validate, Identity, Tenant};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, RwLock};

/// What a server tells about itself, and how it remembers others.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    pub name: String,
    pub signing_public_key: String,
    pub encryption_public_key: String,
}
/// Another server that may log in here, with the settings for replication.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TrustedServer {
    #[serde(flatten)]
    pub info: ServerInfo,
    #[serde(flatten)]
    pub settings: Map<String, Value>,
}
impl TrustedServer {
    fn known(&self) -> Known {
        let i = self.info.clone();
        Known { name: i.name, signing_key: i.signing_public_key, encryption_key: i.encryption_public_key }
    }
    /// Without one it may come here, but this server does not go there.
    pub fn url(&self) -> Option<&str> {
        self.settings.get("url").and_then(Value::as_str).filter(|u| !u.is_empty())
    }
    pub(crate) fn is(&self, name: &str) -> bool {
        self.info.name.to_lowercase() == name.to_lowercase()
    }
}

#[derive(Debug, PartialEq)]
pub enum Registered {
    New,
    /// It is here already, with the same key.
    Known,
    /// The name is taken by a tenant with another key.
    Taken,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedUser {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    pub signing_public_key: String,
    pub encryption_public_key: String,
    #[serde(flatten)]
    pub other: Map<String, Value>,
}
impl ListedUser {
    fn known(self) -> Known {
        let name = self.username.filter(|n| !n.trim().is_empty());
        // Nobody can log in with this name without having the key.
        let name = name.unwrap_or_else(|| format!("key:{}", short_hash(self.signing_public_key.as_bytes())));
        Known { name, signing_key: self.signing_public_key, encryption_key: self.encryption_public_key }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TenantConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_username: Option<String>,
    pub admin_signing_public_key: String,
    pub admin_encryption_public_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_store_type: Option<String>,
    /// Who may log in to a tenant whose directory this server cannot read. The signing
    /// key says who it is; a name is optional and other fields are for people.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub users: Option<Vec<ListedUser>>,
    /// What only the Node server knows.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

/// How the entries of a database are kept.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum StoreType {
    /// Also for a tenant that does not say it.
    #[default]
    Sqlite,
    /// One file for each entry, as older Node servers did it.
    Files,
    /// Gone when the server stops.
    Memory,
}
impl StoreType {
    pub fn of(name: Option<&str>) -> Result<Self> {
        Ok(match name {
            None | Some("sqlite") => Self::Sqlite,
            Some("file") => Self::Files,
            Some("inmemory") => Self::Memory,
            Some(other) => bail!("Unknown store type: {other}"),
        })
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Files => "file",
            Self::Memory => "inmemory",
        }
    }
    /// From MINDOODB_DEFAULT_STORE_TYPE.
    pub fn from_env(value: Option<&str>) -> Result<Self> {
        let given = value.map(|v| v.trim().to_lowercase()).filter(|v| !v.is_empty());
        let wrong = || format!("MINDOODB_DEFAULT_STORE_TYPE must be one of file, sqlite, inmemory, got \"{}\"", value.unwrap_or_default());
        Self::of(given.as_deref()).ok().with_context(wrong)
    }
    fn stores(self, dir: PathBuf) -> Box<dyn Stores> {
        match self {
            Self::Sqlite => Box::new(SqliteStores::plain(dir)),
            Self::Files => Box::new(FileStores::new(dir)),
            Self::Memory => Box::new(MemoryStores),
        }
    }
}

#[derive(Default)]
struct Place {
    host: Option<Arc<Host>>,
    used: i64,
    /// Its entries are nowhere else.
    in_memory: bool,
    /// From before it was unloaded.
    memory: Option<Memory>,
}
type Slot = Mutex<Place>;

pub struct Hub {
    dir: PathBuf,
    identity: PrivateUserId,
    password: String,
    wrapping: WrappingKey,
    /// One lock per tenant, so that opening one does not hold up the others.
    open: Mutex<HashMap<String, Arc<Slot>>>,
    /// Held while tenants or keys change.
    changing: Mutex<()>,
    servers: Mutex<Vec<TrustedServer>>,
    /// What the open tenants see of `servers`.
    known_servers: Arc<RwLock<Vec<Known>>>,
    pub legacy: Arc<LegacySignatures>,
    /// How long a sign-in lasts, for tenants opened from now on.
    pub token_ms: i64,
    /// Encrypts the stores with a key made from the server's identity. A Node server cannot
    /// use them any more. Only for tenants opened from now on.
    pub encrypt_stores: bool,
    /// Of tenants that are registered from now on.
    pub new_tenants: StoreType,
    /// How many bytes each tenant may store, for tenants opened from now on.
    pub max_tenant_bytes: Option<u64>,
    /// Join requests that wait, in all open tenants.
    join_requests: Arc<AtomicUsize>,
}

impl Hub {
    pub fn open(dir: impl Into<PathBuf>, password: &str) -> Result<Self> {
        let dir = dir.into();
        let file = dir.join("server.identity.json");
        let identity: PrivateUserId = read_json(&file)?.with_context(|| format!("there is no server identity in {}", file.display()))?;
        identity.unlock(password).context("the server's identity cannot be unlocked, is the password right?")?;
        let wrapping = WrappingKey::derive(&identity.user_encryption_key_pair.private_key, password)?;
        let servers: Vec<TrustedServer> = read_json(&dir.join("trusted-servers.json"))?.unwrap_or_default();
        let known_servers = Arc::new(RwLock::new(servers.iter().map(TrustedServer::known).collect()));
        Ok(Self {
            dir,
            identity,
            password: password.into(),
            wrapping,
            open: Mutex::default(),
            changing: Mutex::default(),
            servers: Mutex::new(servers),
            known_servers,
            legacy: Arc::default(),
            token_ms: Logins::default().token_ms,
            encrypt_stores: false,
            new_tenants: StoreType::default(),
            max_tenant_bytes: None,
            join_requests: Arc::default(),
        })
    }

    pub fn info(&self) -> ServerInfo {
        let p = self.identity.to_public();
        ServerInfo { name: p.username, signing_public_key: p.user_signing_public_key, encryption_public_key: p.user_encryption_public_key }
    }
    pub(crate) fn unlock(&self) -> Result<Identity> {
        self.identity.unlock(&self.password)
    }
    pub fn dir(&self) -> &Path {
        &self.dir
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
        slot.used = now_ms();
        if let Some(h) = &slot.host {
            return Ok(h.clone());
        }
        // It may have been removed while this waited.
        ensure!(self.has(id), "Tenant {id} not found");
        let (mut host, in_memory) = self.load(id).with_context(|| format!("tenant {id}"))?;
        if let Some(m) = slot.memory.take() {
            host.go_on_from(m);
        }
        let host = Arc::new(host);
        (slot.host, slot.in_memory) = (Some(host.clone()), in_memory);
        Ok(host)
    }
    /// Closes the tenants that nobody used for so long, to have their memory back. The
    /// next request opens them again.
    pub fn unload_idle(&self, idle_ms: i64) -> Vec<String> {
        let all: Vec<(String, Arc<Slot>)> = self.open.lock().unwrap().iter().map(|(id, s)| (id.clone(), s.clone())).collect();
        let mut closed = vec![];
        for (id, slot) in all {
            // Otherwise it is in use right now.
            let Ok(mut slot) = slot.try_lock() else { continue };
            if slot.in_memory || now_ms() - slot.used < idle_ms {
                continue;
            }
            match slot.host.take().map(Arc::try_unwrap) {
                Some(Ok(host)) => {
                    slot.memory = Some(host.into_memory());
                    closed.push(id);
                }
                // A request or a connection still has it.
                Some(Err(host)) => slot.host = Some(host),
                None => {}
            }
        }
        closed.sort();
        closed
    }
    /// Closes single databases that nobody used for so long, in tenants that are in use. Returns how many.
    pub fn close_idle_dbs(&self, idle_ms: i64) -> usize {
        let all: Vec<Arc<Slot>> = self.open.lock().unwrap().values().cloned().collect();
        let hosts = all.iter().filter_map(|s| s.try_lock().ok()?.host.clone());
        hosts.map(|h| h.tenant.close_idle_dbs(now_ms() - idle_ms).len()).sum()
    }
    /// How many tenants are in memory.
    pub fn loaded(&self) -> usize {
        let all: Vec<Arc<Slot>> = self.open.lock().unwrap().values().cloned().collect();
        all.iter().filter(|s| s.lock().unwrap_or_else(|e| e.into_inner()).host.is_some()).count()
    }
    /// Also returns whether its entries are only in memory.
    fn load(&self, id: &str) -> Result<(Host, bool)> {
        let dir = self.tenant_dir(id);
        let config: TenantConfig = self.config(id)?.context("config.json is missing")?;
        let admin = Known {
            name: config.admin_username.filter(|n| !n.is_empty()).unwrap_or_else(|| admin_key_user(&config.admin_signing_public_key)),
            signing_key: config.admin_signing_public_key.clone(),
            encryption_key: config.admin_encryption_public_key,
        };
        let kind = StoreType::of(config.default_store_type.as_deref())?;
        let by_db = config.other.get("databaseStores").and_then(Value::as_object).into_iter().flatten();
        let by_db = by_db.filter_map(|(db, c)| Some((db.clone(), StoreType::of(Some(c["storeType"].as_str()?)))));
        let by_db = by_db.map(|(db, kind)| Ok((db, kind?))).collect::<Result<Vec<_>>>()?;
        let in_memory = kind == StoreType::Memory || by_db.iter().any(|(_, k)| *k == StoreType::Memory);
        let stores = (kind != StoreType::Memory).then(|| dir.join("stores"));
        let (root, keys) = (&config.admin_signing_public_key, self.keys()?);
        let mut logins = Logins::default();
        logins.token_ms = self.token_ms;
        logins.known.push(admin);
        let mut tenant = if keys.get(id, PUBLIC_INFOS_KEY).is_some() {
            Tenant::open(id, root, &self.identity, &self.password, keys, stores)?
        } else {
            let users: Vec<Known> = config.users.unwrap_or_default().into_iter().map(ListedUser::known).collect();
            logins.known.extend(users.iter().cloned());
            let trusted = users.into_iter().map(|u| u.signing_key).collect();
            Tenant::open_listed(id, root, &self.identity, &self.password, keys, stores, trusted)?
        };
        if self.encrypt_stores {
            ensure!(by_db.is_empty(), "databaseStores cannot be used with MINDOODB_ENCRYPT_STORES");
            if kind == StoreType::Files {
                log!(Warn, "tenant {id} has the store type \"file\", but only SQLite can be encrypted");
            }
        } else {
            let open = |k: StoreType| k.stores(dir.join("stores"));
            let others = by_db.into_iter().map(|(db, k)| (db, open(k))).collect();
            tenant = tenant.with_stores(Box::new(MixedStores { usual: open(kind), others }));
        }
        logins.servers = self.known_servers.clone();
        logins.legacy = self.legacy.clone();
        let witness = Witness::of(&self.unlock()?);
        let mut host = Host::new(tenant, logins, witness, Purges::open(dir.join("purged-docs.json"))?)?;
        host.max_bytes = self.max_tenant_bytes;
        let inbox = Inbox::open(dir.join("join-requests.json"), self.join_requests.clone());
        Ok((host.with_desk(Desk::open(dir.join("guest-tickets.json"))).with_inbox(inbox), in_memory))
    }
}

/// Administration.
impl Hub {
    fn config(&self, id: &str) -> Result<Option<TenantConfig>> {
        validate::tenant_id(id)?; // or the path could lead elsewhere
        read_json(&self.tenant_dir(id).join("config.json"))
    }
    pub fn tenants(&self) -> Result<Vec<String>> {
        let mut all = vec![];
        for d in std::fs::read_dir(&self.dir)? {
            let name = d?.file_name().to_string_lossy().into_owned();
            if self.has(&name) {
                all.push(name);
            }
        }
        all.sort();
        Ok(all)
    }
    /// Whether the key is the one a tenant was registered with.
    pub fn is_admin_of(&self, id: &str, key: &str) -> bool {
        self.has(id) && self.config(id).ok().flatten().is_some_and(|c| same_key(&c.admin_signing_public_key, key))
    }

    /// The key for `$publicinfos` as clients send it, encrypted for this server.
    pub fn open_key(&self, sealed: &[u8]) -> Result<Vec<u8>> {
        self.unlock()?.open_sealed(sealed)
    }
    fn change_keys(&self, change: impl FnOnce(&mut KeyBag) -> Result<()>) -> Result<()> {
        let mut bag = self.keys()?;
        change(&mut bag)?;
        write_file(&self.dir.join("server.keybag"), &bag.save()?)
    }
    /// `id` must be valid.
    pub fn register(&self, id: &str, config: &TenantConfig, public_infos_key: Vec<u8>) -> Result<Registered> {
        validate::tenant_id(id)?;
        let _changing = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        if self.has(id) {
            let same = self.keys()?.versions(id, PUBLIC_INFOS_KEY).iter().any(|v| v.key == public_infos_key);
            return Ok(if same { Registered::Known } else { Registered::Taken });
        }
        // The key first: a tenant exists as soon as it has a configuration.
        self.change_keys(|bag| {
            bag.delete(id, PUBLIC_INFOS_KEY); // left over from an attempt that failed
            bag.set(id, PUBLIC_INFOS_KEY, public_infos_key, Some(now_ms()))
        })?;
        std::fs::create_dir_all(self.tenant_dir(id))?;
        self.save(id, config)?;
        log!(Info, "registered tenant {id}");
        Ok(Registered::New)
    }
    fn save(&self, id: &str, config: &TenantConfig) -> Result<()> {
        write_file(&self.tenant_dir(id).join("config.json"), &serde_json::to_vec_pretty(config)?)
    }
    /// Devices have to log in again if something changed.
    pub fn set_store_type(&self, id: &str, store_type: &str) -> Result<()> {
        let _changing = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        let mut config = self.config(id)?.context("Tenant not found")?;
        if config.default_store_type.as_deref() != Some(store_type) {
            config.default_store_type = Some(store_type.into());
            self.close(id, || self.save(id, &config))?;
        }
        Ok(())
    }
    /// Deletes a tenant with all its data.
    pub fn remove(&self, id: &str) -> Result<()> {
        ensure!(self.has(id), "Tenant {id} not found");
        let _changing = self.changing.lock().unwrap_or_else(|e| e.into_inner());
        let dir = self.tenant_dir(id);
        self.close(id, || {
            // From here on the tenant does not exist, even if the rest fails.
            std::fs::remove_file(dir.join("config.json"))?;
            Ok(std::fs::remove_dir_all(&dir)?)
        })?;
        self.change_keys(|bag| {
            bag.delete(id, PUBLIC_INFOS_KEY);
            Ok(())
        })?;
        log!(Info, "removed tenant {id}");
        Ok(())
    }
    /// Does something while nobody can open the tenant.
    fn close(&self, id: &str, then: impl FnOnce() -> Result<()>) -> Result<()> {
        let slot = self.open.lock().unwrap().entry(id.into()).or_default().clone();
        let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
        *slot = Place::default();
        then()
    }

    pub fn trusted_servers(&self) -> Vec<TrustedServer> {
        self.servers.lock().unwrap().clone()
    }
    /// False if there is one with that name: replacing its keys must be a decision.
    pub fn trust(&self, server: TrustedServer) -> Result<bool> {
        self.change_servers(|all| {
            let is_new = !all.iter().any(|s| s.is(&server.info.name));
            if is_new {
                all.push(server);
            }
            is_new
        })
    }
    /// Adds one, or replaces the one with that name. False if it is there, or not.
    pub fn save_trusted(&self, server: TrustedServer, is_new: bool) -> Result<bool> {
        if is_new {
            return self.trust(server);
        }
        self.change_servers(|all| {
            let old = all.iter_mut().find(|s| s.is(&server.info.name));
            old.map(|s| *s = server.clone()).is_some()
        })
    }
    /// False if there is none with that name.
    pub fn distrust(&self, name: &str) -> Result<bool> {
        self.change_servers(|all| {
            let before = all.len();
            all.retain(|s| !s.is(name));
            all.len() < before
        })
    }
    fn change_servers(&self, change: impl FnOnce(&mut Vec<TrustedServer>) -> bool) -> Result<bool> {
        let mut servers = self.servers.lock().unwrap();
        let mut new = servers.clone();
        let changed = change(&mut new);
        if changed {
            write_file(&self.dir.join("trusted-servers.json"), &serde_json::to_vec_pretty(&new)?)?;
            *self.known_servers.write().unwrap() = new.iter().map(TrustedServer::known).collect();
            *servers = new;
        }
        Ok(changed)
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
