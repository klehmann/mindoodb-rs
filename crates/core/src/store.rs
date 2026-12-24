//! Content-addressed store on SQLite. Same tables as `SqliteDriver.ts`
//! (component "store", schema 1), so both implementations can open the file.
use crate::entry::{Entry, EntryMeta};
use anyhow::{bail, Result};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use std::collections::HashSet;
use std::path::Path;

pub struct Store {
    db: Connection,
    pub epoch: String,
    next_order: i64,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Cursor {
    pub receipt_order: i64,
    pub id: String,
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS mindoodb_schema (component TEXT PRIMARY KEY NOT NULL, version INTEGER NOT NULL, min_reader INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS store_meta (key TEXT PRIMARY KEY NOT NULL, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS entries (
  id TEXT PRIMARY KEY NOT NULL, doc_id TEXT NOT NULL, entry_type TEXT NOT NULL, created_at INTEGER NOT NULL,
  content_hash TEXT NOT NULL, receipt_order INTEGER NOT NULL, metadata_json TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS idx_entries_doc ON entries(doc_id);
CREATE INDEX IF NOT EXISTS idx_entries_scan ON entries(receipt_order, id);
CREATE INDEX IF NOT EXISTS idx_entries_type_created ON entries(entry_type, created_at);
CREATE TABLE IF NOT EXISTS content (content_hash TEXT PRIMARY KEY NOT NULL, bytes BLOB NOT NULL, ref_count INTEGER NOT NULL);
INSERT OR IGNORE INTO mindoodb_schema VALUES ('store', 1, 1);
";

fn marks(n: usize) -> String {
    vec!["?"; n].join(",")
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }
    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(db: Connection) -> Result<Self> {
        // Fixed upper bounds: 2 MB page cache, no mmap.
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA cache_size=-2000; PRAGMA mmap_size=0;
             PRAGMA temp_store=FILE; PRAGMA journal_size_limit=4194304;",
        )?;
        db.execute_batch(SCHEMA)?;
        let min_reader: i64 = db.query_row("SELECT min_reader FROM mindoodb_schema WHERE component='store'", [], |r| r.get(0))?;
        if min_reader > 1 {
            bail!("store file needs schema {min_reader}, this code knows 1");
        }
        let mut s = Self { db, epoch: String::new(), next_order: 1 };
        s.next_order = s.meta("nextReceiptOrder")?.and_then(|v| v.parse().ok()).unwrap_or(1);
        s.epoch = match s.meta("epoch")? {
            Some(e) => e,
            None => {
                let mut b = crate::crypto::random::<16>();
                b[6] = (b[6] & 0x0f) | 0x40;
                b[8] = (b[8] & 0x3f) | 0x80;
                let h = crate::crypto::hex(&b);
                let e = format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]);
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
        self.db.execute(
            "INSERT INTO store_meta(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            [key, value],
        )?;
        Ok(())
    }

    /// Writes new entries in one transaction and returns how many were new.
    pub fn put(&mut self, entries: &[Entry]) -> Result<usize> {
        let tx = self.db.transaction()?;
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
                if known.exists([&e.meta.id])? {
                    continue;
                }
                let mut m = e.meta.clone();
                m.receipt_order = Some(order);
                content.execute(params![m.content_hash, e.data])?;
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
        Ok(added)
    }

    pub fn missing(&self, ids: &[String]) -> Result<Vec<String>> {
        let present = self.present(ids)?;
        Ok(ids.iter().filter(|i| !present.contains(*i)).cloned().collect())
    }
    pub fn present(&self, ids: &[String]) -> Result<HashSet<String>> {
        let mut out = HashSet::new();
        for part in ids.chunks(500) {
            let mut q = self.db.prepare(&format!("SELECT id FROM entries WHERE id IN ({})", marks(part.len())))?;
            for id in q.query_map(params_from_iter(part), |r| r.get(0))? {
                out.insert(id?);
            }
        }
        Ok(out)
    }

    /// Calls `f` for each found entry, one at a time, so that a large batch
    /// never sits in memory as a whole.
    pub fn for_each(&self, ids: &[String], mut f: impl FnMut(Entry) -> Result<()>) -> Result<()> {
        let mut q = self.db.prepare_cached(
            "SELECT e.metadata_json, c.bytes FROM entries e JOIN content c ON c.content_hash=e.content_hash WHERE e.id=?",
        )?;
        for id in ids {
            let row = q.query_row([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))).optional()?;
            if let Some((json, data)) = row {
                f(Entry { meta: serde_json::from_str(&json)?, data })?;
            }
        }
        Ok(())
    }

    /// Raw metadata JSON in receipt order after `cursor`.
    pub fn scan_json(&self, cursor: Option<&Cursor>, limit: usize) -> Result<Vec<String>> {
        let (order, id) = cursor.map_or((-1, ""), |c| (c.receipt_order, c.id.as_str()));
        let mut q = self.db.prepare_cached(
            "SELECT metadata_json FROM entries WHERE (receipt_order,id)>(?,?) ORDER BY receipt_order,id LIMIT ?",
        )?;
        let rows = q.query_map(params![order, id, limit as i64], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn doc_entries(&self, doc_id: &str) -> Result<Vec<Entry>> {
        let mut q = self.db.prepare_cached(
            "SELECT e.metadata_json, c.bytes FROM entries e JOIN content c ON c.content_hash=e.content_hash
             WHERE e.doc_id=? ORDER BY e.receipt_order, e.id",
        )?;
        let rows = q.query_map([doc_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)))?;
        rows.map(|r| {
            let (json, data) = r?;
            Ok(Entry { meta: serde_json::from_str(&json)?, data })
        })
        .collect()
    }

    pub fn doc_ids(&self, after: &str, limit: usize) -> Result<Vec<String>> {
        let mut q = self.db.prepare_cached("SELECT DISTINCT doc_id FROM entries WHERE doc_id>? ORDER BY doc_id LIMIT ?")?;
        let rows = q.query_map(params![after, limit as i64], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn count(&self) -> Result<i64> {
        Ok(self.db.query_row("SELECT count(*) FROM entries", [], |r| r.get(0))?)
    }
    pub fn max_order(&self) -> i64 {
        self.next_order - 1
    }

    /// Metadata of a scan page plus the cursor behind it.
    pub fn scan(&self, cursor: Option<&Cursor>, limit: usize) -> Result<(Vec<EntryMeta>, Option<Cursor>)> {
        let metas: Vec<EntryMeta> =
            self.scan_json(cursor, limit)?.iter().map(|j| serde_json::from_str(j)).collect::<Result<_, _>>()?;
        let next = metas.last().map(|m| Cursor { receipt_order: m.receipt_order.unwrap_or(0), id: m.id.clone() });
        Ok((metas, next))
    }
}
