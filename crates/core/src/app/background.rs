//! Getting new entries while nobody has entered the password, for phones that wake an app up now and then.
//!
//! The app keeps a fetch key where the system protects it. A run with it does not touch the data of the tenant, whose key it
//! does not have: what arrives waits in a directory of its own, and the next `open` or `sync` takes it in. It stays
//! encrypted there as on the server, and the files around it are encrypted with a key that is good for nothing else.
use super::{read, Account, App, Other, SyncRun, ACCOUNT};
use crate::bloom::BloomSummary;
use crate::crypto::{b64, unb64};
use crate::disk;
use crate::entry::{Entry, EntryMeta};
use crate::error::NoServer;
use crate::fetch_key::{FetchKey, LIFETIME_MS};
use crate::lock::Mutex;

use crate::rights::USER_DIRECTORY_DB;
use crate::sqlite::Key;
use crate::store::{Cursor, ScanFilter, SharedStore, SqliteStores, Store, Stores};
use crate::sync::HttpClient;
use crate::tenant::Kind;
use crate::transfer::{place_key, sync, AccessDenied, Ack, Head, Options, Peer, Phase, Place, Places, Scan, DROP_ONLY};
use crate::trust::{norm, DIRECTORY_DB};
use crate::{log, now_ms};
use anyhow::{anyhow, Context, Result};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

const DIR: &str = "fetched";
const LOCK: &str = "lock";
/// The store that has no entries, but says where to go on. No database has such a name.
const PLAN: &str = "plan";
const SERVER: &str = "server";
const DATABASES: &str = "databases";
/// So many of its own entries a device remembers, to not fetch them again.
const OWN: i64 = 20_000;
const PAGE: usize = 500;
const PAGE_BYTES: usize = 8 * 1024 * 1024;
const KINDS: [Kind; 2] = [Kind::Docs, Kind::Attachments];
/// Runs in this process that can be stopped.
static RUNNING: Mutex<BTreeMap<PathBuf, Arc<AtomicBool>>> = Mutex::new(BTreeMap::new());

/// What to fetch, and for how long.
#[derive(Clone, Debug, PartialEq)]
pub struct FetchOptions {
    /// Also the contents of files. Otherwise the next `sync` brings them.
    pub files: bool,
    /// The system gives an app that is not open only so long.
    pub at_most: Option<Duration>,
}
impl Default for FetchOptions {
    fn default() -> Self {
        Self { files: true, at_most: None }
    }
}
/// What a run brought.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Fetched {
    /// Those with something new. What it is can be read only after `App::open`.
    pub databases: Vec<FetchedDatabase>,
    /// False if the time was over, or the app needed the data itself. The next run goes on from there.
    pub complete: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub struct FetchedDatabase {
    pub name: String,
    /// New versions of documents, among them deletions.
    pub changes: usize,
    /// Parts of files.
    pub files: usize,
}

