//! Keeps the databases of a session and the server in step: every few seconds, and when asked.
use anyhow::{Context, Result};
use mindoodb_core::app::{App, Part};
use mindoodb_core::crypto::Identity;
use mindoodb_core::log;
use mindoodb_core::transfer::{Phase, Progress};
use mindoodb_core::{rights::USER_DIRECTORY_DB, trust::DIRECTORY_DB};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const EVERY: Duration = Duration::from_secs(5);
/// Every member needs them: who belongs to the tenant, and the keys for them.
pub const SYSTEM: [&str; 2] = [DIRECTORY_DB, USER_DIRECTORY_DB];

/// Gets each step of a sync.
pub type Hear = dyn Fn(&Value) + Send + Sync;

pub struct Syncing {
    app: Arc<App>,
    /// Those of the session that are kept here.
    dbs: Arc<Mutex<BTreeSet<String>>>,
    hear: Box<Hear>,
    /// Two never overlap.
    one: Mutex<()>,
    timer: Mutex<Timer>,
    wake: Condvar,
    is_closed: AtomicBool,
}
struct Timer {
    is_wanted: bool,
    /// None: there is no server, or nobody wants it.
    next: Option<Instant>,
}

impl Syncing {
    pub fn start(app: Arc<App>, dbs: Arc<Mutex<BTreeSet<String>>>, hear: Box<Hear>) -> Arc<Self> {
        let next = app.server().map(|_| Instant::now() + EVERY);
        let timer = Mutex::new(Timer { is_wanted: true, next });
        let s = Arc::new(Self { app, dbs, hear, one: Mutex::default(), timer, wake: Condvar::new(), is_closed: AtomicBool::new(false) });
        let own = s.clone();
        let started = std::thread::Builder::new().name("mindoodb-sync".into()).spawn(move || own.run());
        if let Err(e) = started {
            log!(Error, "there is no sync in the background: {e}");
        }
        s
    }
    fn run(&self) {
        let mut timer = self.timer.lock().unwrap();
        while !self.is_closed.load(Ordering::Relaxed) {
            let now = Instant::now();
            match timer.next {
                None => timer = self.wake.wait(timer).unwrap(),
                Some(at) if at > now => timer = self.wake.wait_timeout(timer, at - now).unwrap().0,
                Some(_) => {
                    timer.next = Some(now + EVERY);
                    drop(timer);
                    self.tick();
                    timer = self.timer.lock().unwrap();
                }
            }
        }
    }
    fn tick(&self) {
        let _one = self.one.lock().unwrap();
        for db in self.names() {
            if self.is_closed.load(Ordering::Relaxed) || self.app.server().is_none() {
                return;
            }
            if let Err(e) = self.sync(&db, &[true, false], true, None) {
                log!(Warn, "sync of {db} failed, it is tried again: {e:#}");
            }
        }
    }
    fn names(&self) -> Vec<String> {
        let dbs = self.dbs.lock().unwrap();
        SYSTEM.iter().map(|s| s.to_string()).chain(dbs.iter().filter(|d| !SYSTEM.contains(&d.as_str())).cloned()).collect()
    }
    fn set(&self, f: impl FnOnce(&mut Timer)) {
        f(&mut self.timer.lock().unwrap());
        self.wake.notify_all();
    }
    pub fn is_wanted(&self) -> bool {
        self.timer.lock().unwrap().is_wanted
    }
    /// Syncs right away when it is wanted again.
    pub fn want(&self, is_wanted: bool) {
        let has_server = self.app.server().is_some();
        self.set(|t| (t.is_wanted, t.next) = (is_wanted, (is_wanted && has_server).then(Instant::now)));
    }
    /// After the server changed. Not right away: a new tenant is about to send its directory there, and
    /// before that the server lets nobody in.
    pub fn follow_server(&self) {
        let has_server = self.app.server().is_some();
        self.set(|t| t.next = if t.is_wanted && has_server { t.next.or(Some(Instant::now() + EVERY)) } else { None });
    }
    pub fn close(&self) {
        self.is_closed.store(true, Ordering::Relaxed);
        self.set(|_| ());
    }

