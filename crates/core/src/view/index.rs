//! The rows of views in SQLite (reference: `sql/SqlViewIndex.ts`): documents and the
//! categories above them, each under a key that sorts like the view. A category knows how
//! many entries are below it and their totals, so reading a page touches only the page.
use super::rows::{Layout, ViewRow};
use crate::crypto::sha256_hex;
use anyhow::{Context as _, Result};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Raise it when the tables change: older files are thrown away.
const VERSION: i64 = 1;
const SCHEMA: &str = "
CREATE TABLE view (n INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, state TEXT NOT NULL);
CREATE TABLE row (
  view INTEGER NOT NULL, cat TEXT NOT NULL, sort TEXT NOT NULL, origin TEXT NOT NULL, doc TEXT NOT NULL,
  key_id TEXT, cols TEXT NOT NULL, PRIMARY KEY (view, cat, sort)) WITHOUT ROWID;
-- SQLite prefers the primary key, even for a single document.
CREATE INDEX row_doc ON row(view, origin, doc);
CREATE TABLE cat (
  view INTEGER NOT NULL, key TEXT NOT NULL, parent TEXT, id TEXT NOT NULL, value TEXT NOT NULL, col TEXT NOT NULL,
  indent INTEGER NOT NULL, cats INTEGER NOT NULL, docs INTEGER NOT NULL, all_cats INTEGER NOT NULL,
  all_docs INTEGER NOT NULL, totals TEXT NOT NULL, PRIMARY KEY (view, key)) WITHOUT ROWID;
CREATE INDEX cat_parent ON cat(view, parent, key);
CREATE INDEX cat_id ON cat(view, id);
";

struct Tables {
    db: Mutex<Connection>,
    /// How often each view changed.
    generations: Mutex<HashMap<i64, Arc<AtomicU64>>>,
    /// Changes since it was written to a file.
    unsaved: AtomicUsize,
}
/// A place for the rows of views, by the id of each. Its views and their navigators share it.
#[derive(Clone)]
pub struct Views(Arc<Tables>);
impl Views {
    pub fn in_memory() -> Result<Self> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(SCHEMA)?;
        db.pragma_update(None, "user_version", VERSION)?;
        Ok(Self::of(db))
    }
    fn of(db: Connection) -> Self {
        db.set_prepared_statement_cache_capacity(64);
        Self(Arc::new(Tables { db: Mutex::new(db), generations: Mutex::default(), unsaved: AtomicUsize::new(0) }))
    }
    #[cfg(not(target_family = "wasm"))]
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut db = Connection::open_in_memory()?;
        db.deserialize_read_exact(rusqlite::MAIN_DB, bytes, bytes.len(), false)?;
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        anyhow::ensure!(version == VERSION, "views of another version");
        Ok(Self::of(db))
    }
    /// None if nothing changed since the last time.
    #[cfg(not(target_family = "wasm"))]
    pub fn image(&self) -> Result<Option<Vec<u8>>> {
        let mut db = self.lock();
        if self.0.unsaved.swap(0, Ordering::Relaxed) == 0 {
            return Ok(None);
        }
        Ok(Some(db.serialize(rusqlite::MAIN_DB)?.to_vec()))
    }
    /// The last image could not be kept.
    #[cfg(not(target_family = "wasm"))]
    pub fn not_saved(&self) {
        self.0.unsaved.fetch_add(1, Ordering::Relaxed);
    }
    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.0.db.lock().unwrap()
    }
    fn changed(&self, n: i64) {
        self.generation(n).fetch_add(1, Ordering::Relaxed);
        self.0.unsaved.fetch_add(1, Ordering::Relaxed);
    }
    fn generation(&self, n: i64) -> Arc<AtomicU64> {
        self.0.generations.lock().unwrap().entry(n).or_default().clone()
    }

    pub fn ids(&self) -> Result<Vec<String>> {
        let db = self.lock();
        let mut q = db.prepare_cached("SELECT id FROM view ORDER BY id")?;
        let rows = q.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
    /// Returns whether it was there. An open one is empty from now on.
    pub fn remove(&self, id: &str) -> Result<bool> {
        let mut db = self.lock();
        let Some(n) = number(&db, id)? else { return Ok(false) };
        let tx = db.transaction()?;
        clear(&tx, n)?;
        tx.execute("DELETE FROM view WHERE n=?", [n])?;
        tx.commit()?;
        self.changed(n);
        Ok(true)
    }
    /// The id of a view as a draft shows it.
    pub fn draft_id(id: &str, draft: &str) -> String {
        format!("{id}@draft:{draft}")
    }
    /// When a draft is over. Returns how many there were.
    pub fn remove_drafts(&self, draft: &str) -> Result<usize> {
        let end = Self::draft_id("", draft);
        let of_draft: Vec<String> = self.ids()?.into_iter().filter(|id| id.ends_with(&end)).collect();
        for id in &of_draft {
            self.remove(id)?;
        }
        Ok(of_draft.len())
    }
}
fn number(db: &Connection, id: &str) -> Result<Option<i64>> {
    Ok(db.prepare_cached("SELECT n FROM view WHERE id=?")?.query_row([id], |r| r.get(0)).optional()?)
}
fn clear(db: &Connection, n: i64) -> Result<()> {
    db.execute("DELETE FROM row WHERE view=?", [n])?;
    db.execute("DELETE FROM cat WHERE view=?", [n])?;
    Ok(())
}
fn add_root(db: &Connection, n: i64) -> Result<()> {
    db.execute("INSERT OR IGNORE INTO cat VALUES (?,'',NULL,'root','null','',0,0,0,0,0,'{}')", [n])?;
    Ok(())
}

