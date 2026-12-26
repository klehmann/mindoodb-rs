//! Keeps the tenants that this server has in common with another one the same on both
//! (reference: `PeerReplicator.ts`).
use crate::cluster::Cluster;
use crate::config::iso;
use crate::hub::TrustedServer;
use crate::peers::{in_order, redact, Direction, Files, Settings, Trouble};
use anyhow::{Context, Result};
use mindoodb_core::bloom::Bloom;
use mindoodb_core::live::{Event, StoreChange};
use mindoodb_core::lock::Mutex;
use mindoodb_core::log;
use mindoodb_core::now_ms;
use mindoodb_core::sync::ServerLink;
use mindoodb_core::tenant::Kind;
use mindoodb_core::transfer::{self, Options, Peer, Place, Places, Rejected, WithoutPurged, HOLD_ATTEMPTS};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, TryLockError, Weak};
use std::time::{Duration, Instant};

/// Many changes in a row become one run.
const COALESCE: Duration = Duration::from_millis(250);
/// In case the other server's news got lost.
const IDLE: Duration = Duration::from_secs(5 * 60);

/// How long stopping waits for an answer that is still on its way.
pub(crate) const LAST_CALL: Duration = Duration::from_secs(5);

/// What to sync; everything by default.
#[derive(Clone, Debug, Default)]
pub struct Scope {
    pub tenant: Option<String>,
    pub db: Option<String>,
    /// Stops at the next store after this. The run after it goes on there.
    pub until: Option<Instant>,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Outcome {
    pub tenants: usize,
    pub databases: usize,
    pub pushed: usize,
    pub pulled: usize,
    pub bytes: usize,
    pub rejected: usize,
    /// Stores that wait for the other side to learn something.
    pub held: usize,
    pub errors: Vec<String>,
    pub trouble: Option<Trouble>,
    pub deferred: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Session {
    Connected,
    Connecting,
    Backoff,
    Disabled,
    Paused,
    Unreachable,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Health {
    Ok,
    Degraded,
    /// Entries wait. The link looks fine, and yet a database does not move on.
    Stalled,
    Down,
}
/// The worst of the reasons decides.
pub fn health(reasons: &[&str]) -> Health {
    let any = |list: &[&str]| list.iter().any(|r| reasons.contains(r));
    if reasons.is_empty() || any(&["session-disabled", "session-paused"]) {
        Health::Ok
    } else if any(&["peer-unreachable", "peer-auth-failed", "no-url-configured"]) {
        Health::Down
    } else if any(&["entries-awaiting-directory-trust"]) {
        Health::Stalled
    } else {
        Health::Degraded
    }
}
/// Each reason once.
pub fn unique<'a>(all: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut out = vec![];
    for r in all {
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

/// What was read so far, as long as the server runs. After a start it compares once.
#[derive(Default)]
struct Memory(Mutex<HashMap<String, Place>>);
impl Places for Memory {
    fn place(&self, key: &str) -> Result<Option<Place>> {
        Ok(self.0.lock().unwrap().get(key).cloned())
    }
    fn set_place(&self, key: &str, place: Option<&Place>) -> Result<()> {
        let mut all = self.0.lock().unwrap();
        match place {
            Some(p) => drop(all.insert(key.into(), p.clone())),
            None => drop(all.remove(key)),
        }
        Ok(())
    }
}

#[derive(Default)]
struct Shared {
    dbs: Vec<String>,
    last_sync: Option<i64>,
    waiting: usize,
    rejected: usize,
    trouble: Option<Trouble>,
    /// News up to here is about what this server sent.
    known_until: i64,
}
impl Shared {
    fn reasons(&self) -> Vec<&'static str> {
        let all = [
            (self.waiting > 0, "entries-awaiting-directory-trust"),
            (self.trouble == Some(Trouble::AccessDenied), "access-denied-backoff"),
        ];
        all.into_iter().filter(|(yes, _)| *yes).map(|(_, r)| r).collect()
    }
}
struct State {
    peer: TrustedServer,
    settings: Settings,
    /// Made when needed.
    link: Option<ServerLink>,
    running: bool,
    paused: bool,
    /// Removed; nothing starts any more.
    gone: bool,
    session: Session,
    tenants: BTreeMap<String, Shared>,
    compared_at: Option<i64>,
    /// Where a run that ran out of time goes on.
    resume: Option<String>,
    last_sync: Option<i64>,
    moved: usize,
    bytes: usize,
    error: Option<(String, Trouble, i64)>,
    /// Databases with something new, and since when the first of them waits. None is all.
    pending: Vec<Scope>,
    since: Instant,
    connect_at: Option<Instant>,
    idle_at: Instant,
    failures: u32,
    /// Another one makes a running stream of news end.
    stream: u64,
    listening: bool,
    hears: bool,
}
impl State {
    fn url(&self) -> Option<&str> {
        self.peer.url()
    }
    fn note(&mut self, text: &str, trouble: Trouble) {
        self.error = Some((redact(text), trouble, now_ms()));
    }
    fn fail(&mut self, e: &anyhow::Error) {
        self.note(&format!("{e:#}"), Trouble::of(e));
        let (text, trouble, _) = self.error.as_ref().expect("just set");
        log!(Warn, "replication with {}: {text}", self.peer.info.name);
        if *trouble == Trouble::Network {
            self.session = Session::Unreachable;
        } else if ![Session::Paused, Session::Disabled].contains(&self.session) {
            self.session = Session::Backoff;
        }
    }
    fn connect_later(&mut self) {
        self.failures += 1;
        self.connect_at = Some(Instant::now() + Duration::from_secs((1u64 << (self.failures - 1).min(6)).min(60)));
    }
    fn hang_up(&mut self) {
        self.stream += 1;
        (self.listening, self.hears) = (false, false);
    }
    fn wants(&self, tenant: &str, kind: Kind) -> bool {
        self.running
            && !self.paused
            && self.tenants.contains_key(tenant)
            && !(kind == Kind::Attachments && self.settings.attachments == Files::Never)
    }
}

pub struct Replicator {
    pub name: String,
    cluster: Weak<Cluster>,
    state: std::sync::Mutex<State>,
    wake: Condvar,
    /// One run at a time.
    busy: Mutex<()>,
    places: Memory,
    cancel: AtomicBool,
}
/// What a store brought.
#[derive(Default)]
struct Moved {
    pushed: usize,
    pulled: usize,
    bytes: usize,
    rejected: usize,
    held: bool,
    denied: Option<String>,
}

impl Replicator {
    pub fn new(peer: TrustedServer, cluster: Weak<Cluster>) -> Self {
        let now = Instant::now();
        let state = State {
            settings: Settings::of(&peer.settings),
            peer: peer.clone(),
            link: None,
            running: false,
            paused: false,
            gone: false,
            session: Session::Disabled,
            tenants: BTreeMap::new(),
            compared_at: None,
            resume: None,
            last_sync: None,
            moved: 0,
            bytes: 0,
            error: None,
            pending: vec![],
            since: now,
            connect_at: None,
            idle_at: now + IDLE,
            failures: 0,
            stream: 0,
            listening: false,
            hears: false,
        };
        let (places, cancel) = Default::default();
        Self {
            name: peer.info.name,
            cluster,
            state: std::sync::Mutex::new(state),
            wake: Condvar::new(),
            busy: Mutex::default(),
            places,
            cancel,
        }
    }
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Syncs by itself from now on, if there is somebody to sync with.
    pub fn start(self: &Arc<Self>) {
        let Some(cluster) = self.cluster.upgrade() else { return };
        let mut s = self.state();
        let off = s.url().is_none() || s.settings.direction == Direction::Disabled || !cluster.role().talks_to(s.settings.role);
        if s.running || s.gone || off {
            return;
        }
        (s.running, s.connect_at) = (true, Some(Instant::now()));
        if !s.paused {
            s.session = Session::Connecting;
        }
        let me = self.clone();
        let made = std::thread::Builder::new().name(format!("sync {}", self.name)).spawn(move || me.work());
        if let Err(e) = made {
            s.running = false;
            s.fail(&e.into());
        }
    }
    /// For good. A run that is under way ends soon.
    pub fn halt(&self) {
        let mut s = self.state();
        (s.running, s.gone, s.session) = (false, true, Session::Disabled);
        s.hang_up();
        self.cancel.store(true, Ordering::Relaxed);
        self.wake.notify_all();
    }
    /// Also waits until nothing runs any more, but not for a server that does not answer:
    /// whatever comes from it now is not stored.
    pub fn stop(&self) {
        self.stop_until(Instant::now() + LAST_CALL);
    }
    pub(crate) fn stop_until(&self, end: Instant) {
        self.halt();
        while let Err(TryLockError::WouldBlock) = self.busy.try_lock() {
            if Instant::now() >= end {
                log!(Warn, "replication with {} still waits for an answer", self.name);
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    pub fn pause(&self) {
        let mut s = self.state();
        (s.paused, s.session) = (true, Session::Paused);
        s.hang_up();
        self.cancel.store(true, Ordering::Relaxed);
        self.wake.notify_all();
    }
    pub fn resume(&self) {
        let mut s = self.state();
        if !s.paused {
            return;
        }
        s.paused = false;
        s.session = if s.running { Session::Connecting } else { Session::Disabled };
        s.connect_at = Some(Instant::now());
        self.wake.notify_all();
    }
    /// The settings changed. What was read so far stays known.
    pub fn update(self: &Arc<Self>, peer: TrustedServer) {
        let mut s = self.state();
        if s.peer.url() != peer.url() {
            s.link = None;
        }
        let changed = s.peer != peer;
        s.settings = Settings::of(&peer.settings);
        s.peer = peer;
        if !changed {
            return;
        }
        s.hang_up();
        s.failures = 0;
        if s.running {
            let off = s.settings.direction == Direction::Disabled;
            let role = self.cluster.upgrade().is_none_or(|c| c.role().talks_to(s.settings.role));
            if off || !role {
                // The thread ends, and `start` makes another one.
                (s.running, s.session) = (false, Session::Disabled);
            } else {
                s.connect_at = Some(Instant::now());
            }
        }
        self.wake.notify_all();
    }

    /// The thread of a server that is synced by itself.
    fn work(self: Arc<Self>) {
        loop {
            enum Next {
                Connect,
                All,
                Some(Vec<Scope>),
            }
            let next = {
                let mut s = self.state();
                loop {
                    if !s.running {
                        return;
                    }
                    if s.paused {
                        s = self.wake.wait(s).unwrap_or_else(|e| e.into_inner());
                        continue;
                    }
                    let now = Instant::now();
                    if s.connect_at.is_some_and(|t| t <= now) {
                        s.connect_at = None;
                        s.idle_at = now + IDLE;
                        break Next::Connect;
                    }
                    let soon = (!s.pending.is_empty()).then(|| s.since + COALESCE);
                    if soon.is_some_and(|t| t <= now) {
                        break Next::Some(std::mem::take(&mut s.pending));
                    }
                    if s.idle_at <= now {
                        s.idle_at = now + IDLE;
                        break Next::All;
                    }
                    let until = [soon, s.connect_at].into_iter().flatten().fold(s.idle_at, Instant::min);
                    s = self.wake.wait_timeout(s, until - now).unwrap_or_else(|e| e.into_inner()).0;
                }
            };
            if self.cluster.strong_count() == 0 {
                return;
            }
            match next {
                Next::Connect => self.connect(),
                Next::All => {
                    // There may be new tenants.
                    if let Err(e) = self.compare() {
                        self.state().fail(&e);
                    }
                    self.sync_now(&Scope::default());
                }
                // One after the other: a busy tenant must not keep the others waiting, nor
                // many tenants the other server busy.
                Next::Some(all) => all.iter().for_each(|scope| drop(self.sync_now(scope))),
            }
        }
    }
    fn connect(self: &Arc<Self>) {
        if let Err(e) = self.compare() {
            let mut s = self.state();
            s.fail(&e);
            return s.connect_later();
        }
        self.sync_now(&Scope::default());
        let mut s = self.state();
        if !s.running || s.paused || s.listening {
            return;
        }
        if !s.settings.direction.pulls() {
            s.failures = 0;
            return;
        }
        let Some(link) = s.link.clone() else { return };
        s.listening = true;
        let (me, stream) = (self.clone(), s.stream);
        let made = std::thread::Builder::new().name(format!("news {}", self.name)).spawn(move || me.listen(&link, stream));
        if let Err(e) = made {
            s.listening = false;
            s.fail(&e.into());
            s.connect_later();
        }
    }
    /// Until the connection breaks. When it is no longer wanted, that is noticed with the
    /// next sign of life.
    fn listen(&self, link: &ServerLink, stream: u64) {
        let heard = link.events().map(|events| {
            for e in events {
                let mut s = self.state();
                if s.stream != stream {
                    return;
                }
                match e {
                    Event::Open => {
                        (s.hears, s.failures, s.session) = (true, 0, Session::Connected);
                        // What came between the sync and now, nobody told.
                        self.enqueue(&mut s, Scope::default());
                    }
                    Event::Change(c) => self.heard_there(&mut s, &c),
                    _ => {}
                }
            }
        });
        let mut s = self.state();
        if s.stream != stream {
            return;
        }
        (s.listening, s.hears) = (false, false);
        if let Err(e) = heard {
            s.fail(&e);
        }
        s.connect_later();
        self.wake.notify_all();
    }

    fn enqueue(&self, s: &mut State, scope: Scope) {
        if s.pending.is_empty() {
            s.since = Instant::now();
        }
        if !s.pending.iter().any(|p| p.tenant == scope.tenant && p.db == scope.db) {
            s.pending.push(scope);
        }
        self.wake.notify_all();
    }
    fn heard_there(&self, s: &mut State, c: &StoreChange) {
        let (Some(tenant), Some(kind)) = (&c.tenant_id, Kind::named(&c.store_kind)) else { return };
        // It may only tell about what it just got from here.
        let echo = s.tenants.get(tenant).is_some_and(|t| c.max_receipt_order.is_some_and(|o| o <= t.known_until));
        if s.wants(tenant, kind) && !echo {
            self.enqueue(s, Scope { tenant: Some(tenant.clone()), db: Some(c.db_id.clone()), until: None });
        }
    }
    /// Something is new on this server.
    pub fn heard_here(&self, tenant: &str, db: &str, kind: Kind, origin: Option<&str>) {
        // Others still get what this one sent. That is how a spoke's changes go around.
        if origin == Some(&self.name) {
            return;
        }
        let mut s = self.state();
        if s.wants(tenant, kind) && s.settings.direction.pushes() {
            self.enqueue(&mut s, Scope { tenant: Some(tenant.into()), db: Some(db.into()), until: None });
        }
    }
    /// The other server asks for it.
    pub fn sync_soon(self: &Arc<Self>, tenant: Option<String>, db: Option<String>) {
        let scope = Scope { tenant, db, until: None };
        {
            let mut s = self.state();
            if s.running {
                return self.enqueue(&mut s, scope);
            }
        }
        // A server that syncs only when asked has no thread of its own for it.
        let me = self.clone();
        std::thread::spawn(move || me.sync_now(&scope));
    }

    fn link(&self) -> Result<ServerLink> {
        let cluster = self.cluster.upgrade().context("the server stops")?;
        let who = cluster.identity()?;
        let mut s = self.state();
        if let Some(l) = &s.link {
            return Ok(l.clone());
        }
        let url = s.url().with_context(|| format!("Peer {} has no url", self.name))?;
        let link = ServerLink::new(url, who);
        Ok(s.link.insert(link).clone())
    }
    /// Finds the tenants that both have.
    pub fn compare(&self) -> Result<Vec<String>> {
        let cluster = self.cluster.upgrade().context("the server stops")?;
        let here: BTreeSet<String> = cluster.hub.tenants()?.into_iter().collect();
        let mut bloom = Bloom::new(here.len() as u64);
        here.iter().for_each(|t| bloom.insert(t));
        // Some of them may only look as if they were here.
        let there: BTreeSet<String> = self.link()?.shared_tenants(&bloom.into_summary())?.into_iter().collect();
        let shared: Vec<String> = there.intersection(&here).cloned().collect();
        let mut s = self.state();
        s.compared_at = Some(now_ms());
        s.tenants.retain(|t, _| shared.contains(t));
        for t in &shared {
            s.tenants.entry(t.clone()).or_default();
        }
        Ok(shared)
    }

    /// Waits for a run that is under way.
    pub fn sync_now(&self, scope: &Scope) -> Outcome {
        let _one = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Outcome::default();
        let is_on = |s: &State| !s.paused && !s.gone && s.settings.direction != Direction::Disabled && s.url().is_some();
        let nothing_shared = {
            let s = self.state();
            if !is_on(&s) {
                return out;
            }
            self.cancel.store(false, Ordering::Relaxed);
            s.tenants.is_empty()
        };
        if nothing_shared {
            if let Err(e) = self.compare() {
                self.state().fail(&e);
                out.trouble = Some(Trouble::of(&e));
                out.errors.push(format!("{e:#}"));
            }
        }
        let tenants: Vec<String> = {
            let s = self.state();
            let mut all: Vec<String> = s.tenants.keys().filter(|t| scope.tenant.as_ref().is_none_or(|x| x == *t)).cloned().collect();
            if let Some(at) = s.resume.as_ref().and_then(|r| all.iter().position(|t| t == r)) {
                all.rotate_left(at);
            }
            all
        };
        for t in &tenants {
            {
                let mut s = self.state();
                if !is_on(&s) {
                    break;
                }
                let Some(shared) = s.tenants.get_mut(t) else { continue };
                (shared.rejected, shared.waiting, shared.trouble) = (0, 0, None);
            }
            let late = scope.until.is_some_and(|u| Instant::now() >= u);
            let done = if late { Ok(false) } else { self.sync_tenant(t, scope, &mut out) };
            let mut s = self.state();
            match done {
                Ok(true) => {
                    if let Some(shared) = s.tenants.get_mut(t) {
                        shared.last_sync = Some(now_ms());
                    }
                }
                Ok(false) => {
                    (out.deferred, s.resume) = (true, Some(t.clone()));
                    break;
                }
                Err(e) => {
                    s.fail(&e);
                    let trouble = Trouble::of(&e);
                    if let Some(shared) = s.tenants.get_mut(t) {
                        shared.trouble = Some(trouble);
                    }
                    out.trouble = Some(trouble);
                    out.errors.push(format!("{t}: {}", redact(&format!("{e:#}"))));
                }
            }
        }
        let mut s = self.state();
        if !is_on(&s) {
            return out;
        }
        if !out.deferred && scope.tenant.is_none() {
            s.resume = None;
        }
        s.last_sync = Some(now_ms());
        // What waits has to stay visible until it has arrived.
        if out.errors.is_empty() && out.held == 0 {
            (s.error, s.session) = (None, Session::Connected);
        }
        out
    }
    /// False if the time was up.
    fn sync_tenant(&self, tenant: &str, scope: &Scope, out: &mut Outcome) -> Result<bool> {
        let cluster = self.cluster.upgrade().context("the server stops")?;
        let link = self.link()?;
        let dbs = match &scope.db {
            Some(db) => vec![db.clone()],
            None => {
                let mut all = cluster.hub.host(tenant)?.tenant.db_ids()?;
                match link.databases(tenant) {
                    Ok(there) => all.extend(there.into_iter().filter(|d| mindoodb_core::validate::database_id(d).is_ok())),
                    // Every further call would wait for it as well.
                    Err(e) if Trouble::of(&e) == Trouble::Network => return Err(e),
                    // What is here can still go there.
                    Err(e) => log!(Warn, "replication with {}: {}", self.name, redact(&format!("{e:#}"))),
                }
                in_order(all)
            }
        };
        let settings = {
            let mut s = self.state();
            if let Some(shared) = s.tenants.get_mut(tenant).filter(|_| scope.db.is_none()) {
                shared.dbs.clone_from(&dbs);
            }
            s.settings
        };
        out.tenants += 1;
        let docs = dbs.iter().map(|d| (d, Kind::Docs));
        let files = dbs.iter().map(|d| (d, Kind::Attachments));
        let plan: Vec<(&String, Kind)> = match settings.attachments {
            Files::Eager => docs.zip(files).flat_map(|(d, f)| [d, f]).collect(),
            Files::Lazy => docs.chain(files).collect(),
            Files::Never => docs.collect(),
        };
        for (db, kind) in plan {
            if scope.until.is_some_and(|u| Instant::now() >= u) {
                return Ok(false);
            }
            if self.cancel.load(Ordering::Relaxed) {
                break;
            }
            out.databases += (kind == Kind::Docs) as usize;
            let m = self.sync_store(&cluster, &link, tenant, db, kind, settings.direction)?;
            out.pushed += m.pushed;
            out.pulled += m.pulled;
            out.bytes += m.bytes;
            out.rejected += m.rejected;
            out.held += m.held as usize;
            let mut s = self.state();
            s.moved += m.pushed + m.pulled;
            s.bytes += m.bytes;
            if let Some(why) = &m.denied {
                s.note(why, Trouble::AccessDenied);
            }
            if let Some(shared) = s.tenants.get_mut(tenant) {
                shared.rejected += m.rejected;
                shared.waiting += m.held as usize;
                if m.denied.is_some() {
                    shared.trouble = Some(Trouble::AccessDenied);
                }
            }
        }
        Ok(true)
    }
    /// Gets first: the directory from there may be what makes this server's rules complete.
    fn sync_store(&self, cluster: &Cluster, link: &ServerLink, tenant: &str, db: &str, kind: Kind, way: Direction) -> Result<Moved> {
        let mut m = Moved::default();
        // Fetched each time: the tenant may have been opened anew since.
        let host = cluster.hub.host(tenant)?;
        let (here, there) = (host.store(db, kind)?, link.store(tenant, db, kind));
        if way.pulls() {
            let to = WithoutPurged { to: &*here, purged: host.purged_docs(db) };
            m.pulled = self.transfer(&there, &to, &mut m, db)?;
            if m.pulled > 0 {
                if let Err(e) = host.after_pull(db, kind) {
                    // It is tried again with the next change.
                    log!(Warn, "tenant {tenant}: {e:#}");
                }
                cluster.changed(&host, db, kind, Some(&self.name))?;
            }
        }
        if way.pushes() {
            m.pushed = self.transfer(&*here, &there, &mut m, db)?;
            if m.pushed > 0 {
                let head = there.head()?.max_receipt_order;
                if let Some(shared) = self.state().tenants.get_mut(tenant) {
                    shared.known_until = shared.known_until.max(head);
                }
            }
        }
        Ok(m)
    }
    fn transfer(&self, from: &dyn Peer, to: &dyn Peer, m: &mut Moved, db: &str) -> Result<usize> {
        let o = Options { hold: Some(HOLD_ATTEMPTS), cancel: Some(&self.cancel), ..Default::default() };
        let out = match transfer::sync(from, to, &self.places, &o) {
            Ok(out) => out,
            Err(e) if Trouble::of(&e) == Trouble::AccessDenied => {
                // Offered again next time.
                (m.held, m.denied) = (true, Some(redact(&format!("{e:#}"))));
                return Ok(0);
            }
            Err(e) => return Err(e),
        };
        m.bytes += out.payload_bytes;
        m.rejected += out.rejected.len();
        m.held |= out.held;
        self.tell_lost(db, &out.abandoned);
        Ok(out.transferred)
    }
    fn tell_lost(&self, db: &str, lost: &[Rejected]) {
        let Some(first) = lost.first() else { return };
        let mut classes: BTreeMap<&str, usize> = BTreeMap::new();
        lost.iter().for_each(|r| *classes.entry(r.class.name()).or_default() += 1);
        let classes: Vec<String> = classes.iter().map(|(c, n)| format!("{n} {c}")).collect();
        log!(Warn, "replication with {}, {db}: refused for good: {} (such as: {})", self.name, classes.join(", "), redact(&first.reason));
    }
}

/// For administrators. Says nothing about documents or who wrote them.
impl Replicator {
    /// None if the other server has no address.
    pub fn url(&self) -> Option<String> {
        self.state().url().map(String::from)
    }
    pub fn settings(&self) -> Settings {
        self.state().settings
    }
    pub fn topology(&self) -> Value {
        let s = self.state();
        let mut v = json!(s.settings);
        v["name"] = json!(self.name);
        v["url"] = json!(s.url());
        v["sessionActive"] = json!(s.running && !s.paused && s.session == Session::Connected);
        v
    }
    /// None if the servers do not share the tenant.
    pub fn tenant(&self, id: &str) -> Option<Value> {
        self.state().tenants.get(id).map(|t| {
            let reasons = t.reasons();
            json!({
                "tenantId": id, "databases": t.dbs, "lastSyncAt": t.last_sync.map(iso), "lag": 0, "retryQueueDepth": t.waiting,
                "rejectedEntries": t.rejected, "health": health(&reasons), "reasons": reasons,
            })
        })
    }
    fn reasons(s: &State) -> Vec<&'static str> {
        let on = s.running && !s.paused;
        let own = [
            (s.url().is_none(), "no-url-configured"),
            (s.settings.direction == Direction::Disabled, "session-disabled"),
            (s.paused, "session-paused"),
            (s.session == Session::Unreachable, "peer-unreachable"),
            (s.error.as_ref().is_some_and(|e| e.1 == Trouble::Auth), "peer-auth-failed"),
            (on && !s.hears && s.settings.direction.pulls(), "events-disconnected"),
            (s.running && s.compared_at.is_none(), "intersection-stale"),
        ];
        let own = own.into_iter().filter(|(yes, _)| *yes).map(|(_, r)| r);
        unique(own.chain(s.tenants.values().flat_map(Shared::reasons)))
    }
    pub fn status(&self) -> (Value, Vec<&'static str>) {
        let s = self.state();
        let reasons = Self::reasons(&s);
        let sum = |f: fn(&Shared) -> usize| s.tenants.values().map(f).sum::<usize>();
        let e = s.error.as_ref();
        let status = json!({
            "name": self.name, "url": s.url(),
            "direction": s.settings.direction, "role": s.settings.role, "attachments": s.settings.attachments,
            "state": s.session, "health": health(&reasons), "reasons": reasons, "sharedTenants": s.tenants.len(),
            "lastIntersectionAt": s.compared_at.map(iso), "lastSyncAt": s.last_sync.map(iso), "eventsConnected": s.hears,
            "lag": 0, "retryQueueDepth": sum(|t| t.waiting), "rejectedEntries": sum(|t| t.rejected),
            "transferredEntries": s.moved, "transferredBytes": s.bytes,
            "lastError": e.map(|e| &e.0), "lastErrorClass": e.map(|e| e.1), "lastErrorAt": e.map(|e| iso(e.2)),
        });
        (status, reasons)
    }
}
