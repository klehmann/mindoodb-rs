//! The rows of a summary: a SQLite database in memory. It is a cache: whatever is wrong
//! with it, it can be built again.
use super::config::SummaryConfig;
use super::sql::{doc_key, path, Condition, SortColumn};
use crate::collate::Collation;
use crate::ids;
use crate::sort_key::value_key;
use anyhow::{Context, Result};
use rusqlite::types::ValueRef;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Raise it when the tables change: older files are thrown away.
const VERSION: u32 = 1;
const SCHEMA: &str = "
CREATE TABLE row (
  doc_id TEXT PRIMARY KEY NOT NULL, doc_key TEXT NOT NULL, place INTEGER NOT NULL, seq INTEGER NOT NULL,
  last_modified INTEGER NOT NULL, created_at INTEGER NOT NULL, key_id TEXT NOT NULL,
  fields TEXT NOT NULL, sort_keys TEXT NOT NULL) WITHOUT ROWID;
CREATE INDEX row_seq ON row(seq);
CREATE INDEX row_key ON row(key_id);
CREATE TABLE removed (seq INTEGER PRIMARY KEY, doc_id TEXT NOT NULL);
CREATE TABLE missing (doc_id TEXT PRIMARY KEY NOT NULL, key_id TEXT NOT NULL, why TEXT NOT NULL) WITHOUT ROWID;
CREATE INDEX missing_key ON missing(key_id);
CREATE TABLE redo (doc_id TEXT PRIMARY KEY NOT NULL) WITHOUT ROWID;
CREATE TABLE state (json TEXT NOT NULL);
";
/// The file has the pages as they are: also what was deleted, if it is not wiped.
const PRIVATE: &str = "PRAGMA secure_delete=ON";
/// So many removals are remembered.
const REMOVED: i64 = 5000;
const LOST: usize = 1000;

/// A document in a summary.
#[derive(Clone, Debug, PartialEq)]
pub struct SummaryEntry {
    pub doc_id: String,
    /// See `field_value` for how to read one.
    pub fields: Map<String, Value>,
    pub last_modified: i64,
    pub created_at: i64,
    pub key_id: String,
    /// Where in the feed its last change is.
    pub place: i64,
    /// Where in the changes of this summary.
    pub seq: i64,
}
/// What a document gives.
#[derive(Clone, Debug)]
pub(crate) enum Found {
    Row {
        fields: Map<String, Value>,
        last_modified: i64,
        created_at: i64,
        key_id: String,
    },
    /// Deleted, or not for this summary.
    Nothing,
    /// It is there, but it cannot be read here.
    Unreadable {
        key_id: String,
        why: String,
    },
}
/// Where a reader of a summary is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    pub generation: String,
    pub seq: i64,
}
#[derive(Clone, Debug, PartialEq)]
pub struct SummaryChanges {
    pub position: Position,
    /// As they are now.
    pub entries: Vec<SummaryEntry>,
    pub removed: Vec<String>,
}

/// Goes into the file with the rows.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct State {
    version: u32,
    pub epoch: String,
    /// The feed was read up to here.
    pub cursor: i64,
    /// The configuration of the rows.
    pub fingerprint: String,
    /// All documents have to be read again, from here on.
    pub backfill: Option<i64>,
    pub collation: String,
    pub indexes: Vec<Vec<String>>,
    pub position: Position,
    /// Removals before this are forgotten.
    horizon: i64,
    /// Numbers that were given out and then lost, because the program ended before the
    /// file was written: behind the first, up to the second.
    lost: Vec<(i64, i64)>,
}
pub(crate) struct Table {
    pub db: Connection,
    pub state: State,
    /// Of the store when the rows were compared with it. None: they have to be.
    pub removals: Option<u64>,
    pub keys: Option<String>,
    /// The next number must be far behind the last one in the file.
    loaded: bool,
    /// Changes the file does not have.
    pub unsaved: usize,
    collation: Collation,
}

/// Which rows, and in which order. Without an order they come as they lie.
#[derive(Clone, Debug, Default)]
pub struct Select {
    pub order: Option<String>,
    pub limit: Option<usize>,
    pub offset: usize,
}

