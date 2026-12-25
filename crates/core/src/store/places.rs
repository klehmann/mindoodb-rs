use super::{Backend, MemoryBackend, SqliteBackend};
use crate::sqlite::Key;
use crate::tenant::Kind;
use anyhow::Result;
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
