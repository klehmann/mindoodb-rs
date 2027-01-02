//! `core::app` for Swift and Kotlin. All calls wait: use a background queue or
//! `Dispatchers.IO`.
use crate::{err, MindooError, SyncResult};
use mindoodb_core::app::{self, App};
use mindoodb_core::{crash, store};
use std::path::Path;
use std::sync::Arc;

/// Is told about changes, on any thread. It must not use the database itself, only arrange
/// that another thread does.
#[uniffi::export(with_foreign)]
pub trait ChangeListener: Send + Sync {
    fn changed(&self);
}
/// Is told what others send, on any thread: a JSON object with `from`, `kind`, `data` and `at`.
#[uniffi::export(with_foreign)]
pub trait LiveListener: Send + Sync {
    fn heard(&self, message: String);
}
/// How far a sync is.
#[derive(uniffi::Record)]
pub struct SyncProgress {
    /// Of all databases, from 0 to 1.
    pub fraction: f64,
    /// Which one it is at.
    pub database: String,
    /// Its files, not its documents.
    pub is_files: bool,
    pub is_sending: bool,
    /// Transferred so far.
    pub entries: u64,
    pub bytes: u64,
}
/// Is told after each batch, on any thread.
#[uniffi::export(with_foreign)]
pub trait SyncListener: Send + Sync {
    fn progressed(&self, progress: SyncProgress);
}
/// What `fetch_in_background` brought.
#[derive(uniffi::Record)]
pub struct FetchResult {
    /// Those with something new.
    pub databases: Vec<FetchedDatabase>,
    /// False if it was ended early. The next one goes on from there.
    pub complete: bool,
}
#[derive(uniffi::Record)]
pub struct FetchedDatabase {
    pub name: String,
    /// New versions of documents, among them deletions.
    pub changes: u32,
    /// Parts of files.
    pub files: u32,
}
/// A database of which there is something on this device.
#[derive(uniffi::Record)]
pub struct LocalDatabase {
    pub name: String,
    /// So many changes of documents and files are not on the server, also those in drafts.
    pub unsent: u32,
}
/// A further device of the person at this one.
#[derive(uniffi::Record)]
pub struct OwnDevice {
    pub id: String,
    pub label: String,
    /// What `device_code` says there.
    pub code: String,
}
/// Another device of the tenant.
#[derive(uniffi::Record)]
pub struct Device {
    pub id: String,
    /// Whose it is.
    pub name: String,
    pub label: String,
    /// Of the person at this one.
    pub is_mine: bool,
    /// In the same network right now. Others may be reachable over the internet.
    pub is_nearby: bool,
}
impl From<app::Device> for Device {
    fn from(d: app::Device) -> Self {
        Self { id: d.id, name: d.name, label: d.label, is_mine: d.is_mine, is_nearby: d.is_nearby }
    }
}
/// Who can sync directly with this device.
#[derive(uniffi::Enum)]
pub enum Reach {
    /// Also over the internet. Where devices do not find a direct way, relays pass on what they
    /// cannot read.
    Everywhere,
    /// Only in the same network, which needs no internet.
    Network,
    /// Only on this device itself, for tests.
    Machine,
}
impl From<Reach> for mdb_iroh::Reach {
    fn from(r: Reach) -> Self {
        match r {
            Reach::Everywhere => Self::Everywhere,
            Reach::Network => Self::Network,
            Reach::Machine => Self::Machine,
        }
    }
}
/// Changes are told as long as this exists.
#[derive(uniffi::Object)]
pub struct Subscription(#[allow(dead_code)] mindoodb_core::watch::Watch);

/// The same for a server.
#[derive(uniffi::Object)]
pub struct ServerSubscription(#[allow(dead_code)] mindoodb_core::live::Subscription);

/// Somebody who asks to join.
#[derive(uniffi::Record)]
pub struct JoinRequest {
    pub id: String,
    pub name: String,
    pub device: String,
    /// To compare with what their device shows, unless `is_proven`.
    pub code: String,
    /// It came through the link of this very person.
    pub is_proven: bool,
    /// It names the person at this device, who can add it without an administrator: `add_own_device`.
    pub is_own_name: bool,
    /// Why it cannot be accepted. Empty if it can.
    pub problems: Vec<String>,
}

fn join_request(r: app::JoinRequest) -> JoinRequest {
    JoinRequest {
        id: r.id,
        name: r.name,
        device: r.device,
        code: r.code,
        is_proven: r.is_proven,
        is_own_name: r.is_own_name,
        problems: r.problems,
    }
}
fn fetched(f: mindoodb_core::app::Fetched) -> FetchResult {
    let one = |d: mindoodb_core::app::FetchedDatabase| FetchedDatabase { name: d.name, changes: d.changes as u32, files: d.files as u32 };
    FetchResult { databases: f.databases.into_iter().map(one).collect(), complete: f.complete }
}
fn fetch_options(files: bool, seconds: Option<u32>) -> mindoodb_core::app::FetchOptions {
    mindoodb_core::app::FetchOptions { files, at_most: seconds.map(|s| std::time::Duration::from_secs(s.into())) }
}
fn local(d: mindoodb_core::app::LocalDatabase) -> LocalDatabase {
    LocalDatabase { name: d.name, unsent: d.unsent as u32 }
}
fn own_device(d: app::OwnDevice) -> OwnDevice {
    OwnDevice { id: d.id, label: d.label, code: d.code }
}

#[derive(uniffi::Object)]
pub struct Mindoo(Arc<App>);

/// For the generated interfaces, which `sdks/panics.py` lets ask for it: the message of a panic with its place in the source.
#[uniffi::export]
pub fn panic_with_place(message: String) -> String {
    crash::with_place(&message)
}
/// A panic, or something that ends the app: "panic", "memory" or "stack".
#[cfg(feature = "crash")]
#[uniffi::export]
pub fn crash_for_trying(how: String) {
    crash::watch();
    crash::on_purpose(&how);
}
/// Whether there is a tenant in this directory.
#[uniffi::export]
pub fn has_tenant(dir: String) -> bool {
    crash::watch();
    App::is_in(Path::new(&dir))
}
/// Deletes what a tenant left in this directory, without its password. Nobody may have it open.
#[uniffi::export]
pub fn delete_at(dir: String) -> Result<(), MindooError> {
    crash::watch();
    App::delete_at(Path::new(&dir)).map_err(err)
}
/// How entries are kept. The keys and what is derived from documents are encrypted in any case.
#[derive(uniffi::Enum)]
pub enum Storage {
    /// In encrypted SQLite files, which is the default.
    Encrypted,
    /// In SQLite files that MindooDB for Node.js can use too. Others can read who wrote when, but no
    /// content.
    Plain,
    /// The same as single files.
    Files,
}
/// Before there is a tenant in this directory.
#[uniffi::export]
pub fn set_storage(dir: String, storage: Storage) -> Result<(), MindooError> {
    crash::watch();
    let storage = match storage {
        Storage::Encrypted => store::Storage::Encrypted,
        Storage::Plain => store::Storage::Plain,
        Storage::Files => store::Storage::Files,
    };
    App::set_storage(Path::new(&dir), storage).map_err(err)
}
/// Asks to be let into a tenant. Returns a code to compare with the administrator. Then
/// `enter` until it returns something.
#[uniffi::export]
pub fn ask_to_join(dir: String, link: String, name: String, password: String, device: String) -> Result<String, MindooError> {
    crash::watch();
    App::ask_to_join(Path::new(&dir), &link, &name, &password, &device).map_err(err)
}
/// The same without a link. Returns a text for another device that can let this one in.
#[uniffi::export]
pub fn request_to_join(dir: String, name: String, password: String, device: String) -> Result<String, MindooError> {
    crash::watch();
    App::request_to_join(Path::new(&dir), &name, &password, &device).map_err(err)
}
/// That text, as long as it is waiting.
#[uniffi::export]
pub fn waiting_request(dir: String) -> Result<Option<String>, MindooError> {
    crash::watch();
    App::waiting_request(Path::new(&dir)).map_err(err)
}
/// The code of a request that is still waiting.
#[uniffi::export]
pub fn waiting_code(dir: String) -> Result<Option<String>, MindooError> {
    crash::watch();
    App::waiting(Path::new(&dir)).map_err(err)
}
/// So many seconds the server wants to be left alone, see `App::seconds_to_wait`.
#[uniffi::export]
pub fn seconds_to_wait(dir: String) -> Option<u32> {
    crash::watch();
    App::seconds_to_wait(Path::new(&dir))
}
/// Gets what is new without a password, see `App::fetch_in_background`.
#[uniffi::export]
pub fn fetch_in_background(dir: String, key: String, files: bool, seconds: Option<u32>) -> Result<FetchResult, MindooError> {
    crash::watch();
    App::fetch_in_background(Path::new(&dir), &key, &fetch_options(files, seconds)).map(fetched).map_err(err)
}
/// Ends the one that is running.
#[uniffi::export]
pub fn cancel_fetching(dir: String) {
    crash::watch();
    App::cancel_fetching(Path::new(&dir));
}
/// None as long as nobody let this device in. After `request_to_join` it needs the server.
#[uniffi::export]
pub fn enter(dir: String, password: String, server: Option<String>) -> Result<Option<Arc<Mindoo>>, MindooError> {
    crash::watch();
    Ok(App::enter(Path::new(&dir), &password, server.as_deref()).map_err(err)?.map(|a| Arc::new(Mindoo(Arc::new(a)))))
}
/// Makes this device one of somebody who has lost theirs. `help` is `[{ "text", "password" }]`, see `App::recover`.
#[uniffi::export]
pub fn recover(
    dir: String,
    password: String,
    device: String,
    help: String,
    server: Option<String>,
) -> Result<Option<Arc<Mindoo>>, MindooError> {
    crash::watch();
    let back = App::recover_with(Path::new(&dir), &password, &device, &help, server.as_deref()).map_err(err)?;
    Ok(back.map(|a| Arc::new(Mindoo(Arc::new(a)))))
}

/// What guests do with a link, see `App::guest`.
#[uniffi::export]
pub fn guest(request: String) -> Result<String, MindooError> {
    crash::watch();
    App::guest(&request).map_err(err)
}

/// A file that is open for reading anywhere in it.
#[derive(uniffi::Object)]
pub struct FileReader(app::FileReader);
#[uniffi::export]
impl FileReader {
    pub fn size(&self) -> u64 {
        self.0.size()
    }
    /// At most `length` bytes from `start` on: fewer at the end of the file, none behind it.
    pub fn read(&self, start: u64, length: u64) -> Result<Vec<u8>, MindooError> {
        self.0.read(start, length).map_err(err)
    }
}
/// A place in a view, which moves. See `core::app::walk` for the requests, which are JSON as the answers.
#[derive(uniffi::Object)]
pub struct ViewWalk(app::Walk);
#[uniffi::export]
impl ViewWalk {
    pub fn ask(&self, request: String) -> Result<String, MindooError> {
        self.0.ask(&request).map_err(err)
    }
}
/// Takes a file piece by piece. Without `finish` nothing of it stays.
#[derive(uniffi::Object)]
pub struct FileWriter(app::FileWriter);
#[uniffi::export]
impl FileWriter {
    pub fn write(&self, bytes: Vec<u8>) -> Result<(), MindooError> {
        self.0.write(bytes).map_err(err)
    }
    /// Returns the id of the file.
    pub fn finish(&self) -> Result<String, MindooError> {
        self.0.finish().map_err(err)
    }
    pub fn cancel(&self) {
        self.0.cancel();
    }
}

#[uniffi::export]
impl Mindoo {
    /// Founds a tenant that is only on this device. Its id is made here; `label` is for people.
    #[uniffi::constructor]
    pub fn create(dir: String, label: String, name: String, password: String) -> Result<Arc<Self>, MindooError> {
        crash::watch();
        Ok(Arc::new(Self(Arc::new(App::create(Path::new(&dir), &label, &name, &password).map_err(err)?))))
    }
    #[uniffi::constructor]
    pub fn open(dir: String, password: String) -> Result<Arc<Self>, MindooError> {
        crash::watch();
        Ok(Arc::new(Self(Arc::new(App::open(Path::new(&dir), &password).map_err(err)?))))
    }
    pub fn tenant_id(&self) -> String {
        self.0.tenant().id().into()
    }
    /// What people call the tenant.
    pub fn label(&self) -> Result<String, MindooError> {
        self.0.label().map_err(err)
    }
    pub fn server(&self) -> Option<String> {
        self.0.server()
    }
    /// `fields` is a JSON object. Returns the id.
    pub fn create_doc(&self, db: String, fields: String) -> Result<String, MindooError> {
        self.0.create_doc(&db, &fields).map_err(err)
    }
    /// As JSON.
    pub fn doc(&self, db: String, id: String) -> Result<Option<String>, MindooError> {
        self.0.doc(&db, &id).map_err(err)
    }
    /// Sets these fields and leaves the others alone. `null` takes one away.
    pub fn update_doc(&self, db: String, id: String, fields: String) -> Result<(), MindooError> {
        self.0.update_doc(&db, &id, &fields).map_err(err)
    }
    pub fn delete_doc(&self, db: String, id: String) -> Result<(), MindooError> {
        self.0.delete_doc(&db, &id).map_err(err)
    }
    /// A query and its result as JSON, as `queryDocuments` in TypeScript has them.
    pub fn query(&self, db: String, query: String) -> Result<String, MindooError> {
        self.0.query(&db, &query).map_err(err)
    }
    /// Returns the id of the file.
    pub fn add_file(&self, db: String, id: String, name: String, mime_type: String, bytes: Vec<u8>) -> Result<String, MindooError> {
        self.0.add_file(&db, &id, &name, &mime_type, &bytes).map_err(err)
    }
    pub fn file(&self, db: String, id: String, file: String) -> Result<Vec<u8>, MindooError> {
        self.0.file(&db, &id, &file).map_err(err)
    }
    pub fn watch(&self, db: String, listener: Arc<dyn ChangeListener>) -> Result<Arc<Subscription>, MindooError> {
        Ok(Arc::new(Subscription(self.0.watch(&db, move || listener.changed()).map_err(err)?)))
    }
    /// The same for what a query shows, also from other databases.
    pub fn watch_query(&self, db: String, query: String, listener: Arc<dyn ChangeListener>) -> Result<Arc<Subscription>, MindooError> {
        Ok(Arc::new(Subscription(self.0.watch_query(&db, &query, move || listener.changed()).map_err(err)?)))
    }
    /// The same for a view.
    pub fn watch_view(&self, db: String, design: String, listener: Arc<dyn ChangeListener>) -> Result<Arc<Subscription>, MindooError> {
        Ok(Arc::new(Subscription(self.0.watch_view(&db, &design, move || listener.changed()).map_err(err)?)))
    }
    /// From now on other devices of the tenant can sync with this one. They learn about it by the
    /// next sync. `label` is what people call this device.
    pub fn start_direct(&self, reach: Reach, label: String) -> Result<(), MindooError> {
        mdb_iroh::start(&self.0, reach.into(), &label).map_err(err)
    }
    pub fn stop_direct(&self) {
        self.0.stop_direct();
    }
    pub fn is_direct(&self) -> bool {
        self.0.is_direct()
    }
    /// The others, as far as this one knows by its last sync.
    pub fn devices(&self) -> Result<Vec<Device>, MindooError> {
        Ok(self.0.devices().map_err(err)?.into_iter().map(Device::from).collect())
    }
    /// With the server, or with a device: these databases and those that are here.
    pub fn sync(
        &self,
        device: Option<String>,
        dbs: Vec<String>,
        listener: Option<Arc<dyn SyncListener>>,
    ) -> Result<SyncResult, MindooError> {
        let tell = |p: app::SyncProgress| {
            if let Some(l) = &listener {
                l.progressed(SyncProgress {
                    fraction: p.fraction,
                    database: p.db,
                    is_files: p.files,
                    is_sending: p.sending,
                    entries: p.entries as u64,
                    bytes: p.bytes as u64,
                });
            }
        };
        let dbs = dbs.iter().map(String::as_str).collect::<Vec<_>>();
        let s = match device {
            Some(id) => self.0.sync_device(&id, &dbs, &tell),
            None => self.0.sync_with(&dbs, &tell),
        };
        let s = s.map_err(err)?;
        Ok(SyncResult { received: s.received as u32, sent: s.sent as u32, refused: s.refused as u32, cancelled: s.cancelled })
    }
    /// Ends the `sync` that is running after the batches that are on their way.
    pub fn cancel_sync(&self) {
        self.0.cancel_sync();
    }
    /// For `fetch_in_background`. `old` is made to last longer.
    pub fn fetch_key(&self, old: Option<String>) -> Result<String, MindooError> {
        self.0.fetch_key(old.as_deref()).map_err(err)
    }
    pub fn stop_fetching(&self) -> Result<(), MindooError> {
        self.0.stop_fetching().map_err(err)
    }
    /// Whether this device has the keys of its person. A second device has them once it was
    /// approved on the first one.
    pub fn is_approved(&self) -> Result<bool, MindooError> {
        self.0.is_approved().map_err(err)
    }
    /// For comparing before this device is approved on another one.
    pub fn device_code(&self) -> String {
        self.0.device_code()
    }
    /// Devices of the same person that are not approved yet, after `sync`.
    pub fn waiting_devices(&self) -> Result<Vec<OwnDevice>, MindooError> {
        Ok(self.0.waiting_devices().map_err(err)?.into_iter().map(own_device).collect())
    }
    /// The databases that this device has something of.
    pub fn databases(&self) -> Result<Vec<LocalDatabase>, MindooError> {
        Ok(self.0.databases().map_err(err)?.into_iter().map(local).collect())
    }
    /// Only from this device. Fails if there are changes that are not on the server, unless `unsent_too`.
    pub fn delete_database(&self, db: String, unsent_too: bool) -> Result<(), MindooError> {
        self.0.delete_database(&db, unsent_too).map_err(err)
    }
    /// All of the tenant, only from this device. Nothing works with this object afterwards.
    pub fn delete_tenant(&self, anyway: bool) -> Result<(), MindooError> {
        self.0.delete_tenant(anyway).map_err(err)
    }
    /// Whether this device may add others of the same person.
    pub fn can_add_devices(&self) -> Result<bool, MindooError> {
        self.0.can_add_devices().map_err(err)
    }
    /// Lets another device of the same person in. `request` is what `request_to_join` returned there.
    pub fn add_own_device(&self, request: String) -> Result<(), MindooError> {
        self.0.add_own_device(&request).map_err(err)
    }
    /// Those that were added like that.
    pub fn own_devices(&self) -> Result<Vec<OwnDevice>, MindooError> {
        Ok(self.0.own_devices().map_err(err)?.into_iter().map(own_device).collect())
    }
    pub fn remove_own_device(&self, id: String) -> Result<(), MindooError> {
        self.0.remove_own_device(&id).map_err(err)
    }
    /// The other device learns of it after `sync` on both.
    pub fn decide_device(&self, id: String, approve: bool) -> Result<(), MindooError> {
        self.0.decide_device(&id, approve).map_err(err)
    }
    /// Who may read a document, copies, conflicts and words in files: `{ "do": "readers", "id" }` and
    /// others, see `App::documents` in the core.
    pub fn documents(&self, db: String, request: String) -> Result<String, MindooError> {
        self.0.documents(&db, &request).map_err(err)
    }
    /// Documents with their history and files. Not encrypted.
    pub fn export_docs(&self, db: String, docs: Vec<String>) -> Result<Vec<u8>, MindooError> {
        self.0.export_docs(&db, &docs).map_err(err)
    }
    /// Returns the ids of the documents.
    pub fn import_docs(&self, db: String, archive: Vec<u8>) -> Result<Vec<String>, MindooError> {
        self.0.import_docs(&db, &archive).map_err(err)
    }
    /// People, groups and rights: `{ "do": "members" }` and others, see `App::manage` in the core.
    pub fn manage(&self, request: String) -> Result<String, MindooError> {
        self.0.manage(&request).map_err(err)
    }
    /// More than `update_doc` can: inside of fields, parts of texts and lists. As
    /// `applyDocumentUpdate` in TypeScript has it.
    pub fn change_doc(&self, db: String, id: String, update: String) -> Result<(), MindooError> {
        self.0.change_doc(&db, &id, &update).map_err(err)
    }
    /// The same for many documents, with few writes: `[{ "id": .., "update": .. }]`. Returns `{ "changed": .., "skipped": .. }`.
    pub fn change_docs(&self, db: String, updates: String) -> Result<String, MindooError> {
        self.0.change_docs(&db, &updates).map_err(err)
    }
    /// Several steps as one change, a list of `{ "do": "set", "field": .., .. }`. `since` is the
    /// version of a `text` that somebody had on the screen.
    pub fn edit_doc(&self, db: String, id: String, steps: String, since: Option<String>) -> Result<(), MindooError> {
        self.0.edit_doc(&db, &id, &steps, since.as_deref()).map_err(err)
    }
    /// `{ "text": .., "spans": [..], "version": .. }` of a field, whose name or path is JSON.
    pub fn text(&self, db: String, id: String, field: String) -> Result<Option<String>, MindooError> {
        self.0.text(&db, &id, &field).map_err(err)
    }
    /// Changes that stay on this device until someone has looked at them. Its databases have the
    /// names `draft:ID/NAME`. Returns the id.
    pub fn create_draft(&self, label: Option<String>) -> Result<String, MindooError> {
        self.0.create_draft(label.as_deref()).map_err(err)
    }
    /// `[{ "id", "createdAt", "label", "databases" }]`
    pub fn drafts(&self) -> Result<String, MindooError> {
        self.0.drafts().map_err(err)
    }
    /// What a draft changed, by database.
    pub fn draft_changes(&self, draft: String, db: Option<String>) -> Result<String, MindooError> {
        self.0.draft_changes(&draft, db.as_deref()).map_err(err)
    }
    /// The fields of a document that differ from the live one.
    pub fn draft_diff(&self, draft: String, db: String, id: String) -> Result<String, MindooError> {
        self.0.draft_diff(&draft, &db, &id).map_err(err)
    }
    /// All of it, a database or some of its documents.
    pub fn commit_draft(&self, draft: String, db: Option<String>, docs: Option<Vec<String>>) -> Result<String, MindooError> {
        self.0.commit_draft(&draft, db.as_deref(), docs.as_deref()).map_err(err)
    }
    pub fn discard_draft(&self, draft: String, db: Option<String>, docs: Option<Vec<String>>) -> Result<(), MindooError> {
        self.0.discard_draft(&draft, db.as_deref(), docs.as_deref()).map_err(err)
    }
    /// The documents that changed after a place, each once and as it is now.
    /// `{ "docs": [..], "next": place, "more": whether there is more now }`
    pub fn changes_since(&self, db: String, after: Option<String>, limit: u32) -> Result<String, MindooError> {
        self.0.changes_since(&db, after.as_deref(), limit as usize).map_err(err)
    }
    pub fn undelete_doc(&self, db: String, id: String) -> Result<(), MindooError> {
        self.0.undelete_doc(&db, &id).map_err(err)
    }
    /// For many documents: a JSON list of their ids. Returns the same as `change_docs`.
    pub fn undelete_docs(&self, db: String, ids: String) -> Result<String, MindooError> {
        self.0.undelete_docs(&db, &ids).map_err(err)
    }
    /// Totals by groups.
    pub fn aggregate(&self, db: String, query: String) -> Result<String, MindooError> {
        self.0.aggregate(&db, &query).map_err(err)
    }
    /// A page of documents below categories, with totals. The rows stay on this device, so the
    /// next page is quick. `{ "rows": [..], "next": place or null }`
    pub fn view(&self, db: String, design: String, page: String) -> Result<String, MindooError> {
        self.0.view(&db, &design, &page).map_err(err)
    }
    /// Brings a view up to date for about so many milliseconds and tells how far it is: `{ "phase", "source", "processed",
    /// "total", "done" }`. The next call goes on, also after a restart.
    pub fn update_view(&self, db: String, design: String, milliseconds: u32) -> Result<String, MindooError> {
        self.0.update_view(&db, &design, milliseconds).map_err(err)
    }
    /// Fields inside of others that queries can ask for on this device, and indexes:
    /// `{ "include": ["address.city"], "indexes": [["lat", "lng"]] }`. To be said at each start.
    pub fn set_fields(&self, db: String, config: String) -> Result<(), MindooError> {
        self.0.set_fields(&db, &config).map_err(err)
    }
    /// Which fields can be searched on this device, `{}` for all. To be said at each start.
    pub fn set_search(&self, db: String, config: String) -> Result<(), MindooError> {
        self.0.set_search(&db, &config).map_err(err)
    }
    /// The best documents first.
    pub fn search(&self, db: String, words: String, limit: u32) -> Result<String, MindooError> {
        self.0.search(&db, &words, limit as usize).map_err(err)
    }
    /// The changes of a document, the oldest first. `{ "changes": [..], "next": number or null }`
    pub fn history(&self, db: String, id: String, from: u32, limit: u32) -> Result<String, MindooError> {
        self.0.history(&db, &id, from as usize, limit as usize).map_err(err)
    }
    /// The document as it was after a change.
    pub fn doc_after(&self, db: String, id: String, change: String) -> Result<Option<String>, MindooError> {
        self.0.doc_after(&db, &id, &change).map_err(err)
    }
    pub fn restore_doc(&self, db: String, id: String, change: String) -> Result<(), MindooError> {
        self.0.restore_doc(&db, &id, &change).map_err(err)
    }
    pub fn files(&self, db: String, id: String) -> Result<String, MindooError> {
        self.0.files(&db, &id).map_err(err)
    }
    /// For files of any size. Returns the id of the file.
    pub fn add_file_from(&self, db: String, id: String, name: String, mime_type: String, path: String) -> Result<String, MindooError> {
        self.0.add_file_from(&db, &id, &name, &mime_type, Path::new(&path)).map_err(err)
    }
    /// Writes a file of a document to `path`.
    pub fn save_file(&self, db: String, id: String, file: String, path: String) -> Result<(), MindooError> {
        self.0.save_file(&db, &id, &file, Path::new(&path)).map_err(err)
    }
    /// Bytes `start..end`.
    pub fn file_range(&self, db: String, id: String, file: String, start: u64, end: u64) -> Result<Vec<u8>, MindooError> {
        self.0.file_range(&db, &id, &file, start, end).map_err(err)
    }
    pub fn walk(&self, db: String, design: String, options: String) -> Result<Arc<ViewWalk>, MindooError> {
        Ok(Arc::new(ViewWalk(self.0.walk(&db, &design, &options).map_err(err)?)))
    }
    pub fn open_file(&self, db: String, id: String, file: String) -> Result<Arc<FileReader>, MindooError> {
        Ok(Arc::new(FileReader(self.0.open_file(&db, &id, &file).map_err(err)?)))
    }
    /// For a file that comes piece by piece.
    pub fn write_file(&self, db: String, id: String, name: String, mime_type: String) -> Result<Arc<FileWriter>, MindooError> {
        Ok(Arc::new(FileWriter(self.0.write_file(&db, &id, &name, &mime_type).map_err(err)?)))
    }
    /// For more at the end of a file.
    pub fn append_file(&self, db: String, id: String, file: String) -> Result<Arc<FileWriter>, MindooError> {
        Ok(Arc::new(FileWriter(self.0.append_file(&db, &id, &file).map_err(err)?)))
    }
    pub fn remove_file(&self, db: String, id: String, file: String) -> Result<(), MindooError> {
        self.0.remove_file(&db, &id, &file).map_err(err)
    }
    pub fn is_admin(&self) -> bool {
        self.0.is_admin()
    }
    /// Of this device. The databases stay as they are.
    pub fn change_password(&self, old: String, new: String) -> Result<(), MindooError> {
        self.0.change_password(&old, &new).map_err(err)
    }
    /// Puts the tenant on a server. `user` is the identity file of somebody who may create tenants
    /// there, with its password.
    pub fn publish(&self, url: String, user: Option<String>, password: Option<String>) -> Result<(), MindooError> {
        let user = user.as_deref().map(|u| (u, password.as_deref().unwrap_or_default()));
        self.0.publish(&url, user).map_err(err)
    }
    /// A link with which people can ask to join, or only that person.
    pub fn invite(&self, label: Option<String>, days: u32, person: Option<String>) -> Result<String, MindooError> {
        self.0.invite(label.as_deref(), days, person.as_deref()).map_err(err)
    }
    pub fn join_requests(&self) -> Result<Vec<JoinRequest>, MindooError> {
        Ok(self.0.join_requests().map_err(err)?.into_iter().map(join_request).collect())
    }
    /// What another device returned from `request_to_join`.
    pub fn read_request(&self, text: String) -> Result<JoinRequest, MindooError> {
        self.0.read_request(&text).map(join_request).map_err(err)
    }
    pub fn decide_join_request(&self, id: String, accept: bool) -> Result<(), MindooError> {
        self.0.decide_join_request(&id, accept).map_err(err)
    }
    /// Tells when it is time for `sync`: something is new on the server, or the connection is back.
    pub fn follow_server(&self, listener: Arc<dyn ChangeListener>) -> Result<Arc<ServerSubscription>, MindooError> {
        Ok(Arc::new(ServerSubscription(self.0.follow_server(move || listener.changed()).map_err(err)?)))
    }
    /// Messages that others send to whoever uses this database right now. `App::documents` sends them.
    pub fn follow_live(
        &self,
        db: String,
        key: Option<String>,
        listener: Arc<dyn LiveListener>,
    ) -> Result<Arc<ServerSubscription>, MindooError> {
        let heard = move |m: app::LiveMessage| listener.heard(m.json());
        Ok(Arc::new(ServerSubscription(self.0.follow_live(&db, key.as_deref(), heard).map_err(err)?)))
    }
    /// When the app goes to the background.
    pub fn pause(&self) -> Result<(), MindooError> {
        self.0.pause().map_err(err)
    }
}
