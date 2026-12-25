//! Keeps the views of a tenant over restarts, in one encrypted file.
use super::Views;
use crate::Tenant;
use anyhow::Result;

/// In the directory of the tenant.
#[cfg(not(target_family = "wasm"))]
const FILE: &str = "views.cache";

impl Tenant {
    /// The stored views of this tenant. Written by `save_caches`.
    pub fn views(&self) -> Result<Views> {
        let mut views = self.views.lock().unwrap();
        if let Some(v) = &*views {
            return Ok(v.clone());
        }
        // One that cannot be read is built again.
        let v = match self.read_views() {
            Ok(Some(v)) => v,
            _ => Views::in_memory()?,
        };
        Ok(views.insert(v).clone())
    }
    #[cfg(target_family = "wasm")]
    fn read_views(&self) -> Result<Option<Views>> {
        Ok(None)
    }
    #[cfg(target_family = "wasm")]
    pub(crate) fn save_views(&self) -> Result<()> {
        Ok(())
    }
    #[cfg(not(target_family = "wasm"))]
    fn read_views(&self) -> Result<Option<Views>> {
        let Some(dir) = &self.dir else { return Ok(None) };
        Views::from_bytes(&self.open_cache(&std::fs::read(dir.join(FILE))?, FILE)?).map(Some)
    }
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn save_views(&self) -> Result<()> {
        let (Some(dir), Some(views)) = (&self.dir, self.views.lock().unwrap().clone()) else { return Ok(()) };
        let Some(image) = views.image()? else { return Ok(()) };
        let write = || -> Result<()> {
            let (path, new) = (dir.join(FILE), dir.join("views.new"));
            std::fs::write(&new, self.seal_cache(&image, FILE)?)?;
            Ok(std::fs::rename(new, path)?)
        };
        write().inspect_err(|_| views.not_saved())
    }
    pub(crate) fn wipe_views(&self) -> Result<()> {
        *self.views.lock().unwrap() = None;
        #[cfg(not(target_family = "wasm"))]
        if let Some(dir) = &self.dir {
            match std::fs::remove_file(dir.join(FILE)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }
}