/// Documents that come into a view or leave it.
#[derive(Clone, Debug, Default)]
pub struct Change {
    /// Where the documents are from. Ids need only be different within it.
    pub origin: String,
    /// All others of this origin leave.
    pub reset: bool,
    pub removed: Vec<String>,
    /// In place of what was there of the same documents.
    pub added: Vec<Added>,
}
#[derive(Clone, Debug, Default)]
pub struct Added {
    pub doc_id: String,
    /// By the names of the columns.
    pub values: Map<String, Value>,
    /// What the document is encrypted with: without the key it has to leave.
    pub key_id: Option<String>,
}
impl Change {
    pub fn of(origin: &str) -> Self {
        Self { origin: origin.into(), ..Default::default() }
    }
    /// `values` is an object.
    pub fn add(mut self, doc_id: &str, values: Value) -> Self {
        let Value::Object(values) = values else { panic!("the values of the columns are an object") };
        self.added.push(Added { doc_id: doc_id.into(), values, key_id: None });
        self
    }
    pub fn remove(mut self, doc_id: &str) -> Self {
        self.removed.push(doc_id.into());
        self
    }
    pub fn is_empty(&self) -> bool {
        !self.reset && self.removed.is_empty() && self.added.is_empty()
    }
}
/// How many documents an update changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// New ones, and those that look different now.
    pub added: usize,
    pub removed: usize,
}
impl std::ops::AddAssign for Stats {
    fn add_assign(&mut self, o: Self) {
        self.added += o.added;
        self.removed += o.removed;
    }
}

pub(crate) struct Index {
    pub views: Views,
    n: i64,
    pub layout: Layout,
    generation: Arc<AtomicU64>,
    /// Statements that read rows, for tests.
    pub reads: AtomicUsize,
}
/// A category as it is in the table.
pub(crate) struct Cat {
    pub key: String,
    pub parent: Option<String>,
    pub id: String,
    pub value: Value,
    pub column: String,
    pub cats: usize,
    pub docs: usize,
    pub all_cats: usize,
    pub all_docs: usize,
    pub totals: BTreeMap<String, f64>,
}
pub(crate) struct Doc {
    pub cat: String,
    pub sort: String,
    pub origin: String,
    pub id: String,
    pub values: Map<String, Value>,
    pub key_id: Option<String>,
}
const CAT: &str = "key, parent, id, value, col, cats, docs, all_cats, all_docs, totals";
const DOC: &str = "cat, sort, origin, doc, key_id, cols";
type RawCat = (Cat, String, String);
fn cat(r: &rusqlite::Row) -> rusqlite::Result<RawCat> {
    let count = |i: usize| r.get::<_, i64>(i).map(|n| n as usize);
    let c = Cat {
        key: r.get(0)?,
        parent: r.get(1)?,
        id: r.get(2)?,
        value: Value::Null,
        column: r.get(4)?,
        cats: count(5)?,
        docs: count(6)?,
        all_cats: count(7)?,
        all_docs: count(8)?,
        totals: BTreeMap::new(),
    };
    Ok((c, r.get(3)?, r.get(9)?))
}
fn read_cat((mut c, value, totals): RawCat) -> Result<Cat> {
    c.value = serde_json::from_str(&value)?;
    c.totals = serde_json::from_str(&totals)?;
    Ok(c)
}
fn doc(r: &rusqlite::Row) -> rusqlite::Result<(Doc, String)> {
    let d = Doc { cat: r.get(0)?, sort: r.get(1)?, origin: r.get(2)?, id: r.get(3)?, key_id: r.get(4)?, values: Map::new() };
    Ok((d, r.get(5)?))
}
fn read_doc((mut d, values): (Doc, String)) -> Result<Doc> {
    d.values = serde_json::from_str(&values).with_context(|| format!("the row of {}", d.id))?;
    Ok(d)
}

