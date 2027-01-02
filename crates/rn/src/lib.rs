//! `core::app` for React Native. JavaScript has one thread, so whatever takes time is a promise
//! here and runs on another one. Nothing calls into JavaScript: it asks for the next change or
//! the next step of a sync, and gets it once there is one.
use async_channel::{Receiver, Sender};
use mindoodb_core::app::{self, App};
use mindoodb_core::crash::placed;
use mindoodb_core::{error, live, store, watch};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum MindooError {
    #[error("{reason}")]
    Failed {
        reason: String,
        /// One of `ErrorKind`, by its name in the core.
        kind_name: String,
        /// Seconds the server wants to be left alone.
        wait: Option<f64>,
        /// Wrong PINs that are left.
        attempts_left: Option<u32>,
        is_locked: bool,
    },
}
type Result<T> = std::result::Result<T, MindooError>;

fn failed(e: &anyhow::Error) -> MindooError {
    let info = error::info(e);
    MindooError::Failed {
        reason: format!("{e:#}"),
        kind_name: info.kind.name().into(),
        wait: info.retry_after.map(|w| w.as_secs_f64()),
        attempts_left: info.attempts_left,
        is_locked: info.is_locked,
    }
}
fn err(e: impl Into<anyhow::Error>) -> MindooError {
    failed(&e.into())
}
/// On another thread. What goes wrong there says where.
fn unblock<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> blocking::Task<T> {
    blocking::unblock(move || placed(f))
}
async fn aside<T: Send + 'static, E: Into<anyhow::Error> + Send + 'static>(
    f: impl FnOnce() -> std::result::Result<T, E> + Send + 'static,
) -> Result<T> {
    unblock(move || f().map_err(err)).await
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
#[derive(uniffi::Record)]
pub struct SyncResult {
    pub received: u32,
    pub sent: u32,
    /// The server did not take them, because of the rights there. They stay on this device.
    pub refused: u32,
    /// What came goes on being there, and the next sync goes on from here.
    pub cancelled: bool,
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
    pub entries: f64,
    pub bytes: f64,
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
    /// What `deviceCode` says there.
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
/// Somebody who asks to join.
#[derive(uniffi::Record)]
pub struct JoinRequest {
    pub id: String,
    pub name: String,
    pub device: String,
    /// To compare with what their device shows, unless `isProven`.
    pub code: String,
    /// It came through the link of this very person.
    pub is_proven: bool,
    /// It names the person at this device, who can add it without an administrator: `addOwnDevice`.
    pub is_own_name: bool,
    /// Why it cannot be accepted. Empty if it can.
    pub problems: Vec<String>,
}
fn join_request(r: mindoodb_core::app::JoinRequest) -> JoinRequest {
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
fn own_devices(found: Vec<mindoodb_core::app::OwnDevice>) -> Vec<OwnDevice> {
    found.into_iter().map(|d| OwnDevice { id: d.id, label: d.label, code: d.code }).collect()
}

/// Changes of a database or on the server, until `stop`.
#[derive(uniffi::Object)]
pub struct Changes {
    news: Receiver<()>,
    source: Mutex<Option<Source>>,
}
#[allow(dead_code)] // It tells as long as it exists.
enum Source {
    Watch(watch::Watch),
    Server(live::Subscription),
}
struct Tell(Sender<()>);
impl Tell {
    fn changed(&self) {
        // Room for one: whoever is told once looks at everything that changed so far.
        let _ = self.0.try_send(());
    }
}
impl Changes {
    fn new(source: impl FnOnce(Tell) -> anyhow::Result<Source>) -> anyhow::Result<Arc<Self>> {
        let (tell, news) = async_channel::bounded(1);
        let new = Arc::new(Self { news, source: Mutex::new(Some(source(Tell(tell))?)) });
        remember(Arc::downgrade(&new) as Weak<dyn Follower>);
        Ok(new)
    }
}
impl Follower for Changes {
    fn end(&self) {
        self.news.close();
        drop(self.source.lock().unwrap_or_else(|e| e.into_inner()).take());
    }
}
/// What others send to whoever uses a database right now.
#[derive(uniffi::Object)]
pub struct Messages {
    news: Receiver<String>,
    source: Mutex<Option<live::Subscription>>,
}
/// So many can wait. Whoever does not even fetch those does not need more.
const WAITING_MESSAGES: usize = 1000;
impl Messages {
    fn new(source: impl FnOnce(Sender<String>) -> anyhow::Result<live::Subscription>) -> anyhow::Result<Arc<Self>> {
        let (tell, news) = async_channel::bounded(WAITING_MESSAGES);
        let new = Arc::new(Self { news, source: Mutex::new(Some(source(tell)?)) });
        remember(Arc::downgrade(&new) as Weak<dyn Follower>);
        Ok(new)
    }
}
impl Follower for Messages {
    fn end(&self) {
        self.news.close();
        drop(self.source.lock().unwrap_or_else(|e| e.into_inner()).take());
    }
}
#[uniffi::export]
impl Messages {
    /// Waits for the next one: a JSON object with `from`, `kind`, `data` and `at`. None after `stop`.
    pub async fn next(&self) -> Option<String> {
        self.news.recv().await.ok()
    }
    pub async fn stop(&self) {
        self.news.close();
        let source = self.source.lock().unwrap_or_else(|e| e.into_inner()).take();
        unblock(move || drop(source)).await;
    }
}

trait Follower: Send + Sync {
    fn end(&self);
}
static FOLLOWED: Mutex<Vec<Weak<dyn Follower>>> = Mutex::new(vec![]);
fn remember(new: Weak<dyn Follower>) {
    let mut all = FOLLOWED.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|c| c.strong_count() > 0);
    all.push(new);
}

/// Ends all `Changes` and `Messages`. For the start of the JavaScript: when an app loads it again, this library
/// stays, and with it threads and connections that nobody can stop any more.
#[uniffi::export]
pub fn end_all_changes() {
    let all = std::mem::take(&mut *FOLLOWED.lock().unwrap_or_else(|e| e.into_inner()));
    // Ending one can take a moment, and the app is starting.
    std::thread::spawn(move || all.iter().filter_map(Weak::upgrade).for_each(|c| c.end()));
}
#[uniffi::export]
impl Changes {
    /// Waits for something new. False after `stop`.
    pub async fn next(&self) -> bool {
        self.news.recv().await.is_ok()
    }
    pub async fn stop(&self) {
        self.news.close();
        let source = self.source.lock().unwrap_or_else(|e| e.into_inner()).take();
        unblock(move || drop(source)).await;
    }
}

/// A sync that is running.
#[derive(uniffi::Object)]
pub struct SyncRun {
    steps: Receiver<SyncProgress>,
    end: Receiver<Result<SyncResult>>,
}
#[uniffi::export]
impl SyncRun {
    /// The newest step. None at the end.
    pub async fn next(&self) -> Option<SyncProgress> {
        self.steps.recv().await.ok()
    }
    /// Once.
    pub async fn result(&self) -> Result<SyncResult> {
        self.end.recv().await.map_err(|_| err(anyhow::anyhow!("the sync broke off")))?
    }
}

/// A file that is open for reading anywhere in it.
#[derive(uniffi::Object)]
pub struct FileReader(Arc<app::FileReader>);
#[uniffi::export]
impl FileReader {
    pub fn size(&self) -> f64 {
        self.0.size() as f64
    }
    /// At most `length` bytes from `start` on: fewer at the end of the file, none behind it.
    pub async fn read(&self, start: f64, length: f64) -> Result<Vec<u8>> {
        let file = self.0.clone();
        aside(move || file.read(start as u64, length as u64)).await
    }
}
/// A place in a view, which moves. Requests and answers are JSON.
#[derive(uniffi::Object)]
pub struct ViewWalk(Arc<app::Walk>);
#[uniffi::export]
impl ViewWalk {
    pub async fn ask(&self, request: String) -> Result<String> {
        let walk = self.0.clone();
        aside(move || walk.ask(&request)).await
    }
}
/// Takes a file piece by piece. Without `finish` nothing of it stays.
#[derive(uniffi::Object)]
pub struct FileWriter(Arc<app::FileWriter>);
#[uniffi::export]
impl FileWriter {
    pub async fn write(&self, bytes: Vec<u8>) -> Result<()> {
        let file = self.0.clone();
        aside(move || file.write(bytes)).await
    }
    /// Returns the id of the file.
    pub async fn finish(&self) -> Result<String> {
        let file = self.0.clone();
        aside(move || file.finish()).await
    }
    pub async fn cancel(&self) {
        let file = self.0.clone();
        unblock(move || file.cancel()).await;
    }
}

/// For a device where nobody types one: to be kept in its keychain.
#[uniffi::export]
pub fn new_password() -> String {
    mindoodb_core::crypto::random::<32>().iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether there is a tenant in this directory.
#[uniffi::export]
pub async fn has_tenant(dir: String) -> bool {
    unblock(move || App::is_in(Path::new(&dir))).await
}
/// Deletes what a tenant left in this directory, without its password. Nobody may have it open.
#[uniffi::export]
pub async fn delete_at(dir: String) -> Result<()> {
    aside(move || App::delete_at(Path::new(&dir))).await
}
/// Before there is a tenant in this directory.
#[uniffi::export]
pub async fn set_storage(dir: String, storage: Storage) -> Result<()> {
    let storage = match storage {
        Storage::Encrypted => store::Storage::Encrypted,
        Storage::Plain => store::Storage::Plain,
        Storage::Files => store::Storage::Files,
    };
    aside(move || App::set_storage(Path::new(&dir), storage)).await
}
/// Asks to be let into a tenant. Returns a code to compare with the administrator. Then `enter`
/// until it returns something.
#[uniffi::export]
pub async fn ask_to_join(dir: String, link: String, name: String, password: String, device: String) -> Result<String> {
    aside(move || App::ask_to_join(Path::new(&dir), &link, &name, &password, &device)).await
}
/// The same without a link. Returns a text for another device that can let this one in.
#[uniffi::export]
pub async fn request_to_join(dir: String, name: String, password: String, device: String) -> Result<String> {
    aside(move || App::request_to_join(Path::new(&dir), &name, &password, &device)).await
}
/// That text, as long as it is waiting.
#[uniffi::export]
pub async fn waiting_request(dir: String) -> Result<Option<String>> {
    aside(move || App::waiting_request(Path::new(&dir))).await
}
/// The code of a request that is still waiting.
#[uniffi::export]
pub async fn waiting_code(dir: String) -> Result<Option<String>> {
    aside(move || App::waiting(Path::new(&dir))).await
}
/// Founds a tenant that is only on this device. Its id is made here; `label` is for people.
#[uniffi::export]
pub async fn create_tenant(dir: String, label: String, name: String, password: String) -> Result<Arc<Mindoo>> {
    Ok(Mindoo::of(aside(move || App::create(Path::new(&dir), &label, &name, &password)).await?))
}
#[uniffi::export]
pub async fn open_tenant(dir: String, password: String) -> Result<Arc<Mindoo>> {
    Ok(Mindoo::of(aside(move || App::open(Path::new(&dir), &password)).await?))
}
/// So many seconds the server wants to be left alone, see `App::seconds_to_wait`.
#[uniffi::export]
pub fn seconds_to_wait(dir: String) -> Option<u32> {
    placed(|| App::seconds_to_wait(Path::new(&dir)))
}
/// Gets what is new without a password, see `App::fetch_in_background`.
#[uniffi::export]
pub async fn fetch_in_background(dir: String, key: String, files: bool, seconds: Option<u32>) -> Result<FetchResult> {
    aside(move || App::fetch_in_background(Path::new(&dir), &key, &fetch_options(files, seconds)).map(fetched)).await
}
/// Ends the one that is running.
#[uniffi::export]
pub fn cancel_fetching(dir: String) {
    placed(|| App::cancel_fetching(Path::new(&dir)))
}
/// None as long as nobody let this device in. After `requestToJoin` it needs the server.
#[uniffi::export]
pub async fn enter(dir: String, password: String, server: Option<String>) -> Result<Option<Arc<Mindoo>>> {
    Ok(aside(move || App::enter(Path::new(&dir), &password, server.as_deref())).await?.map(Mindoo::of))
}
/// Makes this device one of somebody who has lost theirs. `help` is `[{ "text", "password" }]`, see `App::recover`.
#[uniffi::export]
pub async fn recover(dir: String, password: String, device: String, help: String, server: Option<String>) -> Result<Option<Arc<Mindoo>>> {
    let back = move || App::recover_with(Path::new(&dir), &password, &device, &help, server.as_deref());
    Ok(aside(back).await?.map(Mindoo::of))
}
/// What guests do with a link, see `App::guest`.
#[uniffi::export]
pub async fn guest(request: String) -> Result<String> {
    aside(move || App::guest(&request)).await
}

#[derive(uniffi::Object)]
pub struct Mindoo(Arc<App>);
impl Mindoo {
    fn of(app: App) -> Arc<Self> {
        Arc::new(Self(Arc::new(app)))
    }
}

/// Methods whose work is done aside.
macro_rules! aside {
    ($($(#[$doc:meta])* $name:ident($($arg:ident: $type:ty),*) -> $result:ty = |$app:ident| $work:expr;)*) => {
        #[uniffi::export]
        impl Mindoo {
            $($(#[$doc])* pub async fn $name(&self, $($arg: $type),*) -> Result<$result> {
                let $app = self.0.clone();
                aside(move || $work).await
            })*
        }
    };
}
aside! {
    /// What people call the tenant.
    label() -> String = |app| app.label();
    /// `fields` is a JSON object. Returns the id.
    create_doc(db: String, fields: String) -> String = |app| app.create_doc(&db, &fields);
    /// As JSON.
    doc(db: String, id: String) -> Option<String> = |app| app.doc(&db, &id);
    /// Sets these fields and leaves the others alone. `null` takes one away.
    update_doc(db: String, id: String, fields: String) -> () = |app| app.update_doc(&db, &id, &fields);
    /// Inside of fields, parts of texts and lists, as `applyDocumentUpdate` in TypeScript has it.
    change_doc(db: String, id: String, update: String) -> () = |app| app.change_doc(&db, &id, &update);
    /// The same for many documents, with few writes: `[{ "id": .., "update": .. }]`. Returns `{ "changed": .., "skipped": .. }`.
    change_docs(db: String, updates: String) -> String = |app| app.change_docs(&db, &updates);
    /// Several steps as one change, a list of `{ "do": "set", "field": .., .. }`. `since` is the
    /// version of a `text` that somebody had on the screen.
    edit_doc(db: String, id: String, steps: String, since: Option<String>) -> () =
        |app| app.edit_doc(&db, &id, &steps, since.as_deref());
    /// `{ "text": .., "spans": [..], "version": .. }` of a field, whose name or path is JSON.
    text(db: String, id: String, field: String) -> Option<String> = |app| app.text(&db, &id, &field);
    delete_doc(db: String, id: String) -> () = |app| app.delete_doc(&db, &id);
    undelete_doc(db: String, id: String) -> () = |app| app.undelete_doc(&db, &id);
    /// For many documents: a JSON list of their ids. Returns the same as `change_docs`.
    undelete_docs(db: String, ids: String) -> String = |app| app.undelete_docs(&db, &ids);
    /// Changes that stay on this device until someone has looked at them. Its databases have the
    /// names `draft:ID/NAME`. Returns the id.
    create_draft(label: Option<String>) -> String = |app| app.create_draft(label.as_deref());
    /// `[{ "id", "createdAt", "label", "databases" }]`
    drafts() -> String = |app| app.drafts();
    /// What a draft changed, by database.
    draft_changes(draft: String, db: Option<String>) -> String = |app| app.draft_changes(&draft, db.as_deref());
    /// The fields of a document that differ from the live one.
    draft_diff(draft: String, db: String, id: String) -> String = |app| app.draft_diff(&draft, &db, &id);
    /// All of it, a database or some of its documents.
    commit_draft(draft: String, db: Option<String>, docs: Option<Vec<String>>) -> String =
        |app| app.commit_draft(&draft, db.as_deref(), docs.as_deref());
    discard_draft(draft: String, db: Option<String>, docs: Option<Vec<String>>) -> () =
        |app| app.discard_draft(&draft, db.as_deref(), docs.as_deref());
    /// A query and its result as JSON, as `queryDocuments` in TypeScript has them.
    query(db: String, query: String) -> String = |app| app.query(&db, &query);
    /// The documents that changed after a place, each once and as it is now.
    /// `{ "docs": [..], "next": place, "more": whether there is more now }`
    changes_since(db: String, after: Option<String>, limit: u32) -> String =
        |app| app.changes_since(&db, after.as_deref(), limit as usize);
    /// Totals by groups.
    aggregate(db: String, query: String) -> String = |app| app.aggregate(&db, &query);
    /// A page of documents below categories, with totals. The rows stay on this device, so the
    /// next page is quick. `{ "rows": [..], "next": place or null }`
    view(db: String, design: String, page: String) -> String =
        |app| app.view(&db, &design, &page);
    /// Brings a view up to date for about so many milliseconds and tells how far it is: `{ "phase", "source", "processed",
    /// "total", "done" }`. The next call goes on, also after a restart.
    update_view(db: String, design: String, milliseconds: u32) -> String =
        |app| app.update_view(&db, &design, milliseconds);
    /// `options` is `{}` or has `category`, `only`, `ids` or `merge`.
    walk(db: String, design: String, options: String) -> Arc<ViewWalk> =
        |app| app.walk(&db, &design, &options).map(|w| Arc::new(ViewWalk(Arc::new(w))));
    /// Fields inside of others that queries can ask for on this device, and indexes:
    /// `{ "include": ["address.city"], "indexes": [["lat", "lng"]] }`. To be said at each start.
    set_fields(db: String, config: String) -> () = |app| app.set_fields(&db, &config);
    /// Which fields can be searched on this device, `{}` for all. To be said at each start.
    set_search(db: String, config: String) -> () = |app| app.set_search(&db, &config);
    /// The best documents first.
    search(db: String, words: String, limit: u32) -> String = |app| app.search(&db, &words, limit as usize);
    /// The changes of a document, the oldest first. `{ "changes": [..], "next": number or null }`
    history(db: String, id: String, from: u32, limit: u32) -> String = |app| app.history(&db, &id, from as usize, limit as usize);
    /// The document as it was after a change.
    doc_after(db: String, id: String, change: String) -> Option<String> = |app| app.doc_after(&db, &id, &change);
    restore_doc(db: String, id: String, change: String) -> () = |app| app.restore_doc(&db, &id, &change);
    files(db: String, id: String) -> String = |app| app.files(&db, &id);
    /// Returns the id of the file.
    add_file(db: String, id: String, name: String, mime_type: String, bytes: Vec<u8>) -> String =
        |app| app.add_file(&db, &id, &name, &mime_type, &bytes);
    /// For files of any size. Returns the id of the file.
    add_file_from(db: String, id: String, name: String, mime_type: String, path: String) -> String =
        |app| app.add_file_from(&db, &id, &name, &mime_type, &PathBuf::from(path));
    file(db: String, id: String, file: String) -> Vec<u8> = |app| app.file(&db, &id, &file);
    /// Bytes `start..end`.
    file_range(db: String, id: String, file: String, start: f64, end: f64) -> Vec<u8> =
        |app| app.file_range(&db, &id, &file, start as u64, end as u64);
    /// Writes a file of a document to `path`.
    save_file(db: String, id: String, file: String, path: String) -> () =
        |app| app.save_file(&db, &id, &file, &PathBuf::from(path));
    open_file(db: String, id: String, file: String) -> Arc<FileReader> =
        |app| app.open_file(&db, &id, &file).map(|f| Arc::new(FileReader(Arc::new(f))));
    /// For a file that comes piece by piece.
    write_file(db: String, id: String, name: String, mime_type: String) -> Arc<FileWriter> =
        |app| app.write_file(&db, &id, &name, &mime_type).map(|f| Arc::new(FileWriter(Arc::new(f))));
    /// For more at the end of a file.
    append_file(db: String, id: String, file: String) -> Arc<FileWriter> =
        |app| app.append_file(&db, &id, &file).map(|f| Arc::new(FileWriter(Arc::new(f))));
    remove_file(db: String, id: String, file: String) -> () = |app| app.remove_file(&db, &id, &file);
    /// Of this device. The databases stay as they are.
    change_password(old: String, next: String) -> () = |app| app.change_password(&old, &next);
    /// Puts the tenant on a server. `user` is the identity file of somebody who may create tenants
    /// there, with its password.
    publish(url: String, user: Option<String>, password: Option<String>) -> () =
        |app| app.publish(&url, user.as_deref().map(|u| (u, password.as_deref().unwrap_or_default())));
    /// A link with which people can ask to join, or only that person.
    invite(label: Option<String>, days: u32, person: Option<String>) -> String =
        |app| app.invite(label.as_deref(), days, person.as_deref());
    join_requests() -> Vec<JoinRequest> = |app| app.join_requests().map(|found| found.into_iter().map(join_request).collect());
    /// What another device returned from `requestToJoin`.
    read_request(text: String) -> JoinRequest = |app| app.read_request(&text).map(join_request);
    decide_join_request(id: String, accept: bool) -> () = |app| app.decide_join_request(&id, accept);
    /// Whether this device has the keys of its person. A second device has them once it was
    /// approved on the first one.
    is_approved() -> bool = |app| app.is_approved();
    /// Devices of the same person that are not approved yet, after a sync.
    waiting_devices() -> Vec<OwnDevice> = |app| app.waiting_devices().map(own_devices);
    /// For `fetchInBackground`. `old` is made to last longer.
    fetch_key(old: Option<String>) -> String = |app| app.fetch_key(old.as_deref());
    stop_fetching() -> () = |app| app.stop_fetching();
    /// The databases that this device has something of.
    databases() -> Vec<LocalDatabase> = |app| app.databases().map(|all| all.into_iter().map(local).collect());
    /// Only from this device. Fails if there are changes that are not on the server, unless `unsentToo`.
    delete_database(db: String, unsent_too: bool) -> () = |app| app.delete_database(&db, unsent_too);
    /// All of the tenant, only from this device. Nothing works with this object afterwards.
    delete_tenant(anyway: bool) -> () = |app| app.delete_tenant(anyway);
    /// Whether this device may add others of the same person.
    can_add_devices() -> bool = |app| app.can_add_devices();
    /// Lets another device of the same person in. `request` is what `requestToJoin` returned there.
    add_own_device(request: String) -> () = |app| app.add_own_device(&request);
    /// Those that were added like that.
    own_devices() -> Vec<OwnDevice> = |app| app.own_devices().map(own_devices);
    remove_own_device(id: String) -> () = |app| app.remove_own_device(&id);
    /// The other device learns of it after a sync on both.
    decide_device(id: String, approve: bool) -> () = |app| app.decide_device(&id, approve);
    /// Who may read a document, copies, conflicts and words in files: `{ "do": "readers", "id" }` and
    /// others, see `App::documents` in the core.
    documents(db: String, request: String) -> String = |app| app.documents(&db, &request);
    /// Documents with their history and files. Not encrypted.
    export_docs(db: String, docs: Vec<String>) -> Vec<u8> = |app| app.export_docs(&db, &docs);
    /// Returns the ids of the documents.
    import_docs(db: String, archive: Vec<u8>) -> Vec<String> = |app| app.import_docs(&db, &archive);
    /// People, groups and rights: `{ "do": "members" }` and others, see `App::manage` in the core.
    manage(request: String) -> String = |app| app.manage(&request);
    /// When the app goes to the background.
    pause() -> () = |app| app.pause();
    /// Of this database.
    changes(db: String) -> Arc<Changes> =
        |app| Changes::new(|tell| app.watch(&db, move || tell.changed()).map(Source::Watch));
    /// Of what a query shows, also from other databases.
    query_changes(db: String, query: String) -> Arc<Changes> =
        |app| Changes::new(|tell| app.watch_query(&db, &query, move || tell.changed()).map(Source::Watch));
    /// Of what a view shows.
    view_changes(db: String, design: String) -> Arc<Changes> =
        |app| Changes::new(|tell| app.watch_view(&db, &design, move || tell.changed()).map(Source::Watch));
    /// From now on other devices of the tenant can sync with this one. They learn about it by the
    /// next sync. `label` is what people call this device.
    start_direct(reach: Reach, label: String) -> () = |app| mdb_iroh::start(&app, reach.into(), &label);
    /// The others, as far as this one knows by its last sync.
    devices() -> Vec<Device> = |app| app.devices().map(|all| all.into_iter().map(Device::from).collect());
    /// Something is new on the server, or the connection is back: time for a sync.
    server_changes() -> Arc<Changes> =
        |app| Changes::new(|tell| app.follow_server(move || tell.changed()).map(Source::Server));
    /// What others send to whoever uses this database right now. `App::documents` sends it.
    live_messages(db: String, key: Option<String>) -> Arc<Messages> =
        |app| Messages::new(|tell| app.follow_live(&db, key.as_deref(), move |m| _ = tell.try_send(m.json())));
}

#[uniffi::export]
impl Mindoo {
    pub fn tenant_id(&self) -> String {
        self.0.tenant().id().into()
    }
    pub async fn server(&self) -> Option<String> {
        let app = self.0.clone();
        unblock(move || app.server()).await
    }
    pub fn is_admin(&self) -> bool {
        self.0.is_admin()
    }
    /// For comparing before this device is approved on another one.
    pub fn device_code(&self) -> String {
        self.0.device_code()
    }
    pub async fn stop_direct(&self) {
        let app = self.0.clone();
        unblock(move || app.stop_direct()).await
    }
    pub fn is_direct(&self) -> bool {
        self.0.is_direct()
    }
    /// Starts one with the server, or with a device: these databases and those that are here.
    pub fn sync(&self, device: Option<String>, dbs: Vec<String>) -> Arc<SyncRun> {
        let (tell, steps) = async_channel::bounded(1);
        let (finish, end) = async_channel::bounded(1);
        let app = self.0.clone();
        unblock(move || {
            // Whoever is slow to ask misses steps in between, but not the last one.
            let progressed = |p: app::SyncProgress| {
                let step = SyncProgress {
                    fraction: p.fraction,
                    database: p.db,
                    is_files: p.files,
                    is_sending: p.sending,
                    entries: p.entries as f64,
                    bytes: p.bytes as f64,
                };
                let _ = tell.force_send(step);
            };
            let dbs = dbs.iter().map(String::as_str).collect::<Vec<_>>();
            let ended = match device {
                Some(id) => app.sync_device(&id, &dbs, &progressed),
                None => app.sync_with(&dbs, &progressed),
            };
            let result = |s: app::Synced| SyncResult {
                received: s.received as u32,
                sent: s.sent as u32,
                refused: s.refused as u32,
                cancelled: s.cancelled,
            };
            let _ = finish.try_send(ended.map(result).map_err(err));
        })
        .detach();
        Arc::new(SyncRun { steps, end })
    }
    /// Ends the sync that is running after the batches that are on their way.
    pub fn cancel_sync(&self) {
        self.0.cancel_sync();
    }
}
