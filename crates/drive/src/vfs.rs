//! What SQLite asks of a file system.
use super::*;
use rsqlite_vfs::{
    register_vfs, AccessMode, DeviceCharacteristics, LockLevel, OpenAccess, OpenOptions, OpenRequest, OpenedFile, OsCallback,
    SQLiteIoMethods, SQLiteVfs, SectorSize, SyncOptions, VfsError, VfsErrorCode as Code, VfsFile, VfsResult, VfsStore,
};
use std::marker::PhantomData;

/// The files that there are, apart from what SQLite does with them.
pub struct Drive<D>(Rc<RefCell<Blocks<D>>>);
impl<D> Clone for Drive<D> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<D: Disk> Drive<D> {
    pub fn names(&self) -> Vec<String> {
        self.0.borrow().names()
    }
    pub fn has(&self, name: &str) -> bool {
        self.0.borrow().has(name)
    }
    /// Fails for one that is open.
    pub fn delete(&self, name: &str) -> Result<()> {
        self.0.borrow_mut().delete(name)
    }
}

/// SQLite knows the drive, and keeps it, until this ends.
pub struct Installed(Box<dyn FnOnce()>);
impl Installed {
    /// # Safety
    /// No connection to a database on it is open, and none is opened with its name afterwards.
    pub unsafe fn end(self) {
        (self.0)();
    }
}

/// Makes it the place of all databases that are opened afterwards by this thread, which must be the only one with SQLite.
/// `name` is new. Nobody else may have the files as long as this program runs.
pub fn install<D: Disk + 'static, O: OsCallback + 'static>(
    name: &str,
    data: D,
    logs: [D; 2],
    os: O,
    is_default: bool,
) -> Result<(Drive<D>, Installed)> {
    let drive = Drive(Rc::new(RefCell::new(Blocks::open(data, logs)?)));
    let app = App { drive: drive.clone(), os, error: RefCell::default() };
    // SAFETY: methods, store and `App` belong together, and nothing of it is released before `Installed::end`.
    let kept = match unsafe { register_vfs::<Methods<D, O>, Vfs>(name, app, is_default) } {
        Ok(kept) => kept,
        Err(e) => bail!("{e}"),
    };
    // SAFETY: whoever calls it promises that nobody uses it any more.
    let end = move || drop(unsafe { kept.unregister() });
    Ok((drive, Installed(Box::new(end))))
}

struct App<D, O> {
    drive: Drive<D>,
    os: O,
    error: RefCell<Option<VfsError>>,
}
struct Handle<D: Disk> {
    drive: Drive<D>,
    id: u32,
    is_read_only: bool,
    level: LockLevel,
}
impl<D: Disk> Drop for Handle<D> {
    fn drop(&mut self) {
        self.drive.0.borrow_mut().close(self.id);
    }
}
fn told<T>(code: Code, r: Result<T>) -> VfsResult<T> {
    r.map_err(|e| VfsError::new(code, format!("{e:#}").into()))
}
impl<D: Disk> Handle<D> {
    fn change(&self, code: Code, f: impl FnOnce(&mut Blocks<D>) -> Result<()>) -> VfsResult<()> {
        if self.is_read_only {
            return Err(VfsError::new(Code::ReadOnly, "the file is open for reading".into()));
        }
        told(code, f(&mut self.drive.0.borrow_mut()))
    }
}
impl<D: Disk> VfsFile for Handle<D> {
    fn sector_size(&self) -> SectorSize {
        SectorSize::new(4096).unwrap_or(SectorSize::DEFAULT)
    }
    fn device_characteristics(&self) -> DeviceCharacteristics {
        DeviceCharacteristics::UNDELETABLE_WHEN_OPEN
    }
    fn read(&mut self, to: &mut [u8], at: u64) -> VfsResult<usize> {
        told(Code::IoRead, self.drive.0.borrow().read(self.id, at, to))
    }
    fn write(&mut self, data: &[u8], at: u64) -> VfsResult<()> {
        if data.is_empty() {
            return Ok(());
        }
        self.change(Code::IoWrite, |b| b.write(self.id, at, data))
    }
    fn truncate(&mut self, size: u64) -> VfsResult<()> {
        self.change(Code::IoTruncate, |b| b.resize(self.id, size))
    }
    fn sync(&mut self, _: SyncOptions) -> VfsResult<()> {
        told(Code::IoSync, self.drive.0.borrow_mut().flush())
    }
    fn size(&self) -> VfsResult<u64> {
        told(Code::IoStat, self.drive.0.borrow().file(self.id).map(|f| f.size))
    }
    // Nobody else has the files, and this program opens each database once.
    fn lock(&mut self, level: LockLevel) -> VfsResult<()> {
        self.level = self.level.max(level);
        Ok(())
    }
    fn unlock(&mut self, level: LockLevel) -> VfsResult<()> {
        self.level = self.level.min(level);
        Ok(())
    }
    fn check_reserved_lock(&self) -> VfsResult<bool> {
        Ok(self.level >= LockLevel::Reserved)
    }
}