/// Where to start: behind this key, or at the beginning. A negative limit is none.
#[derive(Clone, Copy)]
pub(crate) struct Slice<'a> {
    pub from: Option<&'a str>,
    pub forward: bool,
    pub limit: i64,
}
impl Slice<'_> {
    fn sql(&self, column: &str) -> String {
        let (cmp, order) = if self.forward { (">", "ASC") } else { ("<", "DESC") };
        let from = if self.from.is_some() { format!(" AND {column}{cmp}?") } else { String::new() };
        format!("{from} ORDER BY {column} {order} LIMIT {}", self.limit)
    }
}

/// What a batch does to the categories.
#[derive(Default)]
struct Deltas {
    by_key: HashMap<String, Delta>,
    parents: HashMap<String, Option<String>>,
}
#[derive(Default)]
struct Delta {
    cats: i64,
    docs: i64,
    all_cats: i64,
    all_docs: i64,
    totals: BTreeMap<String, f64>,
}
impl Deltas {
    /// The category itself first, the root last.
    fn chain(&mut self, db: &Connection, n: i64, key: &str) -> Result<Vec<String>> {
        let (mut out, mut at) = (vec![], Some(key.to_string()));
        while let Some(key) = at {
            at = match self.parents.get(&key) {
                Some(p) => p.clone(),
                None => {
                    let p: Option<String> =
                        db.prepare_cached("SELECT parent FROM cat WHERE view=? AND key=?")?.query_row(params![n, key], |r| r.get(0))?;
                    self.parents.insert(key.clone(), p.clone());
                    p
                }
            };
            out.push(key);
        }
        Ok(out)
    }
    fn document(&mut self, db: &Connection, n: i64, key: &str, sign: i64, totals: &BTreeMap<String, f64>) -> Result<()> {
        for (i, key) in self.chain(db, n, key)?.into_iter().enumerate() {
            let d = self.by_key.entry(key).or_default();
            d.docs += if i == 0 { sign } else { 0 };
            d.all_docs += sign;
            for (name, v) in totals {
                *d.totals.entry(name.clone()).or_default() += v * sign as f64;
            }
        }
        Ok(())
    }
    fn category(&mut self, db: &Connection, n: i64, parent: &str, sign: i64) -> Result<()> {
        for (i, key) in self.chain(db, n, parent)?.into_iter().enumerate() {
            let d = self.by_key.entry(key).or_default();
            d.cats += if i == 0 { sign } else { 0 };
            d.all_cats += sign;
        }
        Ok(())
    }
}