const COLUMNS: &str = "doc_id, fields, last_modified, created_at, key_id, place, seq";
fn entry(r: &rusqlite::Row) -> rusqlite::Result<(SummaryEntry, String)> {
    let e = SummaryEntry {
        doc_id: r.get(0)?,
        fields: Map::new(),
        last_modified: r.get(2)?,
        created_at: r.get(3)?,
        key_id: r.get(4)?,
        place: r.get(5)?,
        seq: r.get(6)?,
    };
    Ok((e, r.get(1)?))
}

impl Table {
    pub fn new() -> Result<Self> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch(PRIVATE)?;
        let position = Position { generation: ids::uuid_v4(), seq: 0 };
        let state = State { version: VERSION, position, ..Default::default() };
        let collation = Collation::default();
        Ok(Self { db, state, removals: None, keys: None, loaded: false, unsaved: 0, collation })
    }
    #[cfg(not(target_family = "wasm"))]
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut db = Connection::open_in_memory()?;
        db.deserialize_read_exact(rusqlite::MAIN_DB, bytes, bytes.len(), false)?;
        let json: String = db.query_row("SELECT json FROM state", [], |r| r.get(0))?;
        let state: State = serde_json::from_str(&json)?;
        anyhow::ensure!(state.version == VERSION, "a summary of another version");
        db.execute_batch(PRIVATE)?;
        let collation = Collation::of(&state.collation);
        Ok(Self { db, state, removals: None, keys: None, loaded: true, unsaved: 0, collation })
    }
    #[cfg(not(target_family = "wasm"))]
    pub fn image(&mut self) -> Result<Vec<u8>> {
        self.db.execute("DELETE FROM state", [])?;
        self.db.execute("INSERT INTO state VALUES (?)", [serde_json::to_string(&self.state)?])?;
        Ok(self.db.serialize(rusqlite::MAIN_DB)?.to_vec())
    }
    /// Empty, and no reader knows where it is.
    pub fn reset(&mut self) -> Result<()> {
        let State { fingerprint, collation, indexes, .. } = std::mem::take(&mut self.state);
        self.db.execute_batch("DELETE FROM row; DELETE FROM removed; DELETE FROM missing; DELETE FROM redo;")?;
        let position = Position { generation: ids::uuid_v4(), seq: 0 };
        self.state = State { version: VERSION, fingerprint, collation, indexes, position, ..Default::default() };
        (self.removals, self.keys, self.loaded) = (None, None, false);
        self.unsaved += 1;
        Ok(())
    }

    fn next_seq(&mut self) -> i64 {
        let last = self.state.position.seq;
        if std::mem::take(&mut self.loaded) {
            // A run before may have given out numbers behind the one in the file.
            let gap = i64::from(u32::from_be_bytes(crate::crypto::random())) * 2;
            self.state.position.seq += gap;
            self.state.lost.push((last, last + gap));
            if self.state.lost.len() > LOST {
                let (_, end) = self.state.lost.remove(0);
                self.state.horizon = self.state.horizon.max(end);
            }
        }
        self.state.position.seq += 1;
        self.unsaved += 1;
        self.state.position.seq
    }
    pub fn len(&self) -> Result<usize> {
        self.count(&Condition::all(vec![]))
    }
    pub fn get(&self, id: &str) -> Result<Option<SummaryEntry>> {
        let mut q = self.db.prepare_cached(&format!("SELECT {COLUMNS} FROM row WHERE doc_id=?"))?;
        q.query_row([id], entry).optional()?.map(read).transpose()
    }
    pub fn remove(&mut self, id: &str) -> Result<()> {
        self.db.prepare_cached("DELETE FROM missing WHERE doc_id=?")?.execute([id])?;
        if self.db.prepare_cached("DELETE FROM row WHERE doc_id=?")?.execute([id])? == 0 {
            return Ok(());
        }
        let seq = self.next_seq();
        self.db.prepare_cached("INSERT INTO removed VALUES (?,?)")?.execute(params![seq, id])?;
        let old = "SELECT seq FROM removed ORDER BY seq DESC LIMIT 1 OFFSET ?";
        if let Some(old) = self.db.prepare_cached(old)?.query_row([REMOVED], |r| r.get(0)).optional()? {
            self.db.execute("DELETE FROM removed WHERE seq<=?", [old])?;
            self.state.horizon = self.state.horizon.max(old);
        }
        Ok(())
    }
    /// Returns whether it can be read now and could not before.
    pub fn set(&mut self, id: &str, place: i64, found: Found) -> Result<bool> {
        self.db.prepare_cached("DELETE FROM redo WHERE doc_id=?")?.execute([id])?;
        match found {
            Found::Nothing => self.remove(id).map(|()| false),
            Found::Unreadable { key_id, why } => {
                self.remove(id)?;
                self.unsaved += 1;
                self.db.prepare_cached("INSERT INTO missing VALUES (?,?,?)")?.execute([id, &key_id, &why])?;
                Ok(false)
            }
            Found::Row { fields, last_modified, created_at, key_id } => {
                let healed = self.db.prepare_cached("DELETE FROM missing WHERE doc_id=?")?.execute([id])? > 0;
                let old = self.get(id)?;
                // Another place alone tells that something changed which is not in the fields.
                let same =
                    |o: &SummaryEntry| o.fields == fields && o.last_modified == last_modified && o.key_id == key_id && o.place == place;
                if old.as_ref().is_some_and(same) {
                    return Ok(healed);
                }
                let seq = self.next_seq();
                let sort_keys = self.sort_keys(&fields);
                self.db.prepare_cached("DELETE FROM removed WHERE doc_id=?")?.execute([id])?;
                self.db.prepare_cached("INSERT OR REPLACE INTO row VALUES (?,?,?,?,?,?,?,?,?)")?.execute(params![
                    id,
                    doc_key(id, self.collation),
                    place,
                    seq,
                    last_modified,
                    created_at,
                    key_id,
                    serde_json::to_string(&fields)?,
                    sort_keys
                ])?;
                Ok(healed)
            }
        }
    }
    fn sort_keys(&self, fields: &Map<String, Value>) -> String {
        let mut names: Vec<&String> = self.state.indexes.iter().flatten().filter(|f| *f != "_lastModified").collect();
        names.sort();
        names.dedup();
        let keys: Map<String, Value> = names.into_iter().map(|f| (f.clone(), value_key(fields.get(f), self.collation).into())).collect();
        Value::Object(keys).to_string()
    }
    /// The indexes the configuration asks for, and the keys they sort by.
    pub fn index(&mut self, c: &SummaryConfig, collation: Collation) -> Result<()> {
        if self.state.indexes == c.indexes && self.state.collation == collation.name() {
            return Ok(());
        }
        let old: Vec<String> = self
            .db
            .prepare("SELECT name FROM sqlite_master WHERE type='index' AND name LIKE 'by\\_%' ESCAPE '\\'")?
            .query_map([], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let tx = self.db.unchecked_transaction()?;
        for name in old {
            tx.execute_batch(&format!("DROP INDEX {name}"))?;
        }
        (self.collation, self.state.collation) = (collation, collation.name().into());
        self.state.indexes.clone_from(&c.indexes);
        let mut keys: Vec<(String, String, String)> = vec![];
        {
            let mut q = tx.prepare("SELECT doc_id, fields FROM row")?;
            let mut rows = q.query([])?;
            while let Some(r) = rows.next()? {
                let (id, fields): (String, String) = (r.get(0)?, r.get(1)?);
                let sort_keys = self.sort_keys(&serde_json::from_str(&fields)?);
                keys.push((doc_key(&id, collation), sort_keys, id));
            }
        }
        for (key, sort_keys, id) in keys {
            tx.prepare_cached("UPDATE row SET doc_key=?, sort_keys=? WHERE doc_id=?")?.execute([key, sort_keys, id])?;
        }
        for (i, fields) in c.indexes.iter().enumerate() {
            let sorted: Vec<SortColumn> = fields.iter().filter_map(|f| SortColumn::of(f, false, c)).collect();
            let columns: String = sorted.iter().map(|s| format!("{}, ", s.column())).collect();
            tx.execute_batch(&format!("CREATE INDEX by_order{i} ON row({columns}doc_key, doc_id)"))?;
            if fields[0] != "_lastModified" {
                let value = |f: &String| match f.as_str() {
                    "_lastModified" => Ok("last_modified".to_string()),
                    f => Ok(format!("json_extract(fields,{})", path(f)?)),
                };
                let values = fields.iter().map(value).collect::<Result<Vec<_>>>()?.join(", ");
                tx.execute_batch(&format!("CREATE INDEX by_value{i} ON row({values})"))?;
            }
        }
        tx.commit()?;
        self.unsaved += 1;
        Ok(())
    }

    pub fn count(&self, c: &Condition) -> Result<usize> {
        let mut q = self.db.prepare_cached(&format!("SELECT count(*) FROM row WHERE {}", c.sql))?;
        Ok(q.query_row(params_from_iter(&c.params), |r| r.get::<_, i64>(0))? as usize)
    }
    /// Until `f` returns false.
    pub fn select(&self, c: &Condition, s: &Select, mut f: impl FnMut(SummaryEntry) -> Result<bool>) -> Result<()> {
        let order = s.order.as_ref().map(|o| format!(" ORDER BY {o}")).unwrap_or_default();
        let limit = s.limit.map_or(-1, |l| i64::try_from(l).unwrap_or(-1));
        let sql = format!("SELECT {COLUMNS} FROM row WHERE {}{order} LIMIT {limit} OFFSET {}", c.sql, s.offset);
        let mut q = self.db.prepare_cached(&sql)?;
        let mut rows = q.query(params_from_iter(&c.params))?;
        while let Some(r) = rows.next()? {
            if !f(read(entry(r)?)?)? {
                break;
            }
        }
        Ok(())
    }
    /// Only these columns, which are JSON or numbers. Null stands for none.
    pub fn values(&self, c: &Condition, columns: &[String], mut f: impl FnMut(&str, &[Value]) -> Result<()>) -> Result<()> {
        let list: String = columns.iter().map(|c| format!(", {c}")).collect();
        let mut q = self.db.prepare_cached(&format!("SELECT doc_id{list} FROM row WHERE {}", c.sql))?;
        let mut rows = q.query(params_from_iter(&c.params))?;
        let mut values = vec![];
        while let Some(r) = rows.next()? {
            values.clear();
            for i in 1..=columns.len() {
                values.push(match r.get_ref(i)? {
                    ValueRef::Text(t) => serde_json::from_slice(t)?,
                    ValueRef::Integer(n) => n.into(),
                    _ => Value::Null,
                });
            }
            f(r.get_ref(0)?.as_str()?, &values)?;
        }
        Ok(())
    }
    pub fn all(&self, c: &Condition, s: &Select) -> Result<Vec<SummaryEntry>> {
        let mut out = vec![];
        self.select(c, s, |e| {
            out.push(e);
            Ok(true)
        })?;
        Ok(out)
    }
    /// How SQLite finds the rows.
    pub fn plan(&self, c: &Condition, s: &Select) -> Result<Vec<String>> {
        let order = s.order.as_ref().map(|o| format!(" ORDER BY {o}")).unwrap_or_default();
        let mut q = self.db.prepare(&format!("EXPLAIN QUERY PLAN SELECT {COLUMNS} FROM row WHERE {}{order}", c.sql))?;
        let rows = q.query_map(params_from_iter(&c.params), |r| r.get("detail"))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// None if the reader has to start again.
    pub fn removed_since(&self, at: &Position) -> Result<Option<Vec<String>>> {
        let now = &self.state.position;
        let lost = || self.state.lost.iter().any(|(from, to)| at.seq > *from && at.seq <= *to);
        // Nothing was removed before the beginning.
        let forgotten = at.seq < self.state.horizon && at.seq > 0;
        if at.generation != now.generation || at.seq > now.seq || forgotten || lost() {
            return Ok(None);
        }
        let mut q = self.db.prepare_cached("SELECT doc_id FROM removed WHERE seq>? ORDER BY seq")?;
        let removed = q.query_map([at.seq], |r| r.get(0))?;
        Ok(Some(removed.collect::<Result<_, _>>()?))
    }
    pub fn changes_since(&self, at: &Position) -> Result<Option<SummaryChanges>> {
        let Some(removed) = self.removed_since(at)? else { return Ok(None) };
        let entries = self.all(&Condition::since(at.seq), &Select { order: Some("seq".into()), ..Default::default() })?;
        Ok(Some(SummaryChanges { position: self.state.position.clone(), entries, removed }))
    }
    pub fn strings(&self, sql: &str) -> Result<Vec<String>> {
        let mut q = self.db.prepare_cached(sql)?;
        let rows = q.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
}
fn read((mut e, fields): (SummaryEntry, String)) -> Result<SummaryEntry> {
    e.fields = serde_json::from_str(&fields).with_context(|| format!("the summary of {}", e.doc_id))?;
    Ok(e)
}
