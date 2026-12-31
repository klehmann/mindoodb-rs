//! The browser's private file system as the place for databases: one file with all of them, see `mindoodb_drive`.
use anyhow::{bail, ensure, Context, Result};
use mindoodb_core::disk::{use_pool, Pool};
use mindoodb_drive::{install, Disk, Drive};
use std::cell::RefCell;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    DedicatedWorkerGlobalScope, FileSystemDirectoryHandle, FileSystemFileHandle, FileSystemGetDirectoryOptions, FileSystemGetFileOptions,
    FileSystemReadWriteOptions, FileSystemSyncAccessHandle,
};

thread_local! { static DRIVE: RefCell<Option<Drive<File>>> = const { RefCell::new(None) } }

struct File(FileSystemSyncAccessHandle);
fn told(e: JsValue) -> anyhow::Error {
    match e.dyn_ref::<js_sys::Error>() {
        Some(e) => std::io::Error::other(format!("{}: {}", String::from(e.name()), String::from(e.message()))),
        None => std::io::Error::other(format!("{e:?}")),
    }
    .into()
}
fn at(at: u64) -> FileSystemReadWriteOptions {
    let o = FileSystemReadWriteOptions::new();
    o.set_at(at as f64);
    o
}
impl Disk for File {
    fn size(&self) -> Result<u64> {
        Ok(self.0.get_size().map_err(told)? as u64)
    }
    fn read(&self, from: u64, to: &mut [u8]) -> Result<()> {
        let n = self.0.read_with_u8_array_and_options(to, &at(from)).map_err(told)?;
        ensure!(n == to.len() as f64, "{n} of {} bytes were read", to.len());
        Ok(())
    }
    fn write(&self, to: u64, data: &[u8]) -> Result<()> {
        let n = self.0.write_with_u8_array_and_options(data, &at(to)).map_err(told)?;
        ensure!(n == data.len() as f64, "{n} of {} bytes were written", data.len());
        Ok(())
    }
    fn truncate(&self, size: u64) -> Result<()> {
        self.0.truncate_with_f64(size as f64).map_err(told)
    }
    fn flush(&self) -> Result<()> {
        self.0.flush().map_err(told)
    }
}

struct Files(Drive<File>);
impl Pool for Files {
    fn names(&self) -> Result<Vec<String>> {
        Ok(self.0.names())
    }
    fn has(&self, name: &str) -> bool {
        self.0.has(name)
    }
    fn delete(&self, name: &str) -> Result<()> {
        self.0.delete(name)
    }
}

/// Makes it the storage for all databases opened afterwards.
pub(crate) async fn use_directory(directory: &str) -> Result<()> {
    let Ok(worker) = js_sys::global().dyn_into::<DedicatedWorkerGlobalScope>() else { bail!("this only works in a dedicated worker") };
    let root = JsFuture::from(worker.navigator().storage().get_directory()).await.map_err(told)?;
    let create = FileSystemGetDirectoryOptions::new();
    create.set_create(true);
    let dir = JsFuture::from(root.unchecked_into::<FileSystemDirectoryHandle>().get_directory_handle_with_options(directory, &create));
    let dir: FileSystemDirectoryHandle = dir.await.map_err(told)?.unchecked_into();
    let create = FileSystemGetFileOptions::new();
    create.set_create(true);
    let mut files = vec![];
    for name in ["data", "log-a", "log-b"] {
        let file = JsFuture::from(dir.get_file_handle_with_options(name, &create)).await.map_err(told)?;
        let handle = JsFuture::from(file.unchecked_into::<FileSystemFileHandle>().create_sync_access_handle()).await.map_err(told)?;
        files.push(File(handle.unchecked_into()));
    }
    let [data, a, b] = <[File; 3]>::try_from(files).ok().context("three files")?;
    // It stays installed as long as the worker lives.
    let (drive, _) = install("drive", data, [a, b], sqlite_wasm_rs::WasmOsCallback, true)?;
    use_pool(Files(drive.clone()));
    DRIVE.with(|d| *d.borrow_mut() = Some(drive));
    Ok(())
}
#[cfg(feature = "checks")]
fn drive<T>(f: impl FnOnce(&Drive<File>) -> Result<T>) -> Result<T> {
    DRIVE.with(|d| f(d.borrow().as_ref().context("use_opfs was not called")?))
}
/// All files on the drive.
#[cfg(feature = "checks")]
pub(crate) fn names() -> Result<Vec<String>> {
    drive(|d| Ok(d.names()))
}
#[cfg(feature = "checks")]
pub(crate) fn delete(name: &str) -> Result<()> {
    drive(|d| d.delete(name))
}
