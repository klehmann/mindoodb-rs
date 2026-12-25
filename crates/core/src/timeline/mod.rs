//! Which values a few fields of all documents had when (reference:
//! `history/HistoryIndex.ts` and `HistoryTable.ts`).
//!
//! The setup document says which fields. The index is one structure in memory, kept in one
//! encrypted file next to the summary, and brought up to date when someone asks. For the
//! fields it tracks it gives the same answers as opening the database at a time of the past.
mod buckets;
mod build;
mod config;
mod queries;
use crate::attribution::Attribution;
use crate::clock;
use crate::db::Db;
use crate::draft::DraftNotAllowed;
use crate::query::{canonical, fail};
use crate::rights::{JOIN_REQUESTS_DB, USER_DIRECTORY_DB};
use crate::summary::is_storage;
#[cfg(not(target_family = "wasm"))]
use crate::summary::{delete_file, replace_file};
use crate::tenant::SharedStore;
use crate::time::{TimeBasis, Until};
use crate::trust::DIRECTORY_DB;
use anyhow::{bail, Result};
pub use buckets::{buckets, Bucket};
use build::{Outcome, Values};
use config::Resolved;
pub use config::{HistoryConfig, SETUP_FIELD};
pub use queries::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

#[cfg(not(target_family = "wasm"))]
const FILE: &str = "history.cache";
/// Change it when the file or what is in it changes.
const VERSION: u32 = 1;
/// So many documents may be built again after a crash.
#[cfg(not(target_family = "wasm"))]
const UNSAVED: usize = 200;

/// The document had these values from `from` on, before `to`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Version {
    pub from: i64,
    /// None: until now.
    pub to: Option<i64>,
    /// In the order of the fields. None: the document had no such field.
    #[serde(with = "lists")]
    pub values: Values,
    pub author: u32,
    /// Several changes were made one. The first of them was then.
    pub run_from: Option<i64>,
    pub agent: Option<u32>,
}
/// JSON has no difference between null and nothing.
mod lists {
    use super::Values;
    use serde::{Deserialize, Deserializer, Serializer};
    use serde_json::Value;
    pub fn serialize<S: Serializer>(v: &Values, s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(v.iter().map(|v| Vec::from_iter(v.as_ref())))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Values, D::Error> {
        let all = Vec::<Vec<Value>>::deserialize(d)?;
        Ok(all.into_iter().map(|mut v| v.pop()).collect())
    }
}
/// What one run of an agent did to a document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Run {
    pub run: String,
    pub run_id: Option<String>,
    pub from: i64,
    pub to: i64,
    pub author: u32,
    pub via: String,
    pub app: Option<String>,
    pub model: Option<String>,
    pub tools: Vec<String>,
    pub fields: BTreeSet<String>,
    pub entries: usize,
    pub confirmed: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Timeline {
    /// Where in the feed its last change was.
    place: i64,
    key_id: String,
    versions: Vec<Version>,
    runs: Vec<Run>,
    spans: usize,
}
/// While a field keeps its value.
#[derive(Clone, Copy, Debug)]
struct Span<'t> {
    from: i64,
    to: Option<i64>,
    value: &'t Value,
    author: u32,
    agent: Option<u32>,
    /// What it had right before, and since when.
    previous: Option<(i64, &'t Value)>,
    version: &'t Version,
}
impl Timeline {
    /// A gap, while the document was deleted, ends it.
    fn spans(&self, field: usize) -> Vec<Span<'_>> {
        let mut spans: Vec<Span> = vec![];
        let (mut open, mut key, mut last_to): (bool, String, Option<i64>) = (false, String::new(), None);
        for v in &self.versions {
            let value = v.values[field].as_ref();
            let new_key = value.map(canonical).unwrap_or_default();
            let mut previous = None;
            if let Some(s) = spans.last_mut().filter(|_| open) {
                let adjacent = last_to == Some(v.from);
                if !adjacent || key != new_key {
                    s.to = last_to;
                    previous = adjacent.then_some((s.from, s.value));
                    open = false;
                }
            }
            if let Some(value) = value.filter(|_| !open) {
                spans.push(Span { from: v.from, to: None, value, author: v.author, agent: v.agent, previous, version: v });
                (open, key) = (true, new_key);
            }
            last_to = v.to;
        }
        if let Some(s) = spans.last_mut().filter(|_| open) {
            s.to = last_to;
        }
        spans
    }
    fn at(&self, t: i64) -> Option<&Version> {
        self.versions.iter().find(|v| v.from < t && v.to.is_none_or(|to| to >= t))
    }
    /// Only the last of several changes that were made one is known.
    fn is_blurred(&self, t: i64) -> bool {
        self.versions.iter().any(|v| v.run_from.is_some_and(|f| f < t && v.from >= t))
    }
}

