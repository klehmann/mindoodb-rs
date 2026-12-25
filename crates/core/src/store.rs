//! Content-addressed store on SQLite. Same tables as `SqliteDriver.ts`
//! (component "store", schema 1), so both implementations can open the file.
use crate::bloom::{Bloom, BloomSummary};
use crate::entry::{Entry, EntryMeta};
use crate::plan::{plan, Plan};
use crate::schema::{self, Step};
use crate::time::{TimeBasis, Until};
use crate::watch::Watcher;
use anyhow::{bail, ensure, Context, Result};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::hash::{BuildHasher, RandomState};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

/// Payloads from this size on are files in a store directory.
/// So many checked entries are remembered.
const GENUINE: usize = 1 << 20;
const BLOB_BYTES: usize = 64 * 1024;

pub struct Store {
    db: Connection,
    /// Where large payloads live, for a store that is a directory.
    blobs: Option<PathBuf>,
    pub epoch: String,
    next_order: i64,
    /// For the store of a draft: the live one behind it. Reading combines both, writing
    /// goes into this one.
    base: Option<SharedStore>,
    /// Takes nothing any more, and why.
    pub(crate) closed: Option<&'static str>,
    /// How often entries were deleted. Unlike new ones they leave no trace in the order.
    removals: u64,
    /// See `late.rs`: the place up to which it looked, and with which directory.
    pub(crate) settled: Option<(i64, u64)>,
    payloads_read: Cell<u64>,
    /// Told about every change; see `watch.rs`.
    watchers: Vec<Watcher>,
    /// Entries whose signature was checked, as hashes.
    genuine: RefCell<HashSet<u64>>,
    hasher: RandomState,
}
pub(crate) type SharedStore = Arc<Mutex<Store>>;

