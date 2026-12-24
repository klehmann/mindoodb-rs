//! Content-addressed store on SQLite. Same tables as `SqliteDriver.ts`
//! (component "store", schema 1), so both implementations can open the file.
use crate::bloom::{Bloom, BloomSummary};
use crate::entry::{Entry, EntryMeta};
use crate::plan::{plan, Plan};
use crate::schema::{self, Step};
use anyhow::Result;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};
use std::collections::{HashSet, VecDeque};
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
        schema::migrate(&db, "", "store", &[Step { breaking: false, run: |db| Ok(db.execute_batch(SCHEMA)?) }], None)?;
        let mut s = Self { db, epoch: String::new(), next_order: 1 };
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
        let mut q =
            self.db.prepare_cached("SELECT metadata_json FROM entries WHERE (receipt_order,id)>(?,?) ORDER BY receipt_order,id LIMIT ?")?;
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
    pub fn get_meta(&self, id: &str) -> Result<Option<EntryMeta>> {
        let json: Option<String> =
            self.db.prepare_cached("SELECT metadata_json FROM entries WHERE id=?")?.query_row([id], |r| r.get(0)).optional()?;
        Ok(json.map(|j| serde_json::from_str(&j)).transpose()?)
    }
    pub fn all_ids(&self) -> Result<Vec<String>> {
        let mut q = self.db.prepare_cached("SELECT id FROM entries ORDER BY receipt_order, id")?;
        let rows = q.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }
    pub fn doc_metas(&self, doc_id: &str) -> Result<Vec<EntryMeta>> {
        Ok(self.scan_filtered(None, usize::MAX, &ScanFilter { doc_id: Some(doc_id.into()), ..Default::default() })?.entries)
    }

    pub fn scan_filtered(&self, cursor: Option<&Cursor>, limit: usize, f: &ScanFilter) -> Result<Page> {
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
        let tx = self.db.transaction()?;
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
        Ok(())
    }

    /// Removes entries, and contents that no other entry uses.
    pub fn delete(&mut self, ids: &[String]) -> Result<usize> {
        let tx = self.db.transaction()?;
        let mut n = 0;
        for id in ids {
            let hash: Option<String> =
                tx.query_row("DELETE FROM entries WHERE id=? RETURNING content_hash", [id], |r| r.get(0)).optional()?;
            if let Some(h) = hash {
                tx.execute("UPDATE content SET ref_count=ref_count-1 WHERE content_hash=?", [&h])?;
                tx.execute("DELETE FROM content WHERE content_hash=? AND ref_count<=0", [&h])?;
                n += 1;
            }
        }
        tx.commit()?;
        Ok(n)
    }
    pub fn purge_doc(&mut self, doc_id: &str) -> Result<usize> {
        let ids: Vec<String> = self.doc_metas(doc_id)?.into_iter().map(|m| m.id).collect();
        self.delete(&ids)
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
            queue.extend(m.dependency_ids.into_iter().map(|d| (d, depth + 1, Some(id.clone()))));
        }
        out.reverse();
        Ok(out)
    }
}