/// Texts that come up again and again, by number.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Names<T: Eq + Hash> {
    all: Vec<T>,
    #[serde(skip, default = "HashMap::new")]
    ids: HashMap<T, u32>,
}
impl<T: Eq + Hash> Default for Names<T> {
    fn default() -> Self {
        Self { all: vec![], ids: HashMap::new() }
    }
}
impl<T: Eq + Hash + Clone> Names<T> {
    fn id(&mut self, name: T) -> u32 {
        if self.ids.len() != self.all.len() {
            self.ids = self.all.iter().cloned().zip(0..).collect();
        }
        *self.ids.entry(name).or_insert_with_key(|n| {
            self.all.push(n.clone());
            self.all.len() as u32 - 1
        })
    }
    fn get(&self, id: u32) -> &T {
        &self.all[id as usize]
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Index {
    version: u32,
    config: Resolved,
    epoch: String,
    /// Everything before is in here.
    cursor: i64,
    covered_until: Option<i64>,
    /// To be read again, whatever their place.
    dirty: BTreeSet<String>,
    /// Without a key, by their place.
    unreadable: BTreeMap<String, i64>,
    docs: BTreeMap<String, Timeline>,
    authors: Names<String>,
    agents: Names<Attribution>,
    /// Keys and removals when it was last compared with the store. New after a start.
    #[serde(skip)]
    keys: Option<String>,
    #[serde(skip)]
    removals: Option<u64>,
    #[serde(skip)]
    unsaved: usize,
}
impl Index {
    fn new(config: Resolved, epoch: String) -> Self {
        Self { version: VERSION, config, epoch, ..Self::default() }
    }
    fn place(&self, id: &str) -> Option<i64> {
        self.docs.get(id).map(|d| d.place).or_else(|| self.unreadable.get(id).copied())
    }
    fn put(&mut self, id: &str, place: i64, outcome: Outcome) {
        self.remove(id);
        match outcome {
            Outcome::Nothing => {}
            Outcome::Unreadable => {
                self.unreadable.insert(id.into(), place);
            }
            Outcome::Built(b) => {
                let versions = b.versions.into_iter().map(|(v, author, agent)| Version {
                    author: self.authors.id(author),
                    agent: agent.map(|a| self.agents.id(a)),
                    ..v
                });
                let versions = versions.collect();
                let runs = b.runs.into_iter().map(|(r, author)| Run { author: self.authors.id(author), ..r }).collect();
                let mut t = Timeline { place, key_id: b.key_id, versions, runs, spans: 0 };
                t.spans = self.count_spans(&t);
                self.docs.insert(id.into(), t);
            }
        }
    }
    fn count_spans(&self, t: &Timeline) -> usize {
        (0..self.config.fields.len()).map(|f| t.spans(f).len()).sum()
    }
    fn remove(&mut self, id: &str) {
        self.unsaved += 1;
        self.dirty.remove(id);
        self.unreadable.remove(id);
        self.docs.remove(id);
    }
    fn forget_before(&mut self, t: i64) {
        for d in self.docs.values_mut() {
            d.versions.retain(|v| v.to.is_none_or(|to| to > t));
            d.runs.retain(|r| r.to > t);
        }
        self.docs.retain(|_, d| !d.versions.is_empty() || !d.runs.is_empty());
        let fields = self.config.fields.len();
        self.docs.values_mut().for_each(|d| d.spans = (0..fields).map(|f| d.spans(f).len()).sum());
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum HistoryState {
    /// No setup, or it says so.
    Disabled,
    /// Not looked at since the start.
    #[default]
    Idle,
    /// For the first time.
    Building,
    CatchingUp,
    Ready,
    /// Somebody stopped it. The next update goes on from there.
    Paused,
    Error,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryStatus {
    pub state: HistoryState,
    pub fields: Vec<String>,
    pub time_basis: TimeBasis,
    /// Changes read in this update.
    pub entries_done: usize,
    pub entries_total: usize,
    pub docs_done: usize,
    pub docs_total: usize,
    /// None: since the beginning.
    pub covered_from: Option<i64>,
    pub covered_until: Option<i64>,
    pub docs: usize,
    pub versions: usize,
    /// Of single fields.
    pub spans: usize,
    pub last_error: Option<String>,
}

pub(crate) struct Shared {
    store: SharedStore,
    updating: Mutex<()>,
    index: Mutex<Index>,
    status: Mutex<HistoryStatus>,
    replayed: AtomicUsize,
}
impl Shared {
    pub fn is_of(&self, store: &SharedStore) -> bool {
        Arc::ptr_eq(&self.store, store)
    }
}
/// By the id of the database and what kind it is.
pub(crate) type Timelines = Mutex<HashMap<String, Arc<Shared>>>;

/// How to bring it up to date.
pub struct HistoryUpdate<'a> {
    /// It asks whether to go on after so many changes.
    pub batch: usize,
    /// No stops it. What was done until then stays.
    pub progress: Option<&'a dyn Fn(&HistoryStatus) -> bool>,
}
impl Default for HistoryUpdate<'_> {
    fn default() -> Self {
        Self { batch: 2000, progress: None }
    }
}

/// The history index of a database. All of the same database see the same.
#[derive(Clone)]
pub struct HistoryIndex<'a> {
    db: Db<'a>,
    shared: Arc<Shared>,
}

/// A document as it was at a time, with the fields of the index.
pub(crate) struct RowAt {
    pub doc_id: String,
    pub values: Values,
    pub last_modified: i64,
}

impl<'a> Db<'a> {
    fn has_history_index(&self) -> bool {
        self.until.is_none() && ![DIRECTORY_DB, USER_DIRECTORY_DB, JOIN_REQUESTS_DB].contains(&self.id.as_str())
    }
    /// For a draft it is the one of the database itself. Nothing is read before somebody
    /// asks for something.
    pub fn history_index(&self) -> Result<HistoryIndex<'a>> {
        if !self.has_history_index() {
            bail!("Database \"{}\" has no history index (system database or time-travel instance).", self.id);
        }
        if self.draft.is_some() {
            return self.tenant.open_db(&self.id)?.history_index();
        }
        let key = self.summary_key().0;
        let mut all = self.tenant.timelines.lock().unwrap();
        if let Some(shared) = all.get(&key).filter(|s| s.is_of(&self.store)) {
            return Ok(HistoryIndex { db: self.clone(), shared: shared.clone() });
        }
        let shared = Arc::new(Shared {
            store: self.store.clone(),
            updating: Mutex::default(),
            index: Mutex::default(),
            status: Mutex::default(),
            replayed: AtomicUsize::new(0),
        });
        all.insert(key, shared.clone());
        let h = HistoryIndex { db: self.clone(), shared };
        h.open_file();
        Ok(h)
    }
    /// The configuration everyone uses for this database. None if there is none.
    pub fn history_setup(&self) -> Result<Option<HistoryConfig>> {
        Ok(self.setup(SETUP_FIELD)?.as_ref().and_then(HistoryConfig::from_json))
    }
    pub fn set_history_setup(&self, config: Option<&HistoryConfig>) -> Result<()> {
        if self.draft.is_some() {
            return Err(DraftNotAllowed("set_history_setup").into());
        }
        // Only what will be read.
        let clean = config.map(|c| Ok::<_, anyhow::Error>(HistoryConfig::from_json(&serde_json::to_value(c)?).unwrap_or_default()));
        self.set_setup(SETUP_FIELD, clean.transpose()?.map(serde_json::to_value).transpose()?)
    }
    /// The clock that times of the past are meant by, if nobody says.
    pub(crate) fn default_basis(&self) -> TimeBasis {
        let setup = if self.has_history_index() { self.history_setup().ok().flatten() } else { None };
        setup.filter(|c| c.enabled).map_or(TimeBasis::Author, |c| c.time_basis)
    }
    /// The index, if it knows these fields at these times as well as the documents do.
    pub(crate) fn exact_history<'f>(
        &self,
        times: &[i64],
        basis: TimeBasis,
        mut fields: impl Iterator<Item = &'f String>,
        filter: Option<&crate::expr::Expr>,
    ) -> Result<Option<HistoryIndex<'a>>> {
        if !self.has_history_index() || self.draft.is_some() || self.tenant.directory()?.is_enforced() {
            return Ok(None);
        }
        if !self.history_setup().ok().flatten().is_some_and(|c| c.enabled && c.time_basis == basis) {
            return Ok(None);
        }
        let h = self.history_index()?;
        let status = h.update()?;
        let index = h.index();
        let covered = |t: i64| status.covered_from.is_none_or(|f| t >= f) && status.covered_until.is_some_and(|u| t <= u);
        let exact = status.state == HistoryState::Ready
            && times.iter().all(|t| covered(*t))
            && fields.all(|f| index.config.fields.contains(f))
            && filter.is_none_or(|f| queries::Matcher::new(f, &index.config).is_ok());
        drop(index);
        Ok(exact.then_some(h))
    }
    pub(crate) fn forget_history(&self, doc_id: &str) -> Result<()> {
        let shared = self.tenant.timelines.lock().unwrap().get(&self.summary_key().0).cloned();
        if let Some(shared) = &shared {
            shared.index.lock().unwrap().remove(doc_id);
        }
        #[cfg(not(target_family = "wasm"))]
        if let Some(path) = self.history_file().filter(|p| p.exists()) {
            match shared {
                Some(shared) => HistoryIndex { db: self.clone(), shared }.save()?,
                None => delete_file(&path)?,
            }
        }
        Ok(())
    }
    /// None for drafts, the past and what must not stay here.
    #[cfg(not(target_family = "wasm"))]
    fn history_file(&self) -> Option<std::path::PathBuf> {
        crate::summary::file(self, FILE).filter(|_| self.until.is_none())
    }
}