/// In a draft an order of arrival has two halves: entries of the live store keep
/// theirs, those of the draft are multiples of this. A place in the feed holds both.
const DRAFT: i64 = 1 << 40;
/// Whether an entry arrived after a place in the feed.
pub(crate) fn is_after(order: i64, place: i64) -> bool {
    if order >= DRAFT {
        order / DRAFT > place / DRAFT
    } else {
        order > place % DRAFT
    }
}
/// The place, moved back in front of an entry.
pub(crate) fn place_before(place: i64, order: i64) -> i64 {
    let (draft, live) = (place / DRAFT, place % DRAFT);
    if order >= DRAFT {
        draft.min(order / DRAFT - 1) * DRAFT + live
    } else {
        draft * DRAFT + live.min(order - 1)
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Cursor {
    pub receipt_order: i64,
    pub id: String,
}

/// Limits a scan; empty means everything.
#[derive(Clone, Default)]
pub struct ScanFilter {
    pub doc_id: Option<String>,
    pub entry_types: Vec<String>,
    /// Inclusive.
    pub created_from: Option<i64>,
    /// Exclusive.
    pub created_until: Option<i64>,
}

pub struct Page {
    pub entries: Vec<EntryMeta>,
    /// Behind the last entry; the cursor passed in when there was none.
    pub next: Option<Cursor>,
    pub more: bool,
}

#[derive(Debug, PartialEq)]
pub struct Stats {
    pub entries: i64,
    pub contents: i64,
    pub docs: i64,
}

/// A dependency that should be in the store is not. The message is part of the
/// protocol: after a network hop it is all that is left.
#[derive(Debug, PartialEq)]
pub struct MissingDependency {
    pub start: String,
    pub missing: String,
    pub referenced_by: Option<String>,
    pub depth: usize,
    pub resolved: usize,
}
impl std::fmt::Display for MissingDependency {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let Self { start, missing, referenced_by, depth, resolved } = self;
        match referenced_by {
            None => write!(f, "Missing dependency: start entry {missing} is not in the store"),
            Some(by) => write!(
                f,
                "Missing dependency: entry {missing} (referenced by {by}, {depth} hop(s) from {start}, {resolved} entries resolved before it) is not in the store"
            ),
        }
    }
}
impl std::error::Error for MissingDependency {}

pub fn is_missing_dependency(e: &anyhow::Error) -> bool {
    e.is::<MissingDependency>() || e.to_string().contains("Missing dependency:")
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS store_meta (key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS entries (
  id TEXT PRIMARY KEY NOT NULL, doc_id TEXT NOT NULL, entry_type TEXT NOT NULL, created_at INTEGER NOT NULL,
  content_hash TEXT NOT NULL, receipt_order INTEGER NOT NULL, metadata_json TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_entries_doc ON entries(doc_id);
CREATE INDEX IF NOT EXISTS idx_entries_scan ON entries(receipt_order, id);
CREATE INDEX IF NOT EXISTS idx_entries_type_created ON entries(entry_type, created_at);
CREATE TABLE IF NOT EXISTS content (content_hash TEXT PRIMARY KEY NOT NULL, bytes BLOB NOT NULL, ref_count INTEGER NOT NULL);
";

fn marks(n: usize) -> String {
    vec!["?"; n].join(",")
}

impl Store {
    /// Everything in one file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::init(Connection::open(path)?, None)
    }
    /// The layout of the server: `store.db`, large payloads in `blobs/ab/cd/<hash>`.
    pub fn open_dir(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        std::fs::create_dir_all(dir)?;
        // Tells the Node server that this directory is no store of single files. One
        // that is must be moved by the Node server; an empty database beside it would
        // hide its content, and be deleted by a later move.
        let marker = dir.join("store-backend.json");
        let marked = std::fs::read(&marker).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        if marked.is_none_or(|m| m["backend"] != "sqlite") {
            if dir.join("entries").exists() {
                bail!("{} is a store of single files; open it once with the Node server and store type \"sqlite\"", dir.display());
            }
            std::fs::write(&marker, "{\n  \"backend\": \"sqlite\"\n}")?;
        }
        let db = Connection::open(dir.join("store.db"))?;
        // Only takes effect before the first table exists.
        db.execute_batch("PRAGMA auto_vacuum=INCREMENTAL")?;
        Self::init(db, Some(dir.join("blobs")))
    }
    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(db: Connection, blobs: Option<PathBuf>) -> Result<Self> {
        // Fixed upper bounds: 2 MB page cache, no mmap.
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA cache_size=-2000; PRAGMA mmap_size=0;
             PRAGMA temp_store=FILE; PRAGMA journal_size_limit=4194304;",
        )?;
        schema::migrate(&db, "", "store", &[Step { breaking: false, run: |db| Ok(db.execute_batch(SCHEMA)?) }], None)?;
        if blobs.is_some() {
            db.execute_batch("CREATE TABLE IF NOT EXISTS content_external (content_hash TEXT PRIMARY KEY NOT NULL)")?;
        } else if db.prepare("SELECT 1 FROM sqlite_master WHERE name='content_external'")?.exists([])?
            && db.prepare("SELECT 1 FROM content_external")?.exists([])?
        {
            // Reading on would return large payloads as empty.
            bail!("this store keeps payloads in files, open its directory instead");
        }
        let mut s = Self {
            db,
            blobs,
            epoch: String::new(),
            next_order: 1,
            base: None,
            closed: None,
            removals: 0,
            watchers: vec![],
            settled: None,
            payloads_read: Cell::default(),
            genuine: Default::default(),
            hasher: Default::default(),
        };
        s.next_order = s.meta("nextReceiptOrder")?.and_then(|v| v.parse().ok()).unwrap_or(1);
        s.epoch = match s.meta("epoch")? {
            Some(e) => e,
            None => {
                let e = crate::ids::uuid_v4();
                s.set_meta("epoch", &e)?;
                e
            }
        };
        Ok(s)
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT value FROM store_meta WHERE key=?", [key], |r| r.get(0)).optional()?)
    }
    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.db
            .execute("INSERT INTO store_meta(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [key, value])?;
        Ok(())
    }

    pub fn delete_meta(&self, key: &str) -> Result<()> {
        self.db.execute("DELETE FROM store_meta WHERE key=?", [key])?;
        Ok(())
    }
    pub fn metas_starting(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let mut q = self.db.prepare("SELECT key, value FROM store_meta WHERE substr(key,1,?)=? ORDER BY key")?;
        let rows = q.query_map(params![prefix.chars().count() as i64, prefix], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// In a draft also of the live store.
    pub(crate) fn watch(&mut self, w: Watcher) {
        if let Some(mut b) = self.behind() {
            b.watchers.push(w.clone());
        }
        self.watchers.push(w);
    }
    /// After `put`, if it was us.
    pub(crate) fn wrote(&self, entries: &[Entry]) {
        let docs: std::collections::BTreeSet<&String> = entries.iter().map(|e| &e.meta.doc_id).collect();
        for w in &self.watchers {
            docs.iter().for_each(|d| w.wrote(d));
        }
    }
    fn changed(&mut self) {
        self.watchers.retain(Watcher::notify);
    }
    /// Writes new entries in one transaction and returns how many were new.
    pub fn put(&mut self, entries: &[Entry]) -> Result<usize> {
        if let Some(why) = self.closed {
            bail!(why);
        }
        let ids: Vec<String> = if self.base.is_some() { entries.iter().map(|e| e.meta.id.clone()).collect() } else { vec![] };
        let behind = self.behind().map(|b| b.present(&ids)).transpose()?.unwrap_or_default();
        let blobs = self.blobs.clone();
        let tx = write(&mut self.db)?;
        let mut order = self.next_order;
        let mut added = 0;
        {
            let mut known = tx.prepare_cached("SELECT 1 FROM entries WHERE id=?")?;
            let mut content = tx.prepare_cached(
                "INSERT INTO content(content_hash,bytes,ref_count) VALUES(?,?,1)
                 ON CONFLICT(content_hash) DO UPDATE SET ref_count=ref_count+1",
            )?;
            let mut insert = tx.prepare_cached(
                "INSERT INTO entries(id,doc_id,entry_type,created_at,content_hash,receipt_order,metadata_json) VALUES(?,?,?,?,?,?,?)",
            )?;
            for e in entries {
                if behind.contains(&e.meta.id) || known.exists([&e.meta.id])? {
                    continue;
                }
                let mut m = e.meta.clone();
                m.receipt_order = Some(order);
                match &blobs {
                    Some(root) if e.data.len() >= BLOB_BYTES => {
                        // The file first: a crash leaves an unused file, never a row without its payload.
                        if !tx.prepare_cached("SELECT 1 FROM content WHERE content_hash=?")?.exists([&m.content_hash])? {
                            write_blob(root, &m.content_hash, &e.data)?;
                        }
                        content.execute(params![m.content_hash, [0u8; 0]])?;
                        tx.execute("INSERT OR IGNORE INTO content_external VALUES(?)", [&m.content_hash])?;
                    }
                    _ => drop(content.execute(params![m.content_hash, e.data])?),
                }
                insert.execute(params![m.id, m.doc_id, m.entry_type, m.created_at, m.content_hash, order, serde_json::to_string(&m)?])?;
                order += 1;
                added += 1;
            }
            tx.execute(
                "INSERT INTO store_meta(key,value) VALUES('nextReceiptOrder',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [order.to_string()],
            )?;
        }
        tx.commit()?;
        self.next_order = order;
        if added > 0 {
            self.changed();
        }
        Ok(added)
    }

    /// Whether the author signed this. What arrives from others is checked before it is
    /// stored; this is for a file that somebody changed. Remembered, as checking takes
    /// longer than decrypting.
    pub(crate) fn is_genuine(&self, e: &Entry) -> bool {
        let is_genuine = self.knows_genuine(e) || e.verify().is_ok();
        if is_genuine {
            self.note_genuine(&e.meta);
        }
        is_genuine
    }
    fn print(&self, m: &EntryMeta) -> u64 {
        self.hasher.hash_one((&m.id, &m.content_hash, &m.signature, &m.metadata_signature, &m.created_by_public_key))
    }
    /// Whether it was checked before.
    pub(crate) fn knows_genuine(&self, e: &Entry) -> bool {
        self.genuine.borrow().contains(&self.print(&e.meta))
    }
    pub(crate) fn note_genuine(&self, m: &EntryMeta) {
        let mut known = self.genuine.borrow_mut();
        if known.len() >= GENUINE {
            known.clear();
        }
        known.insert(self.print(m));
    }
    /// How many contents were read since it was opened. The metadata does not count.
    pub fn payloads_read(&self) -> u64 {
        self.payloads_read.get()
    }
    fn entry(&self, json: &str, mut data: Vec<u8>) -> Result<Entry> {
        self.payloads_read.set(self.payloads_read.get() + 1);
        let meta: EntryMeta = serde_json::from_str(json)?;
        if let (true, Some(root)) = (data.is_empty(), &self.blobs) {
            if self.db.prepare_cached("SELECT 1 FROM content_external WHERE content_hash=?")?.exists([&meta.content_hash])? {
                data = std::fs::read(blob_path(root, &meta.content_hash)?).with_context(|| format!("payload file of {}", meta.id))?;
            }
        }
        Ok(Entry { meta, data })
    }

    pub fn missing(&self, ids: &[String]) -> Result<Vec<String>> {
        let present = self.present(ids)?;
        Ok(ids.iter().filter(|i| !present.contains(*i)).cloned().collect())
    }
    fn own_present(&self, ids: &[String]) -> Result<HashSet<String>> {
        let mut out = HashSet::new();
        for part in ids.chunks(500) {
            let mut q = self.db.prepare(&format!("SELECT id FROM entries WHERE id IN ({})", marks(part.len())))?;
            for id in q.query_map(params_from_iter(part), |r| r.get(0))? {
                out.insert(id?);
            }
        }
        Ok(out)
    }

    fn own_for_each(&self, ids: &[String], mut f: impl FnMut(Entry) -> Result<()>) -> Result<()> {
        let mut q = self.db.prepare_cached(
            "SELECT e.metadata_json, c.bytes FROM entries e JOIN content c ON c.content_hash=e.content_hash WHERE e.id=?",
        )?;
        for id in ids {
            let row = q.query_row([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))).optional()?;
            if let Some((json, data)) = row {
                f(self.entry(&json, data)?)?;
            }
        }
        Ok(())
    }

    /// Raw metadata JSON in receipt order after `cursor`.
    pub fn scan_json(&self, cursor: Option<&Cursor>, limit: usize) -> Result<Vec<String>> {
        let (order, id) = cursor.map_or((-1, ""), |c| (c.receipt_order, c.id.as_str()));
        let mut q =
            self.db.prepare_cached("SELECT metadata_json FROM entries WHERE (receipt_order,id)>(?,?) ORDER BY receipt_order,id LIMIT ?")?;
        let rows = q.query_map(params![order, id, limit as i64], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn own_doc_entries(&self, doc_id: &str) -> Result<Vec<Entry>> {
        let mut q = self.db.prepare_cached(
            "SELECT e.metadata_json, c.bytes FROM entries e JOIN content c ON c.content_hash=e.content_hash
             WHERE e.doc_id=? ORDER BY e.receipt_order, e.id",
        )?;
        let rows = q.query_map([doc_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        rows.map(|r| {
            let (json, data) = r?;
            self.entry(&json, data)
        })
        .collect()
    }

    fn own_replay_ids(&self, doc_id: &str) -> Result<Vec<String>> {
        let mut q = self.db.prepare_cached(
            "SELECT id FROM entries WHERE doc_id=? AND entry_type IN ('doc_create','doc_change','doc_delete','doc_undelete')",
        )?;
        let rows = q.query_map([doc_id], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
    fn own_has_doc(&self, doc_id: &str) -> Result<bool> {
        let mut q = self.db.prepare_cached(
            "SELECT 1 FROM entries WHERE doc_id=? AND entry_type IN ('doc_create','doc_change','doc_delete','doc_undelete','doc_snapshot')",
        )?;
        Ok(q.exists([doc_id])?)
    }
    fn own_doc_ids(&self, after: &str, limit: usize) -> Result<Vec<String>> {
        let mut q = self.db.prepare_cached("SELECT DISTINCT doc_id FROM entries WHERE doc_id>? ORDER BY doc_id LIMIT ?")?;
        let rows = q.query_map(params![after, limit as i64], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn own_changed_docs(&self, after: i64, until: Option<Until>) -> Result<Vec<(String, i64)>> {
        // See `EntryMeta::trusted_time`.
        let time = match until.map(|u| u.basis) {
            Some(TimeBasis::Trusted) => {
                "coalesce(json_extract(metadata_json, '$.receivedAt'),
                          iif(json_extract(metadata_json, '$.entryVersion') IS NULL, created_at, ?3))"
            }
            _ => "iif(?3 IS NULL, NULL, created_at)",
        };
        let mut q = self.db.prepare_cached(&format!(
            "SELECT doc_id, coalesce(max(CASE WHEN entry_type<>'doc_snapshot' THEN receipt_order END), max(receipt_order)) AS place
             FROM entries e WHERE receipt_order>?1 AND (?2 IS NULL OR {time}<?2)
               AND entry_type IN ('doc_create','doc_change','doc_delete','doc_undelete','doc_snapshot')
             GROUP BY doc_id
             HAVING max(entry_type<>'doc_snapshot') OR NOT EXISTS (SELECT 1 FROM entries r WHERE r.doc_id=e.doc_id
               AND r.entry_type IN ('doc_create','doc_change','doc_delete','doc_undelete'))
             ORDER BY place, doc_id",
        ))?;
        let rows = q.query_map(params![after, until.map(|u| u.before), crate::clock::now()], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
    /// How many changes a document has, without snapshots.
    pub(crate) fn count_changes(&self, doc_id: &str) -> Result<usize> {
        let mut q = self.db.prepare_cached(
            "SELECT count(*) FROM entries WHERE doc_id=? AND entry_type IN ('doc_create','doc_change','doc_delete','doc_undelete')",
        )?;
        Ok(q.query_row([doc_id], |r| r.get::<_, i64>(0))? as usize)
    }
    /// Where in the feed the last change of a document is.
    pub(crate) fn doc_place(&self, doc_id: &str) -> Result<Option<i64>> {
        let place = |s: &Store| -> Result<Option<i64>> {
            let mut q = s.db.prepare_cached(
                "SELECT coalesce(max(CASE WHEN entry_type<>'doc_snapshot' THEN receipt_order END), max(receipt_order)) FROM entries
                 WHERE doc_id=? AND entry_type IN ('doc_create','doc_change','doc_delete','doc_undelete','doc_snapshot')",
            )?;
            Ok(q.query_row([doc_id], |r| r.get(0))?)
        };
        let Some(b) = self.behind() else { return place(self) };
        let live = b.max_order();
        Ok(match place(self)? {
            Some(p) => Some(p * DRAFT + live),
            None => place(&b)?,
        })
    }
    pub fn count(&self) -> Result<i64> {
        if self.base.is_some() {
            return Ok(self.all_ids()?.len() as i64);
        }
        Ok(self.db.query_row("SELECT count(*) FROM entries", [], |r| r.get(0))?)
    }
    fn own_max_order(&self) -> i64 {
        self.next_order - 1
    }

    /// Metadata of a scan page plus the cursor behind it.
    pub fn scan(&self, cursor: Option<&Cursor>, limit: usize) -> Result<(Vec<EntryMeta>, Option<Cursor>)> {
        if self.base.is_some() {
            let mut page = self.scan_filtered(cursor, limit, &ScanFilter::default())?;
            while page.entries.is_empty() && page.more {
                page = self.scan_filtered(page.next.as_ref(), limit, &ScanFilter::default())?;
            }
            return Ok((page.entries, page.next));
        }
        let metas: Vec<EntryMeta> = self.scan_json(cursor, limit)?.iter().map(|j| serde_json::from_str(j)).collect::<Result<_, _>>()?;
        let next = metas.last().map(|m| Cursor { receipt_order: m.receipt_order.unwrap_or(0), id: m.id.clone() });
        Ok((metas, next))
    }

    pub fn get(&self, ids: &[String]) -> Result<Vec<Entry>> {
        let mut out = vec![];
        self.for_each(ids, |e| {
            out.push(e);
            Ok(())
        })?;
        Ok(out)
    }
    fn own_get_meta(&self, id: &str) -> Result<Option<EntryMeta>> {
        let json: Option<String> =
            self.db.prepare_cached("SELECT metadata_json FROM entries WHERE id=?")?.query_row([id], |r| r.get(0)).optional()?;
        Ok(json.map(|j| serde_json::from_str(&j)).transpose()?)
    }
    fn own_all_ids(&self) -> Result<Vec<String>> {
        let mut q = self.db.prepare_cached("SELECT id FROM entries ORDER BY receipt_order, id")?;
        let rows = q.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn own_scan_filtered(&self, cursor: Option<&Cursor>, limit: usize, f: &ScanFilter) -> Result<Page> {
        let mut sql = "SELECT metadata_json FROM entries WHERE (receipt_order,id)>(?,?)".to_string();
        let mut args: Vec<rusqlite::types::Value> = match cursor {
            Some(c) => vec![c.receipt_order.into(), c.id.clone().into()],
            None => vec![(-1).into(), String::new().into()],
        };
        let conditions = [
            (" AND doc_id=?", f.doc_id.clone().map(Into::into)),
            (" AND created_at>=?", f.created_from.map(Into::into)),
            (" AND created_at<?", f.created_until.map(Into::into)),
        ];
        for (condition, value) in conditions {
            if let Some(v) = value {
                sql += condition;
                args.push(v);
            }
        }
        if !f.entry_types.is_empty() {
            sql += &format!(" AND entry_type IN ({})", marks(f.entry_types.len()));
            args.extend(f.entry_types.iter().cloned().map(Into::into));
        }
        // One more than asked for tells whether there are further entries.
        let limit = limit.min(i64::MAX as usize - 1);
        sql += " ORDER BY receipt_order,id LIMIT ?";
        args.push((limit as i64 + 1).into());
        let mut q = self.db.prepare_cached(&sql)?;
        let rows = q.query_map(params_from_iter(args), |r| r.get::<_, String>(0))?;
        let mut entries: Vec<EntryMeta> = rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect::<Result<_>>()?;
        let more = entries.len() > limit;
        entries.truncate(limit);
        let next = match entries.last() {
            Some(m) => Some(Cursor { receipt_order: m.receipt_order.unwrap_or(0), id: m.id.clone() }),
            None => cursor.cloned(),
        };
        Ok(Page { entries, next, more })
    }

    /// Adds receipts that a server returned. A changed entry gets a new receipt
    /// order, so that scans from an older cursor see it again.
    pub fn apply_receipts(&mut self, receipts: &[EntryMeta]) -> Result<()> {
        let mut order = self.next_order;
        let tx = write(&mut self.db)?;
        for r in receipts.iter().filter(|r| r.received_at.is_some()) {
            let json: Option<String> = tx.query_row("SELECT metadata_json FROM entries WHERE id=?", [&r.id], |x| x.get(0)).optional()?;
            let Some(json) = json else { continue };
            let mut m: EntryMeta = serde_json::from_str(&json)?;
            if m.received_at == r.received_at && m.received_by_public_key == r.received_by_public_key {
                continue;
            }
            m.received_at = r.received_at;
            m.received_by_public_key.clone_from(&r.received_by_public_key);
            m.received_date_signature.clone_from(&r.received_date_signature);
            match r.extra.get("receiptScheme") {
                Some(s) => m.extra.insert("receiptScheme".into(), s.clone()),
                None => m.extra.remove("receiptScheme"),
            };
            m.receipt_order = Some(order);
            tx.execute("UPDATE entries SET metadata_json=?, receipt_order=? WHERE id=?", params![serde_json::to_string(&m)?, order, m.id])?;
            order += 1;
        }
        tx.execute("UPDATE store_meta SET value=? WHERE key='nextReceiptOrder'", [order.to_string()])?;
        tx.commit()?;
        self.next_order = order;
        self.changed();
        Ok(())
    }

    /// Puts entries at the end of the order of arrival.
    pub(crate) fn arrive_again(&mut self, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let mut order = self.next_order;
        let metas: Vec<EntryMeta> = ids.iter().map(|id| self.own_get_meta(id)).collect::<Result<Vec<_>>>()?.into_iter().flatten().collect();
        let tx = write(&mut self.db)?;
        for mut m in metas {
            m.receipt_order = Some(order);
            tx.execute("UPDATE entries SET metadata_json=?, receipt_order=? WHERE id=?", params![serde_json::to_string(&m)?, order, m.id])?;
            order += 1;
        }
        tx.execute("UPDATE store_meta SET value=? WHERE key='nextReceiptOrder'", [order.to_string()])?;
        tx.commit()?;
        self.next_order = order;
        self.changed();
        Ok(())
    }

    /// Removes entries, and contents that no other entry uses.
    pub fn delete(&mut self, ids: &[String]) -> Result<usize> {
        self.removals += 1;
        self.changed();
        let tx = write(&mut self.db)?;
        let mut n = 0;
        let mut files = vec![];
        for id in ids {
            let hash: Option<String> =
                tx.query_row("DELETE FROM entries WHERE id=? RETURNING content_hash", [id], |r| r.get(0)).optional()?;
            if let Some(h) = hash {
                tx.execute("UPDATE content SET ref_count=ref_count-1 WHERE content_hash=?", [&h])?;
                let gone = tx.execute("DELETE FROM content WHERE content_hash=? AND ref_count<=0", [&h])? > 0;
                if gone && self.blobs.is_some() && tx.execute("DELETE FROM content_external WHERE content_hash=?", [&h])? > 0 {
                    files.push(h);
                }
                n += 1;
            }
        }
        tx.commit()?;
        if let Some(root) = &self.blobs {
            for h in files {
                match std::fs::remove_file(blob_path(root, &h)?) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {}
                }
            }
        }
        Ok(n)
    }
    pub fn purge_doc(&mut self, doc_id: &str) -> Result<usize> {
        let ids: Vec<String> = self.own_metas(Some(doc_id))?.into_iter().map(|m| m.id).collect();
        self.delete(&ids)
    }

    // ---- a draft's store and the live one behind it

    /// Shows `base` behind its own entries from now on.
    pub(crate) fn set_base(&mut self, base: SharedStore) {
        self.base = Some(base);
    }
    pub(crate) fn is_draft(&self) -> bool {
        self.base.is_some()
    }
    // A draft's store is locked before the live one, never the other way around.
    fn behind(&self) -> Option<MutexGuard<'_, Store>> {
        self.base.as_ref().map(|b| b.lock().unwrap())
    }
    /// In a draft only its own entries.
    pub(crate) fn own_scan(&self, cursor: Option<&Cursor>, limit: usize) -> Result<Page> {
        self.own_scan_filtered(cursor, limit, &ScanFilter::default())
    }
    /// The entries that are only in the draft.
    pub(crate) fn own_metas(&self, doc_id: Option<&str>) -> Result<Vec<EntryMeta>> {
        Ok(self.own_scan_filtered(None, usize::MAX, &ScanFilter { doc_id: doc_id.map(String::from), ..Default::default() })?.entries)
    }
    pub(crate) fn own_entries(&self, ids: &[String]) -> Result<Vec<Entry>> {
        let mut out = vec![];
        self.own_for_each(ids, |e| {
            out.push(e);
            Ok(())
        })?;
        Ok(out)
    }

    // An entry that is in both, because a commit stopped halfway, counts as live.
    pub fn present(&self, ids: &[String]) -> Result<HashSet<String>> {
        let mut out = self.own_present(ids)?;
        if let Some(b) = self.behind() {
            out.extend(b.present(ids)?);
        }
        Ok(out)
    }
    /// Calls `f` for each found entry, one at a time, so that a large batch
    /// never sits in memory as a whole.
    pub fn for_each(&self, ids: &[String], mut f: impl FnMut(Entry) -> Result<()>) -> Result<()> {
        let Some(b) = self.behind() else { return self.own_for_each(ids, f) };
        for id in ids.chunks(1) {
            let live = b.own_entries(id)?;
            let found = if live.is_empty() { self.own_entries(id)? } else { live };
            found.into_iter().try_for_each(&mut f)?;
        }
        Ok(())
    }
    /// The first of these entries until they are about so many bytes, and how many ids that
    /// took.
    pub(crate) fn portion(&self, ids: &[String], bytes: usize) -> Result<(usize, Vec<Entry>)> {
        let (mut out, mut size) = (vec![], 0);
        for (i, id) in ids.iter().enumerate() {
            self.for_each(std::slice::from_ref(id), |e| {
                size += e.data.len();
                out.push(e);
                Ok(())
            })?;
            if size >= bytes {
                return Ok((i + 1, out));
            }
        }
        Ok((ids.len(), out))
    }
    pub fn get_meta(&self, id: &str) -> Result<Option<EntryMeta>> {
        match self.behind().map(|b| b.get_meta(id)).transpose()?.flatten() {
            Some(m) => Ok(Some(m)),
            None => self.own_get_meta(id),
        }
    }
    pub fn doc_entries(&self, doc_id: &str) -> Result<Vec<Entry>> {
        let Some(b) = self.behind() else { return self.own_doc_entries(doc_id) };
        let mut out = b.doc_entries(doc_id)?;
        let known: HashSet<String> = out.iter().map(|e| e.meta.id.clone()).collect();
        out.extend(self.own_doc_entries(doc_id)?.into_iter().filter(|e| !known.contains(&e.meta.id)));
        Ok(out)
    }
    /// The entries that make up the document.
    pub fn replay_ids(&self, doc_id: &str) -> Result<Vec<String>> {
        self.both(|s| s.own_replay_ids(doc_id))
    }
    pub fn all_ids(&self) -> Result<Vec<String>> {
        self.both(Self::own_all_ids)
    }
    fn both(&self, ids: impl Fn(&Store) -> Result<Vec<String>>) -> Result<Vec<String>> {
        let Some(b) = self.behind() else { return ids(self) };
        let mut out = ids(&b)?;
        let known: HashSet<String> = out.iter().cloned().collect();
        out.extend(ids(self)?.into_iter().filter(|id| !known.contains(id)));
        Ok(out)
    }
    /// Whether there is a state of the document, be it only a snapshot.
    pub fn has_doc(&self, doc_id: &str) -> Result<bool> {
        Ok(self.own_has_doc(doc_id)? || self.behind().map(|b| b.has_doc(doc_id)).transpose()?.unwrap_or(false))
    }
    pub fn doc_ids(&self, after: &str, limit: usize) -> Result<Vec<String>> {
        let own = self.own_doc_ids(after, limit)?;
        let Some(b) = self.behind() else { return Ok(own) };
        let all: BTreeSet<String> = own.into_iter().chain(b.doc_ids(after, limit)?).collect();
        Ok(all.into_iter().take(limit).collect())
    }
    pub fn doc_metas(&self, doc_id: &str) -> Result<Vec<EntryMeta>> {
        Ok(self.scan_filtered(None, usize::MAX, &ScanFilter { doc_id: Some(doc_id.into()), ..Default::default() })?.entries)
    }
    /// Who created a document and when, as far as its first entry is here.
    pub fn creator(&self, doc_id: &str) -> Result<Option<(String, i64)>> {
        let f = ScanFilter { doc_id: Some(doc_id.into()), entry_types: vec!["doc_create".into()], ..Default::default() };
        let first = self.scan_filtered(None, 1, &f)?.entries.pop();
        Ok(first.map(|m| (m.created_by_public_key, m.received_at.unwrap_or(m.created_at))))
    }
    pub(crate) fn removals(&self) -> u64 {
        self.removals + self.behind().map_or(0, |b| b.removals())
    }
    /// The place of the last entry.
    pub fn max_order(&self) -> i64 {
        self.behind().map_or(self.own_max_order(), |b| self.own_max_order() * DRAFT + b.max_order())
    }
    /// The documents with entries behind a place in the order of arrival, each with the
    /// place of its last change. A snapshot changes nothing, unless it is all there is.
    pub fn changed_docs(&self, after: i64, until: Option<Until>) -> Result<Vec<(String, i64)>> {
        let Some(b) = self.behind() else { return self.own_changed_docs(after, until) };
        let (draft, live) = (after / DRAFT, after % DRAFT);
        let own = self.own_changed_docs(draft, until)?;
        let changed: HashSet<&String> = own.iter().map(|(id, _)| id).collect();
        let mut out = b.changed_docs(live, until)?;
        out.retain(|(id, _)| !changed.contains(id));
        out.iter_mut().for_each(|(_, place)| *place += draft * DRAFT);
        let live = b.max_order();
        out.extend(own.into_iter().map(|(id, place)| (id, place * DRAFT + live)));
        Ok(out)
    }
    /// The live entries, then those of the draft. The cursor is a place in both, so that
    /// a later scan finds what has arrived in either.
    pub fn scan_filtered(&self, cursor: Option<&Cursor>, limit: usize, f: &ScanFilter) -> Result<Page> {
        let Some(b) = self.behind() else { return self.own_scan_filtered(cursor, limit, f) };
        // Every entry has an order of its own, so its id does not matter.
        let at = |order| Some(Cursor { receipt_order: order, id: "\u{7f}".into() });
        let place = cursor.map_or(0, |c| c.receipt_order);
        let (mut draft, mut live) = (place / DRAFT, place % DRAFT);
        let mut page = b.scan_filtered(at(live).as_ref(), limit, f)?;
        if let Some(c) = page.next.take().filter(|_| !page.entries.is_empty()) {
            live = c.receipt_order;
        }
        if !page.more {
            let own = self.own_scan_filtered(at(draft).as_ref(), limit - page.entries.len(), f)?;
            page.more = own.more;
            if let Some(c) = own.next.filter(|_| !own.entries.is_empty()) {
                draft = c.receipt_order;
            }
            let ids: Vec<String> = own.entries.iter().map(|m| m.id.clone()).collect();
            let known = b.present(&ids)?;
            for mut m in own.entries.into_iter().filter(|m| !known.contains(&m.id)) {
                m.receipt_order = m.receipt_order.map(|o| o * DRAFT);
                page.entries.push(m);
            }
        }
        let next = draft * DRAFT + live;
        page.next = if next == place { cursor.cloned() } else { at(next) };
        Ok(page)
    }

    pub fn stats(&self) -> Result<Stats> {
        let sql = "SELECT (SELECT count(*) FROM entries), (SELECT count(*) FROM content), (SELECT count(DISTINCT doc_id) FROM entries)";
        Ok(self.db.query_row(sql, [], |r| Ok(Stats { entries: r.get(0)?, contents: r.get(1)?, docs: r.get(2)? }))?)
    }

    pub fn bloom(&self) -> Result<BloomSummary> {
        let mut b = Bloom::new(self.count()? as u64);
        let mut q = self.db.prepare("SELECT id FROM entries")?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            b.insert(r.get_ref(0)?.as_str()?);
        }
        Ok(b.into_summary())
    }

    pub fn plan(&self, doc_id: &str) -> Result<Plan> {
        Ok(plan(doc_id, &self.doc_metas(doc_id)?))
    }

    /// `start` and all it builds on, oldest first. Stops behind an entry of type
    /// `stop_at` and `max_depth` hops away; a gap before that is an error
    /// ([`MissingDependency`]).
    pub fn resolve(&self, start: &str, stop_at: Option<&str>, max_depth: Option<usize>) -> Result<Vec<String>> {
        let mut out: Vec<String> = vec![];
        let mut seen = HashSet::new();
        let mut queue = VecDeque::from([(start.to_string(), 0, None::<String>)]);
        while let Some((id, depth, from)) = queue.pop_front() {
            if !seen.insert(id.clone()) || max_depth.is_some_and(|m| depth > m) {
                continue;
            }
            let Some(m) = self.get_meta(&id)? else {
                return Err(MissingDependency { start: start.into(), missing: id, referenced_by: from, depth, resolved: out.len() }.into());
            };
            out.push(id.clone());
            if stop_at == Some(m.entry_type.as_str()) && id != start {
                continue;
            }
            // Older versions appended to an empty attachment like this.
            let before = m.dependency_ids.into_iter().filter(|d| !d.is_empty());
            queue.extend(before.map(|d| (d, depth + 1, Some(id.clone()))));
        }
        out.reverse();
        Ok(out)
    }

    /// Deletes everything. The new epoch tells peers that their cursors are void.
    pub fn clear(&mut self) -> Result<()> {
        self.removals += 1;
        self.changed();
        self.settled = None;
        let epoch = crate::ids::uuid_v4();
        let tx = write(&mut self.db)?;
        tx.execute_batch("DELETE FROM entries; DELETE FROM content; DELETE FROM store_meta;")?;
        if self.blobs.is_some() {
            tx.execute("DELETE FROM content_external", [])?;
        }
        tx.execute("INSERT INTO store_meta VALUES('epoch',?),('nextReceiptOrder','1')", [&epoch])?;
        tx.commit()?;
        (self.epoch, self.next_order) = (epoch, 1);
        match self.blobs.as_ref().map(std::fs::remove_dir_all) {
            Some(Err(e)) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Copies all entries of `source` behind `from`, in its receipt order.
    /// `progress` gets the position after each batch; pass the last one as `from`
    /// to go on after an interruption. Returns the number of entries copied.
    pub fn copy_from(
        &mut self,
        source: &Store,
        from: Option<Cursor>,
        batch: usize,
        mut progress: impl FnMut(&Cursor) -> Result<()>,
    ) -> Result<usize> {
        let (mut cursor, mut copied) = (from, 0);
        loop {
            let page = source.scan_filtered(cursor.as_ref(), batch.max(1), &ScanFilter::default())?;
            let ids: Vec<String> = page.entries.into_iter().map(|m| m.id).collect();
            let entries = source.get(&ids)?;
            ensure!(entries.len() == ids.len(), "source store lacks payloads of {} entries", ids.len() - entries.len());
            self.put(&entries)?;
            copied += entries.len();
            match page.next {
                Some(c) if !ids.is_empty() => progress(cursor.insert(c))?,
                _ => {}
            }
            if !page.more {
                return Ok(copied);
            }
        }
    }
}

/// What a purge removed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Purged {
    pub entries: usize,
    pub chunks: usize,
    /// Of files that another document uses.
    pub chunks_kept: usize,
}

/// Removes a document's history from both stores of its database. Attachments that
/// another document still uses stay.
pub fn purge(docs: &mut Store, attachments: &mut Store, doc_id: &str) -> Result<Purged> {
    let own: HashMap<String, EntryMeta> = attachments.doc_metas(doc_id)?.into_iter().map(|m| (m.id.clone(), m)).collect();
    let (mut kept, mut open) = (HashSet::new(), vec![]);
    let mut cursor = None;
    while !own.is_empty() {
        let (metas, next) = docs.scan(cursor.as_ref(), 1000)?;
        let Some(next) = next else { break };
        cursor = Some(next);
        let others = metas.iter().filter(|m| m.doc_id != doc_id);
        open.extend(others.flat_map(|m| m.attachment_refs.iter().flatten()).map(|r| r.last_chunk_id.clone()));
    }
    while let Some(id) = open.pop() {
        if let Some(chunk) = own.get(&id).filter(|_| !kept.contains(&id)) {
            open.extend(chunk.dependency_ids.iter().cloned());
            kept.insert(id);
        }
    }
    let gone: Vec<String> = own.into_keys().filter(|id| !kept.contains(id)).collect();
    let chunks = attachments.delete(&gone)?;
    Ok(Purged { entries: docs.purge_doc(doc_id)?, chunks, chunks_kept: kept.len() })
}

/// A transaction that takes the write lock at once. Otherwise SQLite takes it at the
/// first change, and then fails instead of waiting when someone else has it. Even a
/// program that only reads the file has it for a moment now and then.
fn write(db: &mut Connection) -> rusqlite::Result<rusqlite::Transaction<'_>> {
    db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
}

fn blob_path(root: &Path, hash: &str) -> Result<PathBuf> {
    // Hashes come from other machines and must not become arbitrary paths.
    ensure!(hash.len() >= 4 && hash.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'), "invalid content hash");
    Ok(root.join(&hash[..2]).join(&hash[2..4]).join(hash))
}

/// Durable before the row that names it is committed.
fn write_blob(root: &Path, hash: &str, data: &[u8]) -> Result<()> {
    use std::io::Write;
    let path = blob_path(root, hash)?;
    let dir = path.parent().expect("blob path has a directory");
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{hash}.tmp-{}", crate::ids::uuid_v4()));
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    std::fs::rename(&tmp, &path)?;
    // Not every platform can sync a directory; the rename stays atomic.
    let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    Ok(())
}