/// The directory with what has arrived. Only one at a time has it.
struct Inbox {
    dir: PathBuf,
    stores: SqliteStores,
    plan: Mutex<Store>,
    _lock: disk::Lock,
}
impl Inbox {
    fn is_in(dir: &Path) -> bool {
        disk::has_dir(&dir.join(DIR))
    }
    /// None if somebody else has it.
    fn open(dir: &Path, key: Key) -> Result<Option<Self>> {
        let dir = dir.join(DIR);
        disk::make_dir(&dir)?;
        let Some(_lock) = disk::lock(&dir.join(LOCK))? else { return Ok(None) };
        let open = || Store::new(Box::new(crate::store::SqliteBackend::open_dir(dir.join(PLAN), Some(&key))?));
        let plan = open().or_else(|e| {
            // Nothing is lost: everything is on the server.
            log!(Warn, "what was fetched in the background cannot be read, and is fetched again: {e:#}");
            disk::delete_dir(&dir.join(PLAN))?;
            disk::delete_dir(&dir.join("entries"))?;
            open()
        })?;
        let stores = SqliteStores::encrypted(dir.join("entries"), key.clone());
        Ok(Some(Self { dir, stores, plan: Mutex::new(plan), _lock }))
    }
    fn delete(self) -> Result<()> {
        let dir = self.dir.clone();
        drop(self);
        disk::delete_dir(&dir)
    }
    fn get<T: serde::de::DeserializeOwned>(&self, what: &str) -> Result<Option<T>> {
        Ok(self.plan.lock().unwrap().meta(what)?.and_then(|s| serde_json::from_str(&s).ok()))
    }
    fn set(&self, what: &str, v: &impl serde::Serialize) -> Result<()> {
        self.plan.lock().unwrap().set_meta(what, &serde_json::to_string(v)?)
    }
    fn arrived(&self, db: &str, kind: Kind) -> Result<Option<Store>> {
        Ok(if self.stores.has(db, kind) { Some(Store::new(self.stores.open(db, kind)?)?) } else { None })
    }
}
/// How one of the two stores of a database is called in the plan.
fn of(what: &str, db: &str, kind: Kind) -> String {
    format!("{what}/{}/{db}", kind.name())
}

/// Takes what comes for one store, and knows what the device has anyway.
struct Arriving<'a> {
    inbox: &'a Inbox,
    db: &'a str,
    kind: Kind,
    own: HashSet<String>,
    /// Made when the first entry comes.
    store: Mutex<Option<SharedStore>>,
}
impl Arriving<'_> {
    fn store(&self) -> Option<SharedStore> {
        self.store.lock().unwrap().clone()
    }
}
impl Peer for Arriving<'_> {
    fn identity(&self) -> Result<String> {
        Ok(of(DIR, self.db, self.kind))
    }
    /// So it is asked about each entry, which are few, and no summary is made.
    fn head(&self) -> Result<Head> {
        Ok(Head { epoch: DROP_ONLY.into(), max_receipt_order: 1, entry_count: None })
    }
    fn scan(&self, _: Option<&Cursor>, _: usize) -> Result<Scan> {
        Ok(Scan::default())
    }
    fn bloom(&self) -> Result<BloomSummary> {
        Err(anyhow!("there is none"))
    }
    fn has(&self, ids: &[String]) -> Result<HashSet<String>> {
        let mut have = self.store().map_or_else(|| Ok(HashSet::new()), |s| s.has(ids))?;
        have.extend(ids.iter().filter(|id| self.own.contains(*id)).cloned());
        Ok(have)
    }
    fn get(&self, _: &[EntryMeta]) -> Result<Vec<Entry>> {
        Ok(vec![])
    }
    fn put(&self, entries: Vec<Entry>) -> Result<Ack> {
        let store = {
            let mut store = self.store.lock().unwrap();
            if store.is_none() {
                *store = Some(Arc::new(Mutex::new(Store::new(self.inbox.stores.open(self.db, self.kind)?)?)));
            }
            store.clone().expect("just made")
        };
        store.put(entries)
    }
}
impl Places for Arriving<'_> {
    fn place(&self, _: &str) -> Result<Option<Place>> {
        self.inbox.get(&of("now", self.db, self.kind))
    }
    fn set_place(&self, _: &str, place: Option<&Place>) -> Result<()> {
        self.inbox.set(&of("now", self.db, self.kind), &place)
    }
}

