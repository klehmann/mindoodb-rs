//! Stores in the browser's private file system. SQLCipher is not part of this build: the
//! contents of entries are encrypted, as everywhere, but not which ones there are.
use anyhow::{anyhow, Context, Result};
use mindoodb_core::store::{Backend, SqliteBackend, Stores};
use mindoodb_core::tenant::Kind;
use rsqlite_vfs::VfsFilesManager;
use sqlite_wasm_vfs::sahpool::{install, OpfsSAHPoolCfgBuilder, OpfsSAHPoolUtil};
use std::cell::RefCell;
use std::collections::BTreeSet;

thread_local! { static POOL: RefCell<Option<OpfsSAHPoolUtil>> = const { RefCell::new(None) } }

/// Opening a file cannot wait, so there have to be free places for new ones beforehand. A
/// database takes four of them: documents, attachments and their journals.
const FREE: usize = 64;

/// Makes it the storage for all databases opened afterwards.
pub(crate) async fn use_directory(directory: &str) -> Result<()> {
    let cfg = OpfsSAHPoolCfgBuilder::new().directory(directory).build();
    let pool = install::<sqlite_wasm_rs::WasmOsCallback>(&cfg, true).await.map_err(|e| anyhow!("{e:?}"))?;
    pool.ensure_capacity(pool.len().map_err(|e| anyhow!("{e:?}"))? + FREE).await.map_err(|e| anyhow!("{e:?}"))?;
    POOL.with(|p| *p.borrow_mut() = Some(pool));
    Ok(())
}
/// Again room for that many new files, for an app that creates many databases in one go.
pub(crate) async fn reserve(files: usize) -> Result<()> {
    // Not borrowed while it waits.
    let pool = POOL.with(|p| p.borrow().clone()).context("use_opfs was not called")?;
    pool.ensure_capacity(pool.len().map_err(|e| anyhow!("{e:?}"))? + files).await.map_err(|e| anyhow!("{e:?}"))
}
fn pool<T>(f: impl FnOnce(&OpfsSAHPoolUtil) -> Result<T, sqlite_wasm_vfs::sahpool::OpfsSAHError>) -> Result<T> {
    POOL.with(|p| f(p.borrow().as_ref().context("use_opfs was not called")?).map_err(|e| anyhow!("{e:?}")))
}

/// One file for each store: `<name>/<database>/<kind>.db`.
pub struct OpfsStores {
    name: String,
}
impl OpfsStores {
    /// Several tenants have different names.
    pub fn new(name: &str) -> Self {
        Self { name: name.into() }
    }
    fn file(&self, db_id: &str, kind: Kind) -> String {
        format!("/{}/{db_id}/{}.db", self.name, kind.name())
    }
}
impl Stores for OpfsStores {
    fn open(&self, db_id: &str, kind: Kind) -> Result<Box<dyn Backend>> {
        Ok(Box::new(SqliteBackend::open(self.file(db_id, kind), None)?))
    }
    fn has(&self, db_id: &str, kind: Kind) -> bool {
        pool(|p| p.contains(&self.file(db_id, kind))).unwrap_or(false)
    }
    fn db_ids(&self) -> Result<BTreeSet<String>> {
        let (names, start) = (pool(|p| p.names())?, format!("/{}/", self.name));
        Ok(names.iter().filter_map(|n| Some(n.strip_prefix(&start)?.split_once('/')?.0.to_string())).collect())
    }
    fn remove(&self, db_id: &str) -> Result<()> {
        for kind in [Kind::Docs, Kind::Attachments] {
            for end in ["", "-journal", "-wal"] {
                pool(|p| p.remove(&format!("{}{end}", self.file(db_id, kind))))?;
            }
        }
        Ok(())
    }
    fn are_durable(&self) -> bool {
        true
    }
}
