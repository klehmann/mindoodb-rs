//! Which tenants a device is in (reference: `DeviceDiscoveryService.ts`,
//! `DeviceKeyIndex.ts`). A device proves that it has its signing key and gets what it
//! needs to open those tenants, without a join response.
//!
//! So that not every tenant has to be opened for each question, an index remembers the
//! devices of each, as `<tenant>/device-key-index.json`. It is only a hint: the tenant
//! itself is asked in any case. It has hashes of keys that the server knows anyway.
use crate::config::write_file;
use mindoodb_core::crypto::sha256_hex;
use mindoodb_core::join::Delivery;
use mindoodb_core::log;
use mindoodb_core::login::{signed_by, Challenges, Denied, LegacySignatures};
use mindoodb_core::now_ms;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

const FILE: &str = "device-key-index.json";
pub const VERSION: u32 = 1;
const CHALLENGE_MS: i64 = 5 * 60_000;
/// Tenants that are asked at the same time.
const ASK_AT_ONCE: usize = 4;

type Result<T> = anyhow::Result<T>;
pub type Tenants = Box<dyn Fn() -> Result<Vec<String>> + Send + Sync>;
pub type Keys = Box<dyn Fn(&str) -> Result<Vec<String>> + Send + Sync>;

pub struct Settings {
    /// Tenants that are read at the same time.
    pub at_once: usize,
    /// A tenant that takes longer does not hold up the others, and nobody waits for it.
    pub patience: Duration,
    /// How long after a failure a tenant is read again.
    pub retry: Duration,
}
impl Default for Settings {
    fn default() -> Self {
        Self { at_once: 2, patience: Duration::from_secs(60), retry: Duration::from_secs(5 * 60) }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    version: u32,
    keys: Vec<String>,
    updated_at: i64,
}

#[derive(Default)]
struct Known {
    keys: HashSet<String>,
    /// `keys` are up to date.
    current: bool,
    reading: bool,
    changed_while_reading: bool,
    failed: Option<Instant>,
    /// It did not answer in time.
    silent: bool,
}
#[derive(Default)]
struct State {
    tenants: HashMap<String, Known>,
    queue: VecDeque<String>,
    workers: usize,
}

/// Tenants to ask for a device, each list sorted.
#[derive(Debug, Default, PartialEq)]
pub struct Candidates {
    pub indexed: Vec<String>,
    /// Not known yet, or changed since.
    pub pending: Vec<String>,
    /// No use in asking them now.
    pub silent: Vec<String>,
}

pub struct Index {
    dir: PathBuf,
    tenants: Tenants,
    keys: Keys,
    settings: Settings,
    state: Mutex<State>,
    done: Condvar,
}
fn hash(key: &str) -> String {
    sha256_hex(key.split_whitespace().collect::<String>().as_bytes())
}

impl Index {
    pub fn new(dir: PathBuf, tenants: Tenants, keys: Keys, settings: Settings) -> Arc<Self> {
        Arc::new(Self { dir, tenants, keys, settings, state: Mutex::default(), done: Condvar::new() })
    }
    #[track_caller]
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// With the tenants that exist now.
    fn refreshed(&self) -> Result<MutexGuard<'_, State>> {
        let now: HashSet<String> = (self.tenants)()?.into_iter().collect();
        let mut s = self.state();
        s.tenants.retain(|id, _| now.contains(id));
        for id in now {
            s.tenants.entry(id).or_insert_with_key(|id| {
                let stored = std::fs::read(self.dir.join(id).join(FILE)).ok().and_then(|b| serde_json::from_slice::<Stored>(&b).ok());
                let stored = stored.filter(|s| s.version == VERSION);
                Known {
                    current: stored.is_some(),
                    keys: stored.map(|s| s.keys.into_iter().collect()).unwrap_or_default(),
                    ..Default::default()
                }
            });
        }
        Ok(s)
    }

    pub fn candidates(self: &Arc<Self>, signing_key: &str) -> Result<Candidates> {
        let (hash, mut s) = (hash(signing_key), self.refreshed()?);
        let mut out = Candidates::default();
        for (id, k) in &s.tenants {
            match k {
                Known { current: true, keys, .. } if keys.contains(&hash) => out.indexed.push(id.clone()),
                Known { current: true, .. } => {}
                Known { silent: true, .. } => out.silent.push(id.clone()),
                _ => out.pending.push(id.clone()),
            }
        }
        for list in [&mut out.indexed, &mut out.pending, &mut out.silent] {
            list.sort();
        }
        self.read_missing(&mut s);
        Ok(out)
    }
    /// Reads what is not known yet, in the background.
    pub fn start(self: &Arc<Self>) -> Result<()> {
        self.read_missing(&mut *self.refreshed()?);
        Ok(())
    }
    /// Someone wrote to the tenant's directory.
    pub fn changed(self: &Arc<Self>, tenant: &str) {
        let Ok(mut s) = self.refreshed() else { return };
        if let Some(k) = s.tenants.get_mut(tenant) {
            (k.current, k.silent, k.failed) = (false, false, None);
            k.changed_while_reading = k.reading;
            // Or it would count again if the server stopped now.
            _ = std::fs::remove_file(self.dir.join(tenant).join(FILE));
        }
        self.read_missing(&mut s);
    }
    /// Waits until nothing is being read.
    pub fn settle(&self) {
        let busy = |s: &mut State| s.workers > 0;
        drop(self.done.wait_while(self.state(), busy).unwrap_or_else(|e| e.into_inner()));
    }