impl HistoryIndex<'_> {
    fn index(&self) -> MutexGuard<'_, Index> {
        self.shared.index.lock().unwrap()
    }
    fn set_status(&self, f: impl FnOnce(&mut HistoryStatus)) -> HistoryStatus {
        let mut s = self.shared.status.lock().unwrap();
        f(&mut s);
        s.clone()
    }
    pub fn status(&self) -> Result<HistoryStatus> {
        let s = self.set_status(|_| ());
        let off = s.state == HistoryState::Idle && !self.db.history_setup()?.is_some_and(|c| c.enabled);
        Ok(if off { HistoryStatus { state: HistoryState::Disabled, ..s } } else { s })
    }
    pub fn update(&self) -> Result<HistoryStatus> {
        self.update_with(&HistoryUpdate::default())
    }
    /// Reads the documents that changed since the last time.
    pub fn update_with(&self, o: &HistoryUpdate) -> Result<HistoryStatus> {
        if self.db.tenant.directory()?.is_enforced() {
            bail!("The history index is not available for databases with access control lists yet.");
        }
        let _one = self.shared.updating.lock().unwrap();
        self.follow(o).inspect_err(|e| {
            self.set_status(|s| (s.state, s.last_error) = (HistoryState::Error, Some(e.to_string())));
        })
    }
    fn follow(&self, o: &HistoryUpdate) -> Result<HistoryStatus> {
        let db = &self.db;
        let of_summary = || db.summary_setup().ok().flatten().map(|c| c.include).unwrap_or_default();
        let config = db.history_setup()?.unwrap_or_default().resolve(of_summary);
        self.set_status(|s| (s.fields, s.time_basis, s.last_error) = (config.fields.clone(), config.basis, None));
        if !config.enabled || config.fields.is_empty() {
            *self.index() = Index::default();
            #[cfg(not(target_family = "wasm"))]
            if let Some(path) = db.history_file() {
                delete_file(&path)?;
            }
            let why = "No fields to track: set historySetup.fields or summarySetup.include.";
            return Ok(self.set_status(|s| {
                let last_error = config.enabled.then(|| why.to_string());
                *s = HistoryStatus {
                    state: HistoryState::Disabled,
                    fields: std::mem::take(&mut s.fields),
                    time_basis: s.time_basis,
                    last_error,
                    ..Default::default()
                };
            }));
        }
        // What is written from here on is for the next time.
        let now = clock::now();
        let end = db.settle()?;
        let work = self.work(&config)?;
        let mut left = Vec::with_capacity(work.len());
        for (id, place) in work {
            let n = db.store().count_changes(&id)?;
            left.push((id, place, n));
        }
        let first = self.index().covered_until.is_none();
        let mut status = self.set_status(|s| {
            s.state = if first { HistoryState::Building } else { HistoryState::CatchingUp };
            (s.entries_done, s.docs_done) = (0, 0);
            (s.entries_total, s.docs_total) = (left.iter().map(|(.., n)| n).sum(), left.len());
        });
        let mut left = &left[..];
        loop {
            if !o.progress.is_none_or(|f| f(&status)) && !left.is_empty() {
                return Ok(self.set_status(|s| s.state = HistoryState::Paused));
            }
            let mut entries = 0;
            let mut fits = |(_, _, n): &(String, i64, usize)| {
                let fits = entries == 0 || entries + n <= o.batch;
                entries += n;
                fits
            };
            let size = left.iter().map_while(|d| fits(d).then_some(())).count();
            let (batch, rest) = left.split_at(size);
            if batch.is_empty() {
                break;
            }
            for (id, place, _) in batch {
                let outcome = match build::build(db, id, &config) {
                    Ok(o) => o,
                    Err(e) if is_storage(&e) => return Err(e),
                    // It will not get better by trying again.
                    Err(_) => Outcome::Unreadable,
                };
                let mut index = self.index();
                // Somebody may have purged it meanwhile.
                let is_there = db.store().doc_place(id)?.is_some();
                index.put(id, *place, if is_there { outcome } else { Outcome::Nothing });
            }
            status = self.set_status(|s| {
                s.docs_done += batch.len();
                s.entries_done += batch.iter().map(|(.., n)| n).sum::<usize>();
            });
            left = rest;
        }
        {
            let mut index = self.index();
            (index.cursor, index.covered_until) = (end, Some(now));
            if let Some(keep) = config.retention {
                index.forget_before(now - keep);
            }
            status = self.set_status(|s| {
                s.state = HistoryState::Ready;
                (s.covered_from, s.covered_until) = (config.retention.map(|r| now - r), Some(now));
                s.docs = index.docs.len();
                s.versions = index.docs.values().map(|d| d.versions.len()).sum();
                s.spans = index.docs.values().map(|d| d.spans).sum();
            });
        }
        self.save_file(false)?;
        if let Some(progress) = o.progress {
            progress(&status);
        }
        Ok(status)
    }
    /// The documents to read, with their places in the feed, by id.
    fn work(&self, config: &Resolved) -> Result<Vec<(String, i64)>> {
        let db = &self.db;
        let (epoch, removals) = {
            let s = db.store();
            (s.epoch.clone(), s.removals())
        };
        let keys = format!("{} {}", db.tenant.keys().cursor(), db.tenant.key_state()?);
        let mut index = self.index();
        if index.version != VERSION || index.config != *config || index.epoch != epoch {
            *index = Index::new(config.clone(), epoch);
        }
        let mut work: BTreeMap<String, i64>;
        if index.removals == Some(removals) || index.covered_until.is_none() {
            work = db.store().changed_docs(index.cursor, None)?.into_iter().collect();
        } else {
            work = db.store().changed_docs(0, None)?.into_iter().collect();
            let gone: Vec<String> =
                index.docs.keys().chain(index.unreadable.keys()).filter(|id| !work.contains_key(*id)).cloned().collect();
            gone.iter().for_each(|id| index.remove(id));
        }
        index.removals = Some(removals);
        if index.keys.as_ref() != Some(&keys) {
            let used: BTreeSet<String> = index.docs.values().map(|d| d.key_id.clone()).collect();
            let ring = db.ring(used.iter().map(String::as_str))?;
            let mut again: Vec<String> = index.unreadable.keys().cloned().collect();
            again.extend(index.docs.iter().filter(|(_, d)| !ring.has(&d.key_id)).map(|(id, _)| id.clone()));
            index.dirty.extend(again);
            index.keys = Some(keys);
        }
        for id in index.dirty.clone() {
            match db.store().doc_place(&id)? {
                Some(place) => work.insert(id, place),
                None => {
                    index.remove(&id);
                    work.remove(&id)
                }
            };
        }
        // Those that an update that was stopped had done already have their place.
        work.retain(|id, place| config.wants(id) && (index.dirty.contains(id) || index.place(id) != Some(*place)));
        Ok(work.into_iter().collect())
    }
    /// Takes a document out until it changes, or all are looked at again.
    pub fn remove(&self, doc_id: &str) {
        self.index().remove(doc_id);
    }
    /// Throws everything away. The next update reads every document.
    pub fn clear(&self) {
        *self.index() = Index::default();
        self.set_status(|s| *s = HistoryStatus::default());
    }

    /// How many documents had to be read for questions about a time, because changes on both
    /// sides of it were made one.
    pub fn replayed(&self) -> usize {
        self.shared.replayed.load(Ordering::Relaxed)
    }
    /// The documents as they were before `t`.
    pub(crate) fn rows_at(&self, t: i64, filter: Option<&crate::expr::Expr>, prefixes: &[String]) -> Result<Vec<RowAt>> {
        let (mut rows, mut again) = (vec![], vec![]);
        let (config, basis) = {
            let index = self.index();
            for (id, d) in index.docs.iter().filter(|(id, _)| prefixes.is_empty() || prefixes.iter().any(|p| crate::ids::has_prefix(id, p)))
            {
                if d.is_blurred(t) {
                    again.push(id.clone());
                } else if let Some(v) = d.at(t) {
                    rows.push(RowAt { doc_id: id.clone(), values: v.values.clone(), last_modified: v.from });
                }
            }
            (index.config.clone(), index.config.basis)
        };
        let past = Db { until: Some(Until { before: t, basis }), ..self.db.clone() };
        for id in &again {
            match past.load(id, past.until) {
                Ok(d) if !d.deleted => {
                    rows.push(RowAt { doc_id: id.clone(), values: build::values(&d, &config.fields)?, last_modified: t });
                }
                Err(e) if is_storage(&e) => return Err(e),
                _ => {}
            }
        }
        if let Some(f) = filter {
            let m = queries::Matcher::new(f, &config)?;
            rows.retain(|r| m.test(&r.values, &r.doc_id, r.last_modified));
        }
        self.shared.replayed.fetch_add(again.len(), Ordering::Relaxed);
        Ok(rows)
    }
    pub(crate) fn fields(&self) -> Vec<String> {
        self.index().config.fields.clone()
    }
    /// The index for a query, up to date.
    fn ready(&self) -> Result<(MutexGuard<'_, Index>, HistoryStatus)> {
        let status = self.update()?;
        if status.state == HistoryState::Disabled {
            return fail("The history index is not enabled for this database (see set_history_setup).");
        }
        Ok((self.index(), status))
    }

    // ---- the file

    /// One that cannot be read is built again.
    #[cfg(not(target_family = "wasm"))]
    fn open_file(&self) {
        let Some(path) = self.db.history_file() else { return };
        let open =
            || -> Result<Index> { Ok(serde_json::from_slice(&self.db.tenant.open_cache(&std::fs::read(path)?, &self.sealed_for())?)?) };
        if let Ok(index) = open() {
            *self.index() = index;
        }
    }
    #[cfg(not(target_family = "wasm"))]
    fn sealed_for(&self) -> String {
        format!("{}/history", self.db.id)
    }
    /// Encrypted for this user. Without `now` only if many documents changed.
    #[cfg(not(target_family = "wasm"))]
    fn save_file(&self, now: bool) -> Result<()> {
        let Some(path) = self.db.history_file() else { return Ok(()) };
        let mut index = self.index();
        let few = index.unsaved < UNSAVED || index.unsaved < index.docs.len() / 10;
        if index.unsaved == 0 || index.version == 0 || (few && !now) {
            return Ok(());
        }
        replace_file(&path, &self.db.tenant.seal_cache(&serde_json::to_vec(&*index)?, &self.sealed_for())?)?;
        index.unsaved = 0;
        Ok(())
    }
    #[cfg(target_family = "wasm")]
    fn open_file(&self) {}
    #[cfg(target_family = "wasm")]
    fn save_file(&self, _now: bool) -> Result<()> {
        Ok(())
    }
    /// Writes the index to disk, so that the next start need not read the documents. Does
    /// nothing for a tenant in memory.
    pub fn save(&self) -> Result<()> {
        self.save_file(true)
    }
}
impl crate::Tenant {
    pub(crate) fn save_timelines(&self) -> Result<()> {
        let open: Vec<_> = self.timelines.lock().unwrap().iter().map(|(k, s)| (k.clone(), s.clone())).collect();
        // What must not stay here has a colon.
        for (id, shared) in open.into_iter().filter(|(id, _)| !id.contains(':')) {
            HistoryIndex { db: self.db(&id, shared.store.clone(), false), shared }.save()?;
        }
        Ok(())
    }
}