struct Files<D, O>(PhantomData<(D, O)>);
impl<D: Disk + 'static, O: OsCallback + 'static> VfsStore for Files<D, O> {
    type File = Handle<D>;
    type AppData = App<D, O>;

    fn record_error(app: &App<D, O>, e: VfsError) {
        app.error.replace(Some(e));
    }
    fn last_error(app: &App<D, O>) -> Option<VfsError> {
        app.error.borrow().clone()
    }
    fn open_file(app: &App<D, O>, asked: OpenRequest<'_>) -> VfsResult<OpenedFile<Handle<D>>> {
        let options = asked.options;
        let no = |why: String| Err(VfsError::new(Code::CantOpen, why.into()));
        let mut blocks = app.drive.0.borrow_mut();
        // One that ends with its handle needs no name that others could ask for, but SQLite's own tests do.
        let id = match asked.filename.map(|n| n.path()) {
            None => told(Code::CantOpen, blocks.create(None))?,
            Some(name) => match blocks.names.get(name).copied() {
                Some(_) if options.exclusive() => return no(format!("{name} is there already")),
                Some(id) => id,
                None if options.create() => told(Code::CantOpen, blocks.create(Some(name)))?,
                None => return no(format!("there is no {name}")),
            },
        };
        blocks.files.get_mut(&id).ok_or_else(|| VfsError::new(Code::CantOpen, "it is gone".into()))?.handles += 1;
        drop(blocks);
        let file = Handle { drive: app.drive.clone(), id, is_read_only: options.access() == OpenAccess::ReadOnly, level: LockLevel::None };
        Ok(OpenedFile { file, access: options.access() })
    }
    fn close_file(app: &App<D, O>, name: Option<&str>, file: Handle<D>, options: OpenOptions) -> VfsResult<()> {
        let id = file.id;
        drop(file);
        let mut blocks = app.drive.0.borrow_mut();
        match name {
            Some(name) if options.delete_on_close() && blocks.names.get(name) == Some(&id) => told(Code::IoDelete, blocks.delete(name)),
            _ => Ok(()),
        }
    }
    fn access(app: &App<D, O>, name: &str, _: AccessMode) -> VfsResult<bool> {
        Ok(app.drive.has(name))
    }
    fn full_pathname(_: &App<D, O>, name: &str) -> VfsResult<String> {
        Ok(name.into())
    }
    fn delete_file(app: &App<D, O>, name: &str, _: bool) -> VfsResult<()> {
        told(Code::IoDelete, app.drive.delete(name))
    }
}
struct Methods<D, O>(PhantomData<(D, O)>);
impl<D: Disk + 'static, O: OsCallback + 'static> SQLiteIoMethods for Methods<D, O> {
    type Store = Files<D, O>;
}
struct Vfs;
impl<D: Disk + 'static, O: OsCallback + 'static> SQLiteVfs<Methods<D, O>> for Vfs {
    type Os = O;
    fn os(app: &App<D, O>) -> &O {
        &app.os
    }
    const MAX_PATH_SIZE: std::os::raw::c_int = 1024;
}
/// Runs what `rsqlite_vfs` has to test any VFS, on an empty drive.
#[doc(hidden)]
pub fn check<D: Disk + 'static, O: OsCallback + 'static>(data: D, logs: [D; 2], os: O) -> Result<()> {
    let drive = Drive(Rc::new(RefCell::new(Blocks::open(data, logs)?)));
    let app = rsqlite_vfs::VfsAppData::new(App { drive, os, error: RefCell::default() });
    rsqlite_vfs::test_suite::test_vfs_store::<Files<D, O>>(app).map_err(|e| anyhow::anyhow!("{e}"))
}