    fn read_missing(self: &Arc<Self>, s: &mut State) {
        let due = |k: &Known| !k.current && !k.reading && k.failed.is_none_or(|at| at.elapsed() >= self.settings.retry);
        let mut ids: Vec<&String> = s.tenants.iter().filter(|(id, k)| due(k) && !s.queue.contains(id)).map(|(id, _)| id).collect();
        ids.sort();
        s.queue.extend(ids.into_iter().cloned().collect::<Vec<_>>());
        while s.workers < self.settings.at_once.max(1).min(s.workers + s.queue.len()) {
            s.workers += 1;
            let index = self.clone();
            std::thread::spawn(move || index.work());
        }
    }
    fn work(self: Arc<Self>) {
        loop {
            let id = {
                let mut s = self.state();
                let Some(id) = s.queue.pop_front() else {
                    s.workers -= 1;
                    self.done.notify_all();
                    return;
                };
                let Some(k) = s.tenants.get_mut(&id).filter(|k| !k.reading) else { continue };
                (k.reading, k.changed_while_reading) = (true, false);
                id
            };
            // A late answer still counts, so nobody asks a second time meanwhile.
            let (index, tenant, (tell, told)) = (self.clone(), id.clone(), channel());
            std::thread::spawn(move || {
                let keys = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (index.keys)(&tenant)));
                index.learn(&tenant, keys.unwrap_or_else(|_| Err(anyhow::anyhow!("reading its directory failed"))));
                _ = tell.send(());
            });
            if told.recv_timeout(self.settings.patience).is_err() {
                log!(Warn, "device index: tenant {id} does not answer, it is left out until it does");
                if let Some(k) = self.state().tenants.get_mut(&id).filter(|k| k.reading && !k.changed_while_reading) {
                    k.silent = true;
                }
            }
        }
    }
    fn learn(self: &Arc<Self>, id: &str, keys: Result<Vec<String>>) {
        let mut s = self.state();
        // Without one it was removed meanwhile.
        let Some(k) = s.tenants.get_mut(id) else { return };
        (k.reading, k.silent) = (false, false);
        match keys {
            Ok(keys) => {
                k.keys = keys.iter().map(|k| hash(k)).collect();
                k.current = !k.changed_while_reading;
                k.failed = None;
                let mut keys: Vec<String> = k.keys.iter().cloned().collect();
                keys.sort();
                let stored = Stored { version: VERSION, keys, updated_at: now_ms() };
                let file = self.dir.join(id).join(FILE);
                let is_there = file.parent().is_some_and(|d| d.join("config.json").is_file());
                if k.current && is_there {
                    if let Err(e) = serde_json::to_vec(&stored).map_err(Into::into).and_then(|b| write_file(&file, &b)) {
                        log!(Warn, "device index: {e:#}");
                    }
                }
            }
            Err(e) => {
                log!(Warn, "device index: tenant {id}: {e:#}");
                k.failed = (!k.changed_while_reading).then_some(Instant::now());
            }
        }
        self.read_missing(&mut s);
    }
}

/// Asks one tenant about a device.
pub type Ask = Arc<dyn Fn(&str, &str) -> Result<Option<Delivery>> + Send + Sync>;

pub struct Discovery {
    pub index: Arc<Index>,
    challenges: Challenges<String>,
    ask: Ask,
    /// For one tenant.
    patience: Duration,
}
impl Discovery {
    pub fn new(index: Arc<Index>, ask: Ask, patience: Duration) -> Self {
        Self { index, challenges: Challenges::default(), ask, patience }
    }
    /// For any key: whether a tenant knows it is told only to who has it.
    pub fn challenge(&self, signing_key: &str) -> String {
        self.challenges.issue(signing_key.trim().into(), CHALLENGE_MS)
    }
    pub fn discover(&self, challenge: &str, signature: &[u8], legacy: &LegacySignatures) -> std::result::Result<Vec<Delivery>, Denied> {
        let key = self.challenges.take(challenge)?;
        if !signed_by(&key, challenge, signature, legacy, "device-discovery") {
            return Err(Denied::Failed("Invalid signature".into()));
        }
        let c = self.index.candidates(&key).map_err(|e| Denied::Failed(e.to_string()))?;
        if !c.silent.is_empty() {
            log!(Warn, "device discovery: left out {}", c.silent.join(", "));
        }
        let mut tenants = [c.indexed, c.pending].concat();
        tenants.sort();
        Ok(self.ask_all(tenants, &key))
    }
    fn ask_all(&self, tenants: Vec<String>, key: &str) -> Vec<Delivery> {
        let (left, found) = (Mutex::new(tenants.iter()), Mutex::new(vec![]));
        let ask_some = || loop {
            let Some(id) = left.lock().unwrap().next().cloned() else { return };
            let (ask, tenant, key, (tell, told)) = (self.ask.clone(), id.clone(), key.to_string(), channel());
            std::thread::spawn(move || _ = tell.send(ask(&tenant, &key)));
            match told.recv_timeout(self.patience) {
                Ok(Ok(d)) => found.lock().unwrap().extend(d),
                Ok(Err(e)) => log!(Warn, "device discovery: tenant {id}: {e:#}"),
                Err(_) => log!(Warn, "device discovery: tenant {id} did not answer"),
            }
        };
        std::thread::scope(|s| {
            for _ in 0..ASK_AT_ONCE.min(tenants.len()) {
                s.spawn(ask_some);
            }
        });
        let mut found = found.into_inner().unwrap();
        found.sort_by(|a, b| a.tenant_id.cmp(&b.tenant_id));
        found
    }
}