impl App {
    /// A key for `fetch_in_background`, as text for the keychain of the system: whoever has it can see which
    /// documents there are and when they change, but reads and changes nothing. It is good for 30 days, so an app makes
    /// it last longer after each `open`, by handing over the `old` one. Without one it takes a phone some seconds.
    pub fn fetch_key(&self, old: Option<&str>) -> Result<String> {
        anyhow::ensure!(!self.is_guest, "a guest has no data on this device to fetch for");
        self.server().ok_or(NoServer::SET)?;
        let who = &self.tenant.who;
        let is_ours = |k: &FetchKey| {
            k.certificate.tenant_id == self.tenant.id() && norm(&k.certificate.device_signing_public_key) == norm(&who.signing_public_pem)
        };
        let old = old.and_then(|k| FetchKey::from_json(k).ok()).filter(is_ours);
        let mut key = FetchKey::of(who, self.tenant.id(), LIFETIME_MS, old)?;
        key.store_key = Some(b64(&who.inbox_key(self.tenant.id())));
        let _one = self.syncing.lock().unwrap();
        disk::make_dir(&self.dir.join(DIR))?;
        self.take_fetched()?;
        self.plan_fetching()?;
        key.to_json()
    }
    /// Nothing is fetched in the background any more. The app deletes the key itself.
    pub fn stop_fetching(&self) -> Result<()> {
        let _one = self.syncing.lock().unwrap();
        match self.fetched()? {
            Some(inbox) => inbox.delete(),
            None => Ok(()),
        }
    }
    /// Brings what is new for the tenant in `dir`, with a key from `fetch_key` and without a password. The next
    /// `open` or `sync` takes it in. It may run while the tenant is open. Fails as [`ErrorKind::NotMember`](crate::error::ErrorKind)
    /// if the key is too old or the device has no access any more: then the person has to open the app.
    pub fn fetch_in_background(dir: &Path, key: &str, o: &FetchOptions) -> Result<Fetched> {
        let (key, started) = (FetchKey::from_json(key)?, now_ms());
        let store_key = key.store_key.as_deref().context("this fetch key is not from an app")?;
        let store_key = Key::new(unb64(store_key)?.try_into().map_err(|_| anyhow!("this is no fetch key"))?);
        // Not after the tenant was deleted here, or before there is one.
        let account: Option<Account> = read(&dir.join(ACCOUNT))?;
        let account = account.with_context(|| format!("there is no tenant in {}", dir.display()))?;
        anyhow::ensure!(account.tenant == key.certificate.tenant_id, "the fetch key belongs to another tenant");
        if !Inbox::is_in(dir) {
            return Ok(Fetched { complete: true, ..Default::default() });
        }
        // The app has it at the moment, and fetches itself.
        let Some(inbox) = Inbox::open(dir, store_key)? else { return Ok(Fetched::default()) };
        let stop = Arc::new(AtomicBool::default());
        RUNNING.lock().unwrap().insert(dir.into(), stop.clone());
        let done = inbox.fetch(&key, o, &stop, &|| o.at_most.is_some_and(|t| now_ms().abs_diff(started) >= t.as_millis() as u64));
        RUNNING.lock().unwrap().remove(dir);
        done
    }
    /// Ends the `fetch_in_background` that runs for `dir`, if there is one, after what is on its way. For a system that says
    /// that the time is over.
    pub fn cancel_fetching(dir: &Path) {
        if let Some(stop) = RUNNING.lock().unwrap().get(dir) {
            stop.store(true, Ordering::Relaxed);
        }
    }

    pub(super) fn delete_fetched(dir: &Path) -> Result<()> {
        Self::cancel_fetching(dir);
        disk::delete_dir(&dir.join(DIR))
    }
    /// It was deleted here, and a run does not bring it back.
    pub(super) fn plan_without(&self, db: &str) -> Result<()> {
        let Some(inbox) = self.fetched()? else { return Ok(()) };
        let mut dbs: Vec<String> = inbox.get(DATABASES)?.unwrap_or_default();
        dbs.retain(|d| d != db);
        inbox.set(DATABASES, &dbs)?;
        inbox.stores.remove(db)
    }