impl Index {
    pub fn open(views: &Views, id: &str, layout: Layout) -> Result<Self> {
        let db = views.lock();
        db.execute("INSERT OR IGNORE INTO view (id, state) VALUES (?, '')", [id])?;
        let n = number(&db, id)?.expect("just added");
        add_root(&db, n)?;
        drop(db);
        Ok(Self { views: views.clone(), n, layout, generation: views.generation(n), reads: AtomicUsize::new(0) })
    }
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }
    fn db(&self) -> MutexGuard<'_, Connection> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.views.lock()
    }

    // ---- writing

    /// Empty if nothing was written yet.
    pub fn state(&self) -> Result<String> {
        let state = self.views.lock().query_row("SELECT state FROM view WHERE n=?", [self.n], |r| r.get(0)).optional()?;
        Ok(state.unwrap_or_default())
    }
    pub fn set_state(&self, state: &str) -> Result<()> {
        let changed = self.views.lock().execute("UPDATE view SET state=? WHERE n=? AND state<>?", params![state, self.n, state])?;
        self.views.0.unsaved.fetch_add(changed, Ordering::Relaxed);
        Ok(())
    }
    pub fn clear(&self) -> Result<()> {
        let mut db = self.views.lock();
        let tx = db.transaction()?;
        clear(&tx, self.n)?;
        add_root(&tx, self.n)?;
        tx.execute("UPDATE view SET state='' WHERE n=?", [self.n])?;
        tx.commit()?;
        self.views.changed(self.n);
        Ok(())
    }
    /// Takes over the rows and the state of another view with the same columns.
    pub fn copy_from(&self, id: &str) -> Result<()> {
        let mut db = self.views.lock();
        let Some(from) = number(&db, id)? else { return Ok(()) };
        let tx = db.transaction()?;
        clear(&tx, self.n)?;
        for (table, columns) in [("row", DOC), ("cat", "key, parent, id, value, col, indent, cats, docs, all_cats, all_docs, totals")] {
            tx.execute(&format!("INSERT INTO {table} (view, {columns}) SELECT ?, {columns} FROM {table} WHERE view=?"), [self.n, from])?;
        }
        tx.execute("UPDATE view SET state=(SELECT state FROM view WHERE n=?) WHERE n=?", [from, self.n])?;
        tx.commit()?;
        self.views.changed(self.n);
        Ok(())
    }
    /// All of it or nothing, together with the state.
    pub fn apply(&self, c: &Change, state: Option<&str>) -> Result<Stats> {
        let mut db = self.views.lock();
        let tx = db.transaction()?;
        add_root(&tx, self.n)?;
        let stats = self.write(&tx, c)?;
        if let Some(state) = state {
            tx.execute("UPDATE view SET state=? WHERE n=?", params![state, self.n])?;
            self.views.0.unsaved.fetch_add(1, Ordering::Relaxed);
        }
        tx.commit()?;
        if stats != Stats::default() {
            self.views.changed(self.n);
        }
        Ok(stats)
    }
    fn write(&self, db: &Connection, c: &Change) -> Result<Stats> {
        let n = self.n;
        // The last one counts.
        let added: HashMap<&str, &Added> = c.added.iter().map(|a| (a.doc_id.as_str(), a)).collect();
        let mut gone: BTreeSet<String> = c.removed.iter().cloned().collect();
        if c.reset {
            let mut q = db.prepare_cached("SELECT DISTINCT doc FROM row INDEXED BY row_doc WHERE view=? AND origin=?")?;
            for id in q.query_map(params![n, c.origin], |r| r.get(0))? {
                gone.insert(id?);
            }
        }
        gone.retain(|id| !added.contains_key(id.as_str()));
        let mut stats = Stats::default();
        let mut d = Deltas::default();
        for id in gone {
            stats.removed += usize::from(self.remove_doc(db, &c.origin, &id, &mut d)? > 0);
        }
        let mut known: HashSet<String> = HashSet::new();
        for a in &c.added {
            if !std::ptr::eq(added[a.doc_id.as_str()], a) {
                continue;
            }
            let rows = self.layout.rows(&c.origin, &a.doc_id, &a.values);
            let cols = serde_json::to_string(&a.values)?;
            if self.is_there(db, &c.origin, a, &rows, &cols)? {
                continue;
            }
            stats.added += 1;
            self.remove_doc(db, &c.origin, &a.doc_id, &mut d)?;
            let totals = self.layout.totals_of(&a.values);
            for row in rows {
                self.add_categories(db, &row, &mut known, &mut d)?;
                db.prepare_cached("INSERT OR REPLACE INTO row VALUES (?,?,?,?,?,?,?)")?.execute(params![
                    n,
                    row.category(),
                    row.sort,
                    c.origin,
                    a.doc_id,
                    a.key_id,
                    cols
                ])?;
                d.document(db, n, row.category(), 1, &totals)?;
            }
        }
        self.add_up(db, d)?;
        Ok(stats)
    }
    fn is_there(&self, db: &Connection, origin: &str, a: &Added, rows: &[ViewRow], cols: &str) -> Result<bool> {
        let mut q = db.prepare_cached("SELECT cat, sort, cols, key_id FROM row INDEXED BY row_doc WHERE view=? AND origin=? AND doc=?")?;
        let mut old = q.query(params![self.n, origin, a.doc_id])?;
        let mut count = 0;
        while let Some(r) = old.next()? {
            count += 1;
            let (cat, sort) = (r.get_ref(0)?.as_str()?, r.get_ref(1)?.as_str()?);
            let same = r.get_ref(2)?.as_str()? == cols && r.get_ref(3)?.as_str_or_null()? == a.key_id.as_deref();
            if !same || !rows.iter().any(|w| w.category() == cat && w.sort == sort) {
                return Ok(false);
            }
        }
        Ok(count == rows.len())
    }
    fn remove_doc(&self, db: &Connection, origin: &str, id: &str, d: &mut Deltas) -> Result<usize> {
        let mut q = db.prepare_cached("SELECT cat, cols FROM row INDEXED BY row_doc WHERE view=? AND origin=? AND doc=?")?;
        let rows: Vec<(String, String)> =
            q.query_map(params![self.n, origin, id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
        if rows.is_empty() {
            return Ok(0);
        }
        let totals = match self.layout.totals.is_empty() {
            true => BTreeMap::new(),
            false => self.layout.totals_of(&serde_json::from_str(&rows[0].1)?),
        };
        for (cat, _) in &rows {
            d.document(db, self.n, cat, -1, &totals)?;
        }
        db.prepare_cached("DELETE FROM row INDEXED BY row_doc WHERE view=? AND origin=? AND doc=?")?
            .execute(params![self.n, origin, id])?;
        Ok(rows.len())
    }
    fn add_categories(&self, db: &Connection, row: &ViewRow, known: &mut HashSet<String>, d: &mut Deltas) -> Result<()> {
        let mut parent = "";
        for l in &row.levels {
            if known.insert(l.key.clone()) {
                let id = format!("cat_{}", &sha256_hex(l.key.as_bytes())[..16]);
                let new = db.prepare_cached("INSERT OR IGNORE INTO cat VALUES (?,?,?,?,?,?,?,0,0,0,0,'{}')")?.execute(params![
                    self.n,
                    l.key,
                    parent,
                    id,
                    l.value.to_string(),
                    l.column,
                    l.indent as i64
                ])?;
                if new > 0 {
                    d.category(db, self.n, parent, 1)?;
                }
            }
            parent = &l.key;
        }
        Ok(())
    }
    fn add_up(&self, db: &Connection, mut d: Deltas) -> Result<()> {
        let n = self.n;
        let mut empty = vec![];
        for (key, delta) in &d.by_key {
            let old = "SELECT all_docs, totals FROM cat WHERE view=? AND key=?";
            let (docs, totals): (i64, String) = db.prepare_cached(old)?.query_row(params![n, key], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let mut totals: BTreeMap<String, f64> = serde_json::from_str(&totals)?;
            for (name, v) in &delta.totals {
                *totals.entry(name.clone()).or_default() += v;
            }
            if docs + delta.all_docs == 0 {
                // Without what is left of adding and subtracting fractions.
                totals.clear();
                if !key.is_empty() {
                    empty.push(key.clone());
                }
            }
            db.prepare_cached(
                "UPDATE cat SET cats=cats+?, docs=docs+?, all_cats=all_cats+?, all_docs=all_docs+?, totals=? WHERE view=? AND key=?",
            )?
            .execute(params![
                delta.cats,
                delta.docs,
                delta.all_cats,
                delta.all_docs,
                serde_json::to_string(&totals)?,
                n,
                key
            ])?;
        }
        d.by_key.clear();
        for key in &empty {
            let parent = d.chain(db, n, key)?.swap_remove(1);
            d.category(db, n, &parent, -1)?;
        }
        for (key, delta) in &d.by_key {
            db.prepare_cached("UPDATE cat SET cats=cats+?, all_cats=all_cats+? WHERE view=? AND key=?")?.execute(params![
                delta.cats,
                delta.all_cats,
                n,
                key
            ])?;
        }
        for key in empty {
            db.prepare_cached("DELETE FROM cat WHERE view=? AND key=?")?.execute(params![n, key])?;
        }
        Ok(())
    }

    // ---- reading

    pub fn cat(&self, key: &str) -> Result<Option<Cat>> {
        let db = self.db();
        let mut q = db.prepare_cached(&format!("SELECT {CAT} FROM cat WHERE view=? AND key=?"))?;
        q.query_row(params![self.n, key], cat).optional()?.map(read_cat).transpose()
    }
    pub fn cats(&self, parent: &str, s: Slice) -> Result<Vec<Cat>> {
        let db = self.db();
        let mut q = db.prepare_cached(&format!("SELECT {CAT} FROM cat WHERE view=? AND parent=?{}", s.sql("key")))?;
        let n = self.n.to_string();
        let rows = q.query_map(params_from_iter([n.as_str(), parent].into_iter().chain(s.from)), cat)?;
        rows.map(|r| read_cat(r?)).collect()
    }
    pub fn docs(&self, of: &str, s: Slice) -> Result<Vec<Doc>> {
        let db = self.db();
        let mut q = db.prepare_cached(&format!("SELECT {DOC} FROM row WHERE view=? AND cat=?{}", s.sql("sort")))?;
        let n = self.n.to_string();
        let rows = q.query_map(params_from_iter([n.as_str(), of].into_iter().chain(s.from)), doc)?;
        rows.map(|r| read_doc(r?)).collect()
    }
    /// The one with so many before it.
    pub fn cat_at(&self, parent: &str, offset: usize) -> Result<Option<Cat>> {
        let db = self.db();
        let mut q = db.prepare_cached(&format!("SELECT {CAT} FROM cat WHERE view=? AND parent=? ORDER BY key LIMIT 1 OFFSET ?"))?;
        q.query_row(params![self.n, parent, offset as i64], cat).optional()?.map(read_cat).transpose()
    }
    pub fn doc_at(&self, of: &str, offset: usize) -> Result<Option<Doc>> {
        let db = self.db();
        let mut q = db.prepare_cached(&format!("SELECT {DOC} FROM row WHERE view=? AND cat=? ORDER BY sort LIMIT 1 OFFSET ?"))?;
        q.query_row(params![self.n, of, offset as i64], doc).optional()?.map(read_doc).transpose()
    }
    pub fn doc(&self, of: &str, sort: &str) -> Result<Option<Doc>> {
        let db = self.db();
        let mut q = db.prepare_cached(&format!("SELECT {DOC} FROM row WHERE view=? AND cat=? AND sort=?"))?;
        q.query_row(params![self.n, of, sort], doc).optional()?.map(read_doc).transpose()
    }
    pub fn cats_before(&self, parent: &str, key: &str) -> Result<usize> {
        self.count("SELECT count(*) FROM cat WHERE view=? AND parent=? AND key<?", params![self.n, parent, key])
    }
    pub fn docs_before(&self, of: &str, sort: &str) -> Result<usize> {
        self.count("SELECT count(*) FROM row WHERE view=? AND cat=? AND sort<?", params![self.n, of, sort])
    }
    fn count(&self, sql: &str, params: &[&dyn rusqlite::ToSql]) -> Result<usize> {
        Ok(self.db().prepare_cached(sql)?.query_row(params, |r| r.get::<_, i64>(0))? as usize)
    }
    /// Where a document is: the categories, and its place in them.
    pub fn places(&self, origin: &str, doc: &str) -> Result<Vec<(String, String)>> {
        let db = self.db();
        let mut q = db.prepare_cached("SELECT cat, sort FROM row INDEXED BY row_doc WHERE view=? AND origin=? AND doc=? ORDER BY cat")?;
        let rows = q.query_map(params![self.n, origin, doc], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
    pub fn has_docs(&self, origin: &str) -> Result<bool> {
        let sql = "SELECT EXISTS (SELECT 1 FROM row WHERE view=? AND origin=?)";
        Ok(self.db().prepare_cached(sql)?.query_row(params![self.n, origin], |r| r.get(0))?)
    }
    /// The documents of an origin with the keys they are encrypted with.
    pub fn doc_keys(&self, origin: &str) -> Result<Vec<(String, Option<String>)>> {
        let db = self.db();
        let mut q = db.prepare_cached("SELECT DISTINCT doc, key_id FROM row INDEXED BY row_doc WHERE view=? AND origin=?")?;
        let rows = q.query_map(params![self.n, origin], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
