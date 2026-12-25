//! Files of documents: whole, in parts, and as a stream in both directions.
use super::App;
use crate::files::AttachmentFile;
use anyhow::{anyhow, bail, Context, Result};
use std::fs::File;
use std::io::{self, Cursor, Read, Write};
use std::path::Path;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{Builder, JoinHandle};

/// A file that is open for reading anywhere in it.
pub struct FileReader(Mutex<AttachmentFile>);
impl FileReader {
    pub fn size(&self) -> u64 {
        self.0.lock().unwrap().info().size
    }
    /// At most `len` bytes from `start` on: fewer at the end of the file, none behind it.
    pub fn read(&self, start: u64, len: u64) -> Result<Vec<u8>> {
        self.0.lock().unwrap().read_at(start, len)
    }
}

/// Takes a file piece by piece. It belongs to the document after `finish`; without that nothing
/// of it stays.
pub struct FileWriter(Mutex<Option<Upload>>);
struct Upload {
    /// None is the end.
    to: SyncSender<Option<Vec<u8>>>,
    done: JoinHandle<Result<String>>,
}
impl Upload {
    fn end(self) -> Result<String> {
        drop(self.to);
        self.done.join().map_err(|_| anyhow!("writing the file broke off"))?
    }
}
impl FileWriter {
    /// Waits while earlier pieces are still being written, so none pile up in memory.
    pub fn write(&self, bytes: Vec<u8>) -> Result<()> {
        let mut upload = self.0.lock().unwrap();
        let sent = upload.as_ref().context("this file is finished")?.to.send(Some(bytes));
        match upload.take_if(|_| sent.is_err()) {
            Some(failed) => failed.end().and(Err(anyhow!("writing the file broke off"))),
            None => Ok(()),
        }
    }
    /// Returns the id of the file.
    pub fn finish(&self) -> Result<String> {
        let upload = self.0.lock().unwrap().take().context("this file is finished")?;
        // If nobody listens any more, `end` says why.
        _ = upload.to.send(None);
        upload.end()
    }
    /// Nothing of it stays.
    pub fn cancel(&self) {
        if let Some(upload) = self.0.lock().unwrap().take() {
            _ = upload.end();
        }
    }
}
struct Pieces {
    from: Receiver<Option<Vec<u8>>>,
    now: Cursor<Vec<u8>>,
    is_over: bool,
}
impl Read for Pieces {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let n = self.now.read(buf)?;
            if n > 0 || self.is_over || buf.is_empty() {
                return Ok(n);
            }
            match self.from.recv() {
                Ok(Some(bytes)) => self.now = Cursor::new(bytes),
                Ok(None) => self.is_over = true,
                Err(_) => return Err(io::Error::other("the file was not finished")),
            }
        }
    }
}

impl App {
    pub fn add_file(&self, db: &str, id: &str, name: &str, mime_type: &str, bytes: &[u8]) -> Result<String> {
        self.attach(db, id, name, mime_type, bytes)
    }
    fn attach(&self, db: &str, id: &str, name: &str, mime_type: &str, data: impl std::io::Read) -> Result<String> {
        let db = self.db(db)?;
        let mut doc = db.get(id)?;
        let mut file = None;
        db.edit(&mut doc, |d| {
            file = Some(d.add_attachment(name, mime_type, data)?);
            Ok(())
        })?;
        Ok(file.map(|f| f.attachment_id).unwrap_or_default())
    }
    pub fn file(&self, db: &str, id: &str, attachment: &str) -> Result<Vec<u8>> {
        let db = self.db(db)?;
        db.read_attachment(&db.get(id)?, attachment)
    }
    /// Adds a file piece by piece, for what comes from a camera or the network.
    pub fn write_file(self: &Arc<Self>, db: &str, id: &str, name: &str, mime_type: &str) -> Result<FileWriter> {
        let (name, mime_type) = (name.to_string(), mime_type.to_string());
        self.upload(db, id, move |app, db, id, data| app.attach(db, id, &name, &mime_type, data))
    }
    /// The same for more at the end of a file that is there.
    pub fn append_file(self: &Arc<Self>, db: &str, id: &str, file: &str) -> Result<FileWriter> {
        self.open_file(db, id, file)?;
        let file = file.to_string();
        self.upload(db, id, move |app, db, id, data| {
            let db = app.db(db)?;
            db.edit(&mut db.get(id)?, |d| d.append_to_attachment(&file, data))?;
            Ok(file)
        })
    }
    fn upload(
        self: &Arc<Self>,
        db: &str,
        id: &str,
        write: impl FnOnce(&App, &str, &str, Pieces) -> Result<String> + Send + 'static,
    ) -> Result<FileWriter> {
        if self.db(db)?.find(id)?.is_none() {
            bail!("there is no document {id}");
        }
        let (to, from) = sync_channel(4);
        let (app, db, id) = (self.clone(), db.to_string(), id.to_string());
        let pieces = Pieces { from, now: Default::default(), is_over: false };
        let done = Builder::new().name("mindoodb-file".into()).spawn(move || write(&app, &db, &id, pieces))?;
        Ok(FileWriter(Mutex::new(Some(Upload { to, done }))))
    }
    /// For reading here and there, or piece by piece.
    pub fn open_file(&self, db: &str, id: &str, file: &str) -> Result<FileReader> {
        let db = self.db(db)?;
        Ok(FileReader(Mutex::new(db.open_attachment(&db.get(id)?, file)?)))
    }

    /// The files of a document, as JSON.
    pub fn files(&self, db: &str, id: &str) -> Result<String> {
        Ok(serde_json::to_string(&self.db(db)?.get(id)?.attachments()?)?)
    }
    /// For files of any size. Returns the id of the file.
    pub fn add_file_from(&self, db: &str, id: &str, name: &str, mime_type: &str, path: &Path) -> Result<String> {
        self.attach(db, id, name, mime_type, File::open(path).with_context(|| format!("cannot read {}", path.display()))?)
    }
    /// Writes a file of a document to `path`, whatever its size.
    pub fn save_file(&self, db: &str, id: &str, file: &str, path: &Path) -> Result<()> {
        let db = self.db(db)?;
        let pieces = db.stream_attachment(&db.get(id)?, file, 0)?;
        let mut to = File::create(path).with_context(|| format!("cannot write {}", path.display()))?;
        let written = pieces.into_iter().try_for_each(|piece| Ok(to.write_all(&piece?)?));
        // Not a part that looks like the whole.
        written.inspect_err(|_| _ = std::fs::remove_file(path))
    }
    /// Bytes `start..end`, as a player asks for them.
    pub fn file_range(&self, db: &str, id: &str, file: &str, start: u64, end: u64) -> Result<Vec<u8>> {
        let db = self.db(db)?;
        db.read_attachment_range(&db.get(id)?, file, start, end)
    }
    pub fn remove_file(&self, db: &str, id: &str, file: &str) -> Result<()> {
        let db = self.db(db)?;
        db.edit(&mut db.get(id)?, |d| d.remove_attachment(file))
    }
}