    /// One database, or all of them.
    pub fn refresh(&self, db: Option<&str>, sending: &[bool]) -> Result<Value> {
        let _one = self.one.lock().unwrap();
        let names = db.map_or_else(|| self.names(), |d| vec![d.into()]);
        let all = names.iter().map(|d| self.sync(d, sending, false, None)).collect::<Result<Vec<_>>>()?;
        let any = |name: &str| all.iter().any(|d| d[name].as_u64() > Some(0));
        let pulled = any("pulledEntries");
        Ok(json!({ "pulled": pulled, "reconciled": pulled, "pushed": any("pushedEntries"), "databases": all }))
    }
    /// For a database that is on the server first: brings its documents, or sends what was written, files
    /// before the documents that name them.
    pub fn refresh_docs(&self, db: &str, sending: bool) -> Result<()> {
        let _one = self.one.lock().unwrap();
        let url = self.app.server().context("there is no server")?;
        let kinds: &[bool] = if sending { &[true, false] } else { &[false] };
        for &files in kinds {
            let done = self.app.sync_one(&url, db, Part { files, sending }, None, &|_| ())?;
            if let Some(r) = done.rejected.first() {
                anyhow::bail!("the server did not take the change: {}", r.reason);
            }
        }
        Ok(())
    }
    /// The server takes what an administrator changed only from them.
    pub fn send_system(&self, admin: Option<&Identity>) -> Result<Vec<Value>> {
        let _one = self.one.lock().unwrap();
        SYSTEM.iter().map(|d| self.sync(d, &[true], false, admin)).collect()
    }
    fn sync(&self, db: &str, sending: &[bool], in_background: bool, admin: Option<&Identity>) -> Result<Value> {
        let url = self.app.server().context("there is no server")?;
        let (mut pulled, mut pushed, mut bytes, mut refused) = (0, 0, 0, 0);
        for files in [false, true] {
            for &sending in sending {
                let is_told = AtomicBool::new(false);
                let tell = |phase: &str, message: String, (scanned, entries, bytes, total): (usize, usize, usize, Option<i64>)| {
                    (self.hear)(&json!({
                        "dbId": db, "direction": if sending { "push" } else { "pull" }, "store": if files { "attachments" } else { "docs" },
                        "phase": phase, "message": message, "scannedEntries": scanned, "transferredEntries": entries,
                        "transferredBytes": bytes, "totalSourceEntries": total, "background": in_background,
                    }))
                };
                let (verb, what) = if sending { ("Pushing", "Push") } else { ("Pulling", "Pull") };
                let complete = |n: usize| format!("{what} complete: {n} entries");
                let on_step = |p: &Progress| {
                    let (phase, message) = match p.phase {
                        Phase::Planning | Phase::Preparing => ("preparing", format!("Looking for new entries of {db}")),
                        Phase::Transferring => ("transferring", format!("{verb} {db}: {} entries", p.transferred)),
                        Phase::Complete if is_told.swap(true, Ordering::Relaxed) => return,
                        Phase::Complete => ("complete", complete(p.transferred)),
                    };
                    tell(phase, message, (p.scanned, p.transferred, p.bytes, p.total));
                };
                let done = self.app.sync_one(&url, db, Part { files, sending }, admin, &on_step)?;
                if !is_told.into_inner() {
                    tell("complete", complete(done.transferred), (done.scanned, done.transferred, done.payload_bytes, None));
                }
                if sending {
                    (pushed, bytes, refused) = (pushed + done.transferred, bytes + done.payload_bytes, refused + done.rejected.len());
                    for r in done.rejected.iter().take(3) {
                        log!(Warn, "{db}: the server did not take an entry: {}", r.reason);
                    }
                } else {
                    pulled += done.transferred;
                }
            }
        }
        Ok(json!({ "dbId": db, "pulledEntries": pulled, "pushedEntries": pushed, "pushedBytes": bytes, "rejectedEntries": refused }))
    }
}
