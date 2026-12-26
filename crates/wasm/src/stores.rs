//! The browser's private file system as the place for databases.
use anyhow::{anyhow, Context, Result};
use mindoodb_core::disk::{use_pool, Pool};
use rsqlite_vfs::VfsFilesManager;
use sqlite_wasm_vfs::sahpool::{install, OpfsSAHError, OpfsSAHPoolCfgBuilder, OpfsSAHPoolUtil};
use std::cell::RefCell;

thread_local! { static POOL: RefCell<Option<OpfsSAHPoolUtil>> = const { RefCell::new(None) } }

/// Opening a file cannot wait, so there have to be free places for new ones beforehand. A
/// database takes up to seven: documents, attachments, summary, words, history, activity and
/// what documents are read from quickly. The first two keep a log beside them, and any
/// other needs one more while it is written to.
const FREE: usize = 160;

struct Files(OpfsSAHPoolUtil);
impl Pool for Files {
    fn names(&self) -> Result<Vec<String>> {
        self.0.names().map_err(told)
    }
    fn delete(&self, name: &str) -> Result<()> {
        self.0.remove(name).map(|_| ()).map_err(told)
    }
    fn free(&self) -> Result<usize> {
        Ok(self.0.capacity().saturating_sub(self.0.len().map_err(told)?))
    }
}
fn told(e: OpfsSAHError) -> anyhow::Error {
    anyhow!("{e:?}")
}

/// Makes it the storage for all databases opened afterwards.
pub(crate) async fn use_directory(directory: &str) -> Result<()> {
    let cfg = OpfsSAHPoolCfgBuilder::new().directory(directory).build();
    let pool = install::<sqlite_wasm_rs::WasmOsCallback>(&cfg, true).await.map_err(told)?;
    pool.ensure_capacity(pool.len().map_err(told)? + FREE).await.map_err(told)?;
    use_pool(Files(pool.clone()));
    POOL.with(|p| *p.borrow_mut() = Some(pool));
    Ok(())
}
/// Again room for that many new files, for an app that creates many databases in one go.
pub(crate) async fn reserve(files: usize) -> Result<()> {
    // Not borrowed while it waits.
    let pool = POOL.with(|p| p.borrow().clone()).context("use_opfs was not called")?;
    pool.ensure_capacity(pool.len().map_err(told)? + files).await.map_err(told)
}
pub(crate) fn free() -> Result<usize> {
    let pool = POOL.with(|p| p.borrow().clone()).context("use_opfs was not called")?;
    Files(pool).free()
}
/// All files of the pool.
#[cfg(feature = "checks")]
pub(crate) fn names() -> Result<Vec<String>> {
    POOL.with(|p| p.borrow().as_ref().context("use_opfs was not called")?.names().map_err(told))
}
#[cfg(feature = "checks")]
pub(crate) fn delete(name: &str) -> Result<()> {
    POOL.with(|p| p.borrow().as_ref().context("use_opfs was not called")?.remove(name).map(|_| ()).map_err(told))
}
