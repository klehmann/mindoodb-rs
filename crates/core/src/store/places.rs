use super::{Backend, Cursor, MemoryBackend, ScanFilter, SqliteBackend};
use crate::sqlite::Key;
use crate::tenant::Kind;
use anyhow::{ensure, Result};
use std::collections::BTreeSet;
use std::path::PathBuf;

/// Where a tenant has its stores. The counterpart of `ContentAddressedStoreFactory` in
/// TypeScript. Someone who writes a [`Backend`] gives one of these to
/// [`Tenant::with_stores`](crate::Tenant::with_stores).
pub trait Stores: Send + Sync {
    /// Opens the store or makes it. Called once for each as long as it stays open.
    fn open(&self, db_id: &str, kind: Kind) -> Result<Box<dyn Backend>>;
    /// Whether it was made already.
    fn has(&self, db_id: &str, kind: Kind) -> bool;
    /// The databases with at least one store.
    fn db_ids(&self) -> Result<BTreeSet<String>>;
    /// Deletes both stores of a database, which are closed.
    fn remove(&self, db_id: &str) -> Result<()>;
    /// Whether anything is left after closing a store.
    fn are_durable(&self) -> bool;
}

/// A directory for each database, as on a server: `<db>/docs` and `<db>/attachments`.
pub struct SqliteStores {
    dir: PathBuf,
    key: Option<Key>,
}
impl SqliteStores {
    /// Payloads are encrypted in any case, but others can read which entries there are, of
    /// whom and from when. The Node server can use the same directory.
    pub fn plain(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into(), key: None }
    }
    /// Everything is encrypted. Large payloads are files of their own, named by their hash.
    pub fn encrypted(dir: impl Into<PathBuf>, key: Key) -> Self {
        Self { dir: dir.into(), key: Some(key) }
    }
}
impl Stores for SqliteStores {
    fn open(&self, db_id: &str, kind: Kind) -> Result<Box<dyn Backend>> {
        Ok(Box::new(SqliteBackend::open_dir(self.dir.join(db_id).join(kind.name()), self.key.as_ref())?))
    }
    fn has(&self, db_id: &str, kind: Kind) -> bool {
        self.dir.join(db_id).join(kind.name()).is_dir()
    }
    fn db_ids(&self) -> Result<BTreeSet<String>> {
        let mut all = BTreeSet::new();
        if self.dir.exists() {
            for e in std::fs::read_dir(&self.dir)? {
                let name = e?.file_name().into_string().ok();
                all.extend(name.filter(|n| [Kind::Docs, Kind::Attachments].iter().any(|k| self.has(n, *k))));
            }
        }
        Ok(all)
    }
    fn remove(&self, db_id: &str) -> Result<()> {
        for kind in [Kind::Docs, Kind::Attachments] {
            match std::fs::remove_dir_all(self.dir.join(db_id).join(kind.name())) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }
    fn are_durable(&self) -> bool {
        true
    }
}

/// Nothing is left when the tenant is closed.
pub struct MemoryStores;
impl Stores for MemoryStores {
    fn open(&self, _: &str, _: Kind) -> Result<Box<dyn Backend>> {
        Ok(Box::new(MemoryBackend::default()))
    }
    fn has(&self, _: &str, _: Kind) -> bool {
        false
    }
    fn db_ids(&self) -> Result<BTreeSet<String>> {
        Ok(BTreeSet::new())
    }
    fn remove(&self, _: &str) -> Result<()> {
        Ok(())
    }
    fn are_durable(&self) -> bool {
        false
    }
}

/// Moves to other stores without anybody noticing: whichever is opened for the first time gets
/// the entries of the old one, which stays as it is (reference: `StoreMigration.ts`).
pub struct MovedStores {
    pub to: Box<dyn Stores>,
    pub from: Box<dyn Stores>,
}
/// The place in the old store up to which entries were copied, until all are.
const COPIED: &str = "copiedUpTo";
const BATCH: usize = 200;
impl Stores for MovedStores {
    fn open(&self, db_id: &str, kind: Kind) -> Result<Box<dyn Backend>> {
        let mut new = self.to.open(db_id, kind)?;
        let interrupted: Option<Cursor> = new.meta(COPIED)?.map(|c| serde_json::from_str(&c)).transpose()?;
        if (new.last_order() > 0 && interrupted.is_none()) || !self.from.has(db_id, kind) {
            return Ok(new);
        }
        let (old, mut at) = (self.from.open(db_id, kind)?, interrupted);
        loop {
            let page = old.scan(at.as_ref(), BATCH, &ScanFilter::default())?;
            let entries = page.entries.iter().filter_map(|m| old.get(&m.id).transpose()).collect::<Result<Vec<_>>>()?;
            ensure!(entries.len() == page.entries.len(), "the old store of {db_id} lacks payloads");
            // Before the entries: what is copied twice is only added once.
            if at.is_none() {
                new.set_meta(COPIED, &serde_json::to_string(&Cursor { receipt_order: 0, id: String::new() })?)?;
            }
            new.put(&entries.iter().collect::<Vec<_>>())?;
            at = page.next;
            if !page.more {
                new.delete_meta(COPIED)?;
                return Ok(new);
            }
            new.set_meta(COPIED, &serde_json::to_string(&at)?)?;
        }
    }
    fn has(&self, db_id: &str, kind: Kind) -> bool {
        self.to.has(db_id, kind) || self.from.has(db_id, kind)
    }
    fn db_ids(&self) -> Result<BTreeSet<String>> {
        Ok(&self.to.db_ids()? | &self.from.db_ids()?)
    }
    /// Also the old ones, or they would come back.
    fn remove(&self, db_id: &str) -> Result<()> {
        self.to.remove(db_id)?;
        self.from.remove(db_id)
    }
    fn are_durable(&self) -> bool {
        self.to.are_durable()
    }
}
