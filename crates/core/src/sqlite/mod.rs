//! SQLite files, encrypted with SQLCipher where there is a key. In the format of version 4,
//! as every other program with SQLCipher and the key would write them.
use anyhow::{ensure, Result};
use rusqlite::Connection;
use std::path::{Path, PathBuf};

#[cfg(not(target_family = "wasm"))]
#[allow(unsafe_op_in_unsafe_fn)]
mod cipher;

/// So much of a cache is in memory at most.
#[cfg(not(target_family = "wasm"))]
const CACHE_KB: usize = 8 * 1024;
/// Behind the name of a file that says who has it.
const LOCK: &str = ".lock";
const PLAIN: &[u8] = b"SQLite format 3\0";

/// Of a file. Random or derived: it is used as it is.
#[derive(Clone)]
pub struct Key([u8; 32]);
impl Key {
    pub fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
    fn literal(&self) -> String {
        format!("x'{}'", crate::crypto::hex(&self.0))
    }
}
impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Key")
    }
}
/// The file is encrypted with another key, encrypted although none was given, or damaged.
#[derive(Debug, PartialEq)]
pub struct NotReadable(pub PathBuf);
impl std::fmt::Display for NotReadable {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{} cannot be read: it is encrypted with another key, or damaged", self.0.display())
    }
}
impl std::error::Error for NotReadable {}

/// A file that is not encrypted yet is encrypted first.
pub fn open(path: &Path, key: Option<&Key>) -> Result<Connection> {
    // Keeps the linker from leaving it out: only C code calls it.
    #[cfg(not(target_family = "wasm"))]
    std::hint::black_box(cipher::mindoodb_cipher_setup as *const ());
    if let Some(key) = key {
        if is_plain(path)? {
            encrypt(path, key)?;
        }
    }
    let db = Connection::open(path)?;
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    if let Some(key) = key {
        unlock(&db, key)?;
    }
    match db.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0)) {
        Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::NotADatabase => Err(NotReadable(path.into()).into()),
        done => Ok(done.map(|_| db)?),
    }
}
fn unlock(db: &Connection, key: &Key) -> Result<()> {
    // Files for sorting would not be encrypted.
    Ok(db.execute_batch(&format!("PRAGMA key=\"{}\"; PRAGMA temp_store=MEMORY;", key.literal()))?)
}
fn is_plain(path: &Path) -> Result<bool> {
    use std::io::Read;
    let mut start = vec![];
    match std::fs::File::open(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        file => file?.take(PLAIN.len() as u64).read_to_end(&mut start)?,
    };
    Ok(start == PLAIN)
}
/// Copies it and puts the copy in its place.
fn encrypt(path: &Path, key: &Key) -> Result<()> {
    let new = with_end(path, ".encrypting");
    delete(&new)?;
    {
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        // Nobody may write to the old one from now on.
        db.execute_batch("PRAGMA locking_mode=EXCLUSIVE; PRAGMA journal_mode=DELETE; BEGIN EXCLUSIVE; COMMIT;")?;
        let number = |name: &str| db.query_row(&format!("PRAGMA {name}"), [], |r| r.get::<_, i64>(0));
        let (version, vacuum) = (number("user_version")?, number("auto_vacuum")?);
        let to = new.to_str().ok_or_else(|| anyhow::anyhow!("{} is no text", new.display()))?;
        db.execute(&format!("ATTACH ? AS new KEY \"{}\"", key.literal()), [to])?;
        db.execute_batch(&format!("PRAGMA new.auto_vacuum={vacuum}; PRAGMA new.synchronous=FULL;"))?;
        db.query_row("SELECT sqlcipher_export('new')", [], |_| Ok(()))?;
        db.execute_batch(&format!("PRAGMA new.user_version={version}; DETACH new;"))?;
        ensure!(!is_plain(&new)?, "{} was not encrypted", new.display());
        // An open file cannot be replaced there.
        #[cfg(windows)]
        drop(db);
        std::fs::rename(&new, path)?;
    }
    if let Some(dir) = path.parent() {
        // Not every platform can sync a directory; the rename stays atomic.
        let _ = std::fs::File::open(dir).and_then(|d| d.sync_all());
    }
    Ok(())
}
fn with_end(path: &Path, end: &str) -> PathBuf {
    let mut file = path.as_os_str().to_owned();
    file.push(end);
    file.into()
}
/// The file and what SQLite puts beside it. They need not be there.
pub(crate) fn delete(path: &Path) -> Result<()> {
    ["", "-wal", "-shm", "-journal", LOCK].iter().try_for_each(|end| crate::summary::delete_file(&with_end(path, end)))
}

/// A file for what can be built again. The last changes may be lost with the power, but not
/// the file. Only one connection writes to it, whoever comes second takes a copy.
#[cfg(not(target_family = "wasm"))]
pub(crate) struct CacheFile {
    path: PathBuf,
    key: Key,
    /// Locked as long as it is open.
    _lock: std::fs::File,
}
#[cfg(not(target_family = "wasm"))]
impl CacheFile {
    /// None if someone else has it.
    pub fn open(path: &Path, key: &Key) -> Result<Option<(Self, Connection)>> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let lock = std::fs::File::create(with_end(path, LOCK))?;
        match lock.try_lock() {
            Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
            locked => locked?,
        }
        let db = open(path, Some(key))?;
        db.execute_batch(&format!(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA secure_delete=ON;
             PRAGMA cache_size=-{CACHE_KB}; PRAGMA journal_size_limit=4194304;"
        ))?;
        Ok(Some((Self { path: path.into(), key: key.clone(), _lock: lock }, db)))
    }
    /// All of it as it is now, in memory.
    pub fn copy(path: &Path, key: &Key) -> Result<Connection> {
        let db = Connection::open_in_memory()?;
        db.busy_timeout(std::time::Duration::from_secs(5))?;
        ensure!(path.exists(), "there is no {}", path.display());
        let from = path.to_str().ok_or_else(|| anyhow::anyhow!("{} is no text", path.display()))?;
        db.execute(&format!("ATTACH ? AS file KEY \"{}\"", key.literal()), [from])?;
        db.query_row("SELECT sqlcipher_export('main', 'file')", [], |_| Ok(()))?;
        db.execute_batch("DETACH file")?;
        Ok(db)
    }
    pub fn to_memory(&self) -> Result<Connection> {
        Self::copy(&self.path, &self.key)
    }
    /// Close the connection before.
    pub fn delete(self) -> Result<()> {
        delete(&self.path)
    }
    /// Moves everything into the file itself, so that nothing older is left beside it.
    pub fn settle(db: &Connection) -> Result<()> {
        Ok(db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?)
    }
}
/// Another database in memory with the same content.
pub(crate) fn copy_memory(from: &mut Connection) -> Result<Connection> {
    let bytes = from.serialize(rusqlite::MAIN_DB)?;
    let mut db = Connection::open_in_memory()?;
    db.deserialize_read_exact(rusqlite::MAIN_DB, &bytes[..], bytes.len(), false)?;
    Ok(db)
}
/// The file is broken, not what was asked of it.
pub(crate) fn is_damaged(e: &anyhow::Error) -> bool {
    use rusqlite::ErrorCode::{DatabaseCorrupt, NotADatabase};
    e.chain().any(
        |c| matches!(c.downcast_ref(), Some(rusqlite::Error::SqliteFailure(e, _)) if [DatabaseCorrupt, NotADatabase].contains(&e.code)),
    )
}

#[cfg(all(test, not(target_family = "wasm")))]
mod tests;