    /// None if there is none, or a run is writing to it.
    fn fetched(&self) -> Result<Option<Inbox>> {
        if self.is_guest || !Inbox::is_in(&self.dir) {
            return Ok(None);
        }
        Self::cancel_fetching(&self.dir);
        let open = || Inbox::open(&self.dir, Key::new(self.tenant.who.inbox_key(self.tenant.id())));
        #[cfg(not(target_family = "wasm"))]
        for _ in 0..20 {
            if let Some(inbox) = open()? {
                return Ok(Some(inbox));
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        open()
    }
    /// Also without a network. If it fails, a `sync` brings the same.
    pub(super) fn take_fetched_on_open(&self) {
        let done = self.take_fetched().and_then(|any| if any { self.settle_if_needed() } else { Ok(()) });
        if let Err(e) = done {
            log!(Warn, "what was fetched in the background was not taken in: {e:#}");
        }
    }
    /// True if there was something.
    pub(super) fn take_fetched(&self) -> Result<bool> {
        let Some(inbox) = self.fetched()? else { return Ok(false) };
        let (mut any, url) = (false, inbox.get::<String>(SERVER)?);
        for db in inbox.get::<Vec<String>>(DATABASES)?.unwrap_or_default() {
            for kind in KINDS {
                any |= self.take_arrived(&inbox, &db, kind, url.as_deref())?;
            }
            inbox.stores.remove(&db)?;
        }
        Ok(any)
    }
    fn take_arrived(&self, inbox: &Inbox, id: &str, kind: Kind, url: Option<&str>) -> Result<bool> {
        let (now, before): (Option<Place>, Option<Place>) = (inbox.get(&of("now", id, kind))?, inbox.get(&of("before", id, kind))?);
        let arrived = inbox.arrived(id, kind)?;
        if arrived.is_none() && now == before {
            return Ok(false);
        }
        let db = self.db(id)?;
        let mut at = None;
        while let Some(arrived) = &arrived {
            let page = arrived.scan_filtered(at.as_ref(), PAGE, &ScanFilter::default())?;
            let ids: Vec<String> = page.entries.iter().map(|m| m.id.clone()).collect();
            let mut rest = &ids[..];
            while !rest.is_empty() {
                let (n, entries) = arrived.portion(rest, PAGE_BYTES)?;
                db.take_entries(kind, entries)?;
                rest = &rest[n..];
            }
            at = page.next;
            if !page.more {
                break;
            }
        }
        if arrived.is_some() && (id == DIRECTORY_DB || id == USER_DIRECTORY_DB) {
            self.unsettled.store(true, Ordering::Relaxed);
        }
        // Only if the tenant is where the run began. Otherwise the next `sync` finds that it has these entries.
        if let (Some(url), Some(now)) = (url, now) {
            let (store, server) = (db.peer(kind)?, self.at_server(url, id, kind));
            let key = place_key(&server, &*store)?;
            let here = store.place(&key)?;
            if here.as_ref().map(from) == before.as_ref().map(from) {
                let target_epoch = store.head()?.epoch;
                store.set_place(&key, Some(&Place { target_epoch, hold: None, ..now.clone() }))?;
            }
            inbox.set(&of("before", id, kind), &now)?;
        }
        Ok(arrived.is_some())
    }
    fn at_server(&self, url: &str, db: &str, kind: Kind) -> HttpClient {
        HttpClient::connect(url, self.tenant.id(), db, &self.tenant.who).of(kind)
    }
    /// After a `sync` of everything, so that the next run begins there.
    pub(super) fn plan_after(&self, run: &SyncRun) {
        if run.is_over() && !run.done.cancelled && matches!(run.to, Other::Server(_, None)) {
            if let Err(e) = self.plan_fetching() {
                log!(Warn, "the next fetch in the background begins further back: {e:#}");
            }
        }
    }
    /// Where the tenant is now.
    fn plan_fetching(&self) -> Result<()> {
        let (Some(inbox), Some(url)) = (self.fetched()?, self.server()) else { return Ok(()) };
        let mut dbs = vec![DIRECTORY_DB.to_string(), USER_DIRECTORY_DB.to_string()];
        dbs.extend(self.databases()?.into_iter().map(|d| d.name));
        let me = norm(&self.tenant.who.signing_public_pem);
        for db in &dbs {
            for kind in KINDS {
                let store = self.tenant.store(db, kind)?;
                let place = store.place(&place_key(&self.at_server(&url, db, kind), &*store)?)?;
                // A place counts for the store that has it. This one is for the other store.
                let place = place.map(|p| Place { target_epoch: DROP_ONLY.into(), hold: None, ..p });
                inbox.set(&of("now", db, kind), &place)?;
                inbox.set(&of("before", db, kind), &place)?;
                // What this device sent comes back with the next fetch.
                let (store, seen) = (store.lock().unwrap(), of("seen", db, kind));
                let last = store.max_order();
                let since = inbox.get::<i64>(&seen)?.unwrap_or(0).max(last - OWN);
                let mut at = Some(Cursor { receipt_order: since, id: String::new() });
                let mut own = vec![];
                loop {
                    let page = store.scan_filtered(at.as_ref(), PAGE, &ScanFilter::default())?;
                    own.extend(page.entries.into_iter().filter(|m| norm(&m.created_by_public_key) == me).map(|m| m.id));
                    if !page.more {
                        break;
                    }
                    at = page.next;
                }
                inbox.set(&of("own", db, kind), &own)?;
                inbox.set(&seen, &last)?;
            }
        }
        inbox.set(SERVER, &url)?;
        inbox.set(DATABASES, &dbs)
    }
}
/// Where a place is at the source.
fn from(p: &Place) -> (&str, Option<(i64, &str)>) {
    (&p.source_epoch, p.cursor.as_ref().map(|c| (c.receipt_order, c.id.as_str())))
}
impl Inbox {
    fn fetch(&self, key: &FetchKey, o: &FetchOptions, stop: &AtomicBool, is_late: &(dyn Fn() -> bool + Sync)) -> Result<Fetched> {
        let Some(url) = self.get::<String>(SERVER)? else { return Ok(Fetched { complete: true, ..Default::default() }) };
        let dbs: Vec<String> = self.get(DATABASES)?.unwrap_or_default();
        let (mut closed, mut found) = (HashSet::new(), BTreeMap::<&str, FetchedDatabase>::new());
        let progress = |p: &crate::transfer::Progress| {
            if p.phase != Phase::Complete && is_late() {
                stop.store(true, Ordering::Relaxed);
            }
        };
        // All documents before the first file: there may not be time for everything.
        for kind in KINDS.into_iter().filter(|k| *k == Kind::Docs || o.files) {
            for db in &dbs {
                if stop.load(Ordering::Relaxed) || is_late() {
                    return Ok(Fetched { databases: found.into_values().collect(), complete: false });
                }
                if closed.contains(db) || kind == Kind::Attachments && (db == DIRECTORY_DB || db == USER_DIRECTORY_DB) {
                    continue;
                }
                let store = self.arrived(db, kind)?.map(|s| Arc::new(Mutex::new(s)));
                let own = self.get::<Vec<String>>(&of("own", db, kind))?.unwrap_or_default().into_iter().collect();
                let to = Arriving { inbox: self, db, kind, own, store: Mutex::new(store) };
                let server = HttpClient::connect_to_fetch(&url, db, key)?.of(kind);
                let done = match sync(&server, &to, &to, &Options { cancel: Some(stop), progress: Some(&progress), ..Default::default() }) {
                    Err(e) if e.is::<AccessDenied>() => {
                        closed.insert(db);
                        continue;
                    }
                    done => done?,
                };
                if done.transferred > 0 {
                    let new = || FetchedDatabase { name: db.clone(), changes: 0, files: 0 };
                    let d = found.entry(db).or_insert_with(new);
                    *(if kind == Kind::Docs { &mut d.changes } else { &mut d.files }) += done.transferred;
                }
            }
        }
        Ok(Fetched { databases: found.into_values().collect(), complete: !stop.load(Ordering::Relaxed) })
    }
}
