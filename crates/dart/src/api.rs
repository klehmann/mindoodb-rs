//! `core::app` for Dart by flutter_rust_bridge. Calls run on worker threads, so they do not
//! block the isolate. `lib/src/tenant.dart` is what apps use.
use crate::frb_generated::StreamSink;
use flutter_rust_bridge::frb;
use mindoodb_core::app::{self, App};
use mindoodb_core::error;
use mindoodb_core::live::Subscription;
use mindoodb_core::store;
use mindoodb_core::watch::Watch;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

flutter_rust_bridge::for_generated::lazy_static! {
    /// The generated code takes this instead of its own.
    #[frb(ignore)]
    pub static ref FLUTTER_RUST_BRIDGE_HANDLER: crate::handler::Placed = Default::default();
}

/// What went wrong. `ErrorKind.of` in `lib/src/errors.dart` makes something of `kind_name`.
#[frb(dart_code = "@override\nString toString() => message;")]
pub struct MindooException {
    /// For people.
    pub message: String,
    /// One of `ErrorKind`, by its name in the core.
    pub kind_name: String,
    /// Seconds the server wants to be left alone.
    pub wait: Option<f64>,
    /// Wrong PINs that are left.
    pub attempts_left: Option<u32>,
    pub is_locked: bool,
}
type Result<T> = std::result::Result<T, MindooException>;
fn failed(e: &anyhow::Error) -> MindooException {
    let info = error::info(e);
    MindooException {
        message: format!("{e:#}"),
        kind_name: info.kind.name().into(),
        wait: info.retry_after.map(|w| w.as_secs_f64()),
        attempts_left: info.attempts_left,
        is_locked: info.is_locked,
    }
}
fn err(e: impl Into<anyhow::Error>) -> MindooException {
    failed(&e.into())
}

#[frb(opaque)]
pub struct Mindoo(Arc<App>, Mutex<Followed>);
/// None for a name that was let go before it was there.
type Followed = HashMap<String, Option<Source>>;

pub struct SyncResult {
    pub received: u32,
    pub sent: u32,
    /// The server did not take them, because of the rights there. They stay on this device.
    pub refused: u32,
    /// What came goes on being there, and the next sync goes on from here.
    pub cancelled: bool,
}
/// How far a sync is.
pub struct SyncProgress {
    /// Of all databases, from 0 to 1.
    pub fraction: f64,
    /// Which one it is at.
    pub database: String,
    /// Its files, not its documents.
    pub is_files: bool,
    pub is_sending: bool,
    /// Transferred so far.
    pub entries: i64,
    pub bytes: i64,
}
/// One of them.
pub struct SyncEvent {
    pub progress: Option<SyncProgress>,
    pub done: Option<SyncResult>,
}
/// What `fetch_in_background` brought.
pub struct FetchResult {
    /// Those with something new.
    pub databases: Vec<FetchedDatabase>,
    /// False if it was ended early. The next one goes on from there.
    pub complete: bool,
}
pub struct FetchedDatabase {
    pub name: String,
    /// New versions of documents, among them deletions.
    pub changes: u32,
    /// Parts of files.
    pub files: u32,
}
/// A database of which there is something on this device.
pub struct LocalDatabase {
    pub name: String,
    /// So many changes of documents and files are not on the server, also those in drafts.
    pub unsent: u32,
}
/// Another device of the person at this one.
pub struct OwnDevice {
    pub id: String,
    pub label: String,
    /// What `deviceCode` says there.
    pub code: String,
}
/// Somebody who asks to join.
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
/// How entries are kept. The keys and what is derived from documents are encrypted in any case.
pub enum Storage {
    /// In encrypted SQLite files, which is the default.
    Encrypted,
    /// In SQLite files that MindooDB for Node.js can use too. Others can read who wrote when,
    /// but no content.
    Plain,
    /// The same as single files.
    Files,
}
/// Another device of the tenant.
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
/// Tells about changes as long as it exists.
#[allow(dead_code)]
enum Source {
    Here(Watch),
    Server(Subscription),
}

/// Whether there is a tenant in this directory.
#[frb(sync)]
pub fn has_tenant(dir: String) -> bool {
    App::is_in(Path::new(&dir))
}
/// Deletes what a tenant left in this directory, without its password. Nobody may have it open.
pub fn delete_at(dir: String) -> Result<()> {
    App::delete_at(Path::new(&dir)).map_err(err)
}
/// Before there is a tenant in this directory.
pub fn set_storage(dir: String, storage: Storage) -> Result<()> {
    let storage = match storage {
        Storage::Encrypted => store::Storage::Encrypted,
        Storage::Plain => store::Storage::Plain,
        Storage::Files => store::Storage::Files,
    };
    App::set_storage(Path::new(&dir), storage).map_err(err)
}
pub fn ask_to_join(dir: String, link: String, name: String, password: String, device: String) -> Result<String> {
    App::ask_to_join(Path::new(&dir), &link, &name, &password, &device).map_err(err)
}
pub fn request_to_join(dir: String, name: String, password: String, device: String) -> Result<String> {
    App::request_to_join(Path::new(&dir), &name, &password, &device).map_err(err)
}
pub fn waiting_request(dir: String) -> Result<Option<String>> {
    App::waiting_request(Path::new(&dir)).map_err(err)
}
pub fn waiting_code(dir: String) -> Result<Option<String>> {
    App::waiting(Path::new(&dir)).map_err(err)
}
#[frb(sync)]
pub fn seconds_to_wait(dir: String) -> Option<u32> {
    App::seconds_to_wait(Path::new(&dir))
}
/// Gets what is new without a password, see `App::fetch_in_background`.
pub fn fetch_in_background(dir: String, key: String, files: bool, seconds: Option<u32>) -> Result<FetchResult> {
    App::fetch_in_background(Path::new(&dir), &key, &fetch_options(files, seconds)).map(fetched).map_err(err)
}
/// Ends the one that is running.
#[frb(sync)]
pub fn cancel_fetching(dir: String) {
    App::cancel_fetching(Path::new(&dir));
}
pub fn enter(dir: String, password: String, server: Option<String>) -> Result<Option<Mindoo>> {
    Ok(App::enter(Path::new(&dir), &password, server.as_deref()).map_err(err)?.map(Mindoo::of))
}
/// Makes this device one of somebody who has lost theirs. `help` is `[{ "text", "password" }]`, see `App::recover`.
pub fn recover(dir: String, password: String, device: String, help: String, server: Option<String>) -> Result<Option<Mindoo>> {
    Ok(App::recover_with(Path::new(&dir), &password, &device, &help, server.as_deref()).map_err(err)?.map(Mindoo::of))
}
/// What guests do with a link, see `App::guest`.
pub fn guest(request: String) -> Result<String> {
    App::guest(&request).map_err(err)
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
fn own_device(d: mindoodb_core::app::OwnDevice) -> OwnDevice {
    OwnDevice { id: d.id, label: d.label, code: d.code }
}

#[frb(opaque)]
pub struct FileReader(app::FileReader);
impl FileReader {
    #[frb(sync)]
    pub fn size(&self) -> i64 {
        self.0.size() as i64
    }
    pub fn read(&self, start: i64, length: i64) -> Result<Vec<u8>> {
        self.0.read(u64::try_from(start).map_err(err)?, u64::try_from(length).map_err(err)?).map_err(err)
    }
}
#[frb(opaque)]
pub struct ViewWalk(app::Walk);
impl ViewWalk {
    pub fn ask(&self, request: String) -> Result<String> {
        self.0.ask(&request).map_err(err)
    }
}
#[frb(opaque)]
pub struct FileWriter(app::FileWriter);
impl FileWriter {
    pub fn write(&self, bytes: Vec<u8>) -> Result<()> {
        self.0.write(bytes).map_err(err)
    }
    pub fn finish(&self) -> Result<String> {
        self.0.finish().map_err(err)
    }
    pub fn cancel(&self) {
        self.0.cancel();
    }
}

impl Mindoo {
    fn of(app: App) -> Self {
        Self(Arc::new(app), Mutex::default())
    }
    fn follow(&self, name: String, changes: &StreamSink<bool>, source: anyhow::Result<Source>) {
        match source {
            Ok(s) => {
                if self.hold(name, s) {
                    _ = changes.add(false);
                }
            }
            Err(e) => _ = changes.add_error(failed(&e)),
        }
    }
    /// False if it was over before it began.
    fn hold(&self, name: String, source: Source) -> bool {
        let mut followed = self.1.lock().unwrap();
        let is_wanted = followed.remove(&name).is_none();
        if is_wanted {
            followed.insert(name, Some(source));
        }
        is_wanted
    }
    /// Until `unfollow` with the same name, which has to be a new one. `false` comes first, once no
    /// change is missed any more.
    pub fn watch(&self, name: String, db: String, changes: StreamSink<bool>) {
        let sink = changes.clone();
        self.follow(name, &changes, self.0.watch(&db, move || _ = sink.add(true)).map(Source::Here));
    }
    /// The same for what a query shows, also from other databases.
    pub fn watch_query(&self, name: String, db: String, query: String, changes: StreamSink<bool>) {
        let sink = changes.clone();
        self.follow(name, &changes, self.0.watch_query(&db, &query, move || _ = sink.add(true)).map(Source::Here));
    }
    /// The same for a view.
    pub fn watch_view(&self, name: String, db: String, design: String, changes: StreamSink<bool>) {
        let sink = changes.clone();
        self.follow(name, &changes, self.0.watch_view(&db, &design, move || _ = sink.add(true)).map(Source::Here));
    }
    /// From now on other devices of the tenant can sync with this one. They learn about it by the
    /// next sync. `label` is what people call this device.
    pub fn start_direct(&self, reach: Reach, label: String) -> Result<()> {
        mdb_iroh::start(&self.0, reach.into(), &label).map_err(err)
    }
    pub fn stop_direct(&self) {
        self.0.stop_direct();
    }
    #[frb(sync)]
    pub fn is_direct(&self) -> bool {
        self.0.is_direct()
    }
    /// The others, as far as this one knows by its last sync.
    pub fn devices(&self) -> Result<Vec<Device>> {
        Ok(self.0.devices().map_err(err)?.into_iter().map(Device::from).collect())
    }
    /// Tells when it is time for `syncNow`: something is new on the server, or the connection is
    /// back.
    pub fn follow_server(&self, name: String, changes: StreamSink<bool>) {
        let sink = changes.clone();
        self.follow(name, &changes, self.0.follow_server(move || _ = sink.add(true)).map(Source::Server));
    }
    /// What others send to whoever uses this database right now, each a JSON object with `from`, `kind`, `data` and `at`.
    /// `documents` sends it.
    pub fn follow_live(&self, name: String, db: String, key: Option<String>, messages: StreamSink<String>) {
        let sink = messages.clone();
        match self.0.follow_live(&db, key.as_deref(), move |m| _ = sink.add(m.json())) {
            Ok(s) => _ = self.hold(name, Source::Server(s)),
            Err(e) => _ = messages.add_error(e),
        }
    }
    #[frb(sync)]
    pub fn unfollow(&self, name: String) {
        let mut followed = self.1.lock().unwrap();
        if followed.remove(&name).is_none() {
            followed.insert(name, None);
        }
    }
    pub fn create(dir: String, label: String, name: String, password: String) -> Result<Mindoo> {
        App::create(Path::new(&dir), &label, &name, &password).map(Self::of).map_err(err)
    }
    pub fn open(dir: String, password: String) -> Result<Mindoo> {
        App::open(Path::new(&dir), &password).map(Self::of).map_err(err)
    }
    #[frb(sync)]
    pub fn tenant_id(&self) -> String {
        self.0.tenant().id().into()
    }
    pub fn label(&self) -> Result<String> {
        self.0.label().map_err(err)
    }
    #[frb(sync)]
    pub fn server(&self) -> Option<String> {
        self.0.server()
    }
    #[frb(sync)]
    pub fn is_admin(&self) -> bool {
        self.0.is_admin()
    }
    #[frb(sync)]
    pub fn device_code(&self) -> String {
        self.0.device_code()
    }
    pub fn create_doc(&self, db: String, fields: String) -> Result<String> {
        self.0.create_doc(&db, &fields).map_err(err)
    }
    pub fn doc(&self, db: String, id: String) -> Result<Option<String>> {
        self.0.doc(&db, &id).map_err(err)
    }
    pub fn update_doc(&self, db: String, id: String, fields: String) -> Result<()> {
        self.0.update_doc(&db, &id, &fields).map_err(err)
    }
    pub fn change_doc(&self, db: String, id: String, update: String) -> Result<()> {
        self.0.change_doc(&db, &id, &update).map_err(err)
    }
    pub fn change_docs(&self, db: String, updates: String) -> Result<String> {
        self.0.change_docs(&db, &updates).map_err(err)
    }
    pub fn delete_doc(&self, db: String, id: String) -> Result<()> {
        self.0.delete_doc(&db, &id).map_err(err)
    }
    pub fn edit_doc(&self, db: String, id: String, steps: String, since: Option<String>) -> Result<()> {
        self.0.edit_doc(&db, &id, &steps, since.as_deref()).map_err(err)
    }
    pub fn text(&self, db: String, id: String, field: String) -> Result<Option<String>> {
        self.0.text(&db, &id, &field).map_err(err)
    }
    /// Changes that stay on this device until someone has looked at them. Its databases have the
    /// names `draft:ID/NAME`. Returns the id.
    pub fn create_draft(&self, label: Option<String>) -> Result<String> {
        self.0.create_draft(label.as_deref()).map_err(err)
    }
    /// `[{ "id", "createdAt", "label", "databases" }]`
    pub fn drafts(&self) -> Result<String> {
        self.0.drafts().map_err(err)
    }
    /// What a draft changed, by database.
    pub fn draft_changes(&self, draft: String, db: Option<String>) -> Result<String> {
        self.0.draft_changes(&draft, db.as_deref()).map_err(err)
    }
    /// The fields of a document that differ from the live one.
    pub fn draft_diff(&self, draft: String, db: String, id: String) -> Result<String> {
        self.0.draft_diff(&draft, &db, &id).map_err(err)
    }
    /// All of it, a database or some of its documents.
    pub fn commit_draft(&self, draft: String, db: Option<String>, docs: Option<Vec<String>>) -> Result<String> {
        self.0.commit_draft(&draft, db.as_deref(), docs.as_deref()).map_err(err)
    }
    pub fn discard_draft(&self, draft: String, db: Option<String>, docs: Option<Vec<String>>) -> Result<()> {
        self.0.discard_draft(&draft, db.as_deref(), docs.as_deref()).map_err(err)
    }
    /// The documents that changed after a place, each once and as it is now.
    /// `{ "docs": [..], "next": place, "more": whether there is more now }`
    pub fn changes_since(&self, db: String, after: Option<String>, limit: u32) -> Result<String> {
        self.0.changes_since(&db, after.as_deref(), limit as usize).map_err(err)
    }
    pub fn undelete_doc(&self, db: String, id: String) -> Result<()> {
        self.0.undelete_doc(&db, &id).map_err(err)
    }
    pub fn undelete_docs(&self, db: String, ids: String) -> Result<String> {
        self.0.undelete_docs(&db, &ids).map_err(err)
    }
    pub fn query(&self, db: String, query: String) -> Result<String> {
        self.0.query(&db, &query).map_err(err)
    }
    pub fn aggregate(&self, db: String, query: String) -> Result<String> {
        self.0.aggregate(&db, &query).map_err(err)
    }
    pub fn view(&self, db: String, design: String, page: String) -> Result<String> {
        self.0.view(&db, &design, &page).map_err(err)
    }
    pub fn update_view(&self, db: String, design: String, milliseconds: u32) -> Result<String> {
        self.0.update_view(&db, &design, milliseconds).map_err(err)
    }
    pub fn set_fields(&self, db: String, config: String) -> Result<()> {
        self.0.set_fields(&db, &config).map_err(err)
    }
    pub fn set_search(&self, db: String, config: String) -> Result<()> {
        self.0.set_search(&db, &config).map_err(err)
    }
    pub fn search(&self, db: String, words: String, limit: u32) -> Result<String> {
        self.0.search(&db, &words, limit as usize).map_err(err)
    }
    pub fn history(&self, db: String, id: String, from: u32, limit: u32) -> Result<String> {
        self.0.history(&db, &id, from as usize, limit as usize).map_err(err)
    }
    pub fn doc_after(&self, db: String, id: String, change: String) -> Result<Option<String>> {
        self.0.doc_after(&db, &id, &change).map_err(err)
    }
    pub fn restore_doc(&self, db: String, id: String, change: String) -> Result<()> {
        self.0.restore_doc(&db, &id, &change).map_err(err)
    }
    pub fn files(&self, db: String, id: String) -> Result<String> {
        self.0.files(&db, &id).map_err(err)
    }
    pub fn add_file(&self, db: String, id: String, name: String, mime_type: String, bytes: Vec<u8>) -> Result<String> {
        self.0.add_file(&db, &id, &name, &mime_type, &bytes).map_err(err)
    }
    pub fn add_file_from(&self, db: String, id: String, name: String, mime_type: String, path: String) -> Result<String> {
        self.0.add_file_from(&db, &id, &name, &mime_type, Path::new(&path)).map_err(err)
    }
    pub fn file(&self, db: String, id: String, file: String) -> Result<Vec<u8>> {
        self.0.file(&db, &id, &file).map_err(err)
    }
    pub fn file_range(&self, db: String, id: String, file: String, start: i64, end: i64) -> Result<Vec<u8>> {
        self.0.file_range(&db, &id, &file, u64::try_from(start).map_err(err)?, u64::try_from(end).map_err(err)?).map_err(err)
    }
    pub fn save_file(&self, db: String, id: String, file: String, path: String) -> Result<()> {
        self.0.save_file(&db, &id, &file, Path::new(&path)).map_err(err)
    }
    pub fn walk(&self, db: String, design: String, options: String) -> Result<ViewWalk> {
        self.0.walk(&db, &design, &options).map(ViewWalk).map_err(err)
    }
    pub fn open_file(&self, db: String, id: String, file: String) -> Result<FileReader> {
        self.0.open_file(&db, &id, &file).map(FileReader).map_err(err)
    }
    pub fn write_file(&self, db: String, id: String, name: String, mime_type: String) -> Result<FileWriter> {
        self.0.write_file(&db, &id, &name, &mime_type).map(FileWriter).map_err(err)
    }
    pub fn append_file(&self, db: String, id: String, file: String) -> Result<FileWriter> {
        self.0.append_file(&db, &id, &file).map(FileWriter).map_err(err)
    }
    pub fn remove_file(&self, db: String, id: String, file: String) -> Result<()> {
        self.0.remove_file(&db, &id, &file).map_err(err)
    }
    /// `done` comes last, or an error.
    pub fn sync_now(&self, device: Option<String>, dbs: Vec<String>, events: StreamSink<SyncEvent>) {
        let tell = |p: app::SyncProgress| {
            let progress = Some(SyncProgress {
                fraction: p.fraction,
                database: p.db,
                is_files: p.files,
                is_sending: p.sending,
                entries: p.entries as i64,
                bytes: p.bytes as i64,
            });
            _ = events.add(SyncEvent { progress, done: None });
        };
        let dbs = dbs.iter().map(String::as_str).collect::<Vec<_>>();
        let ended = match device {
            Some(id) => self.0.sync_device(&id, &dbs, &tell),
            None => self.0.sync_with(&dbs, &tell),
        };
        _ = match ended {
            Ok(s) => {
                let done = Some(SyncResult {
                    received: s.received as u32,
                    sent: s.sent as u32,
                    refused: s.refused as u32,
                    cancelled: s.cancelled,
                });
                events.add(SyncEvent { progress: None, done })
            }
            Err(e) => events.add_error(failed(&e)),
        };
    }
    #[frb(sync)]
    pub fn cancel_sync(&self) {
        self.0.cancel_sync();
    }
    /// For `fetch_in_background`. `old` is made to last longer.
    pub fn fetch_key(&self, old: Option<String>) -> Result<String> {
        self.0.fetch_key(old.as_deref()).map_err(err)
    }
    pub fn stop_fetching(&self) -> Result<()> {
        self.0.stop_fetching().map_err(err)
    }
    pub fn change_password(&self, old: String, new: String) -> Result<()> {
        self.0.change_password(&old, &new).map_err(err)
    }
    pub fn publish(&self, url: String, user: Option<String>, password: Option<String>) -> Result<()> {
        self.0.publish(&url, user.as_deref().map(|u| (u, password.as_deref().unwrap_or_default()))).map_err(err)
    }
    pub fn invite(&self, label: Option<String>, days: u32, person: Option<String>) -> Result<String> {
        self.0.invite(label.as_deref(), days, person.as_deref()).map_err(err)
    }
    pub fn join_requests(&self) -> Result<Vec<JoinRequest>> {
        Ok(self.0.join_requests().map_err(err)?.into_iter().map(join_request).collect())
    }
    pub fn read_request(&self, text: String) -> Result<JoinRequest> {
        self.0.read_request(&text).map(join_request).map_err(err)
    }
    pub fn decide_join_request(&self, id: String, accept: bool) -> Result<()> {
        self.0.decide_join_request(&id, accept).map_err(err)
    }
    pub fn is_approved(&self) -> Result<bool> {
        self.0.is_approved().map_err(err)
    }
    pub fn waiting_devices(&self) -> Result<Vec<OwnDevice>> {
        Ok(self.0.waiting_devices().map_err(err)?.into_iter().map(own_device).collect())
    }
    pub fn databases(&self) -> Result<Vec<LocalDatabase>> {
        Ok(self.0.databases().map_err(err)?.into_iter().map(local).collect())
    }
    pub fn delete_database(&self, db: String, unsent_too: bool) -> Result<()> {
        self.0.delete_database(&db, unsent_too).map_err(err)
    }
    pub fn delete_tenant(&self, anyway: bool) -> Result<()> {
        self.0.delete_tenant(anyway).map_err(err)
    }
    pub fn can_add_devices(&self) -> Result<bool> {
        self.0.can_add_devices().map_err(err)
    }
    pub fn add_own_device(&self, request: String) -> Result<()> {
        self.0.add_own_device(&request).map_err(err)
    }
    pub fn own_devices(&self) -> Result<Vec<OwnDevice>> {
        Ok(self.0.own_devices().map_err(err)?.into_iter().map(own_device).collect())
    }
    pub fn remove_own_device(&self, id: String) -> Result<()> {
        self.0.remove_own_device(&id).map_err(err)
    }
    pub fn decide_device(&self, id: String, approve: bool) -> Result<()> {
        self.0.decide_device(&id, approve).map_err(err)
    }
    pub fn documents(&self, db: String, request: String) -> Result<String> {
        self.0.documents(&db, &request).map_err(err)
    }
    pub fn export_docs(&self, db: String, docs: Vec<String>) -> Result<Vec<u8>> {
        self.0.export_docs(&db, &docs).map_err(err)
    }
    pub fn import_docs(&self, db: String, archive: Vec<u8>) -> Result<Vec<String>> {
        self.0.import_docs(&db, &archive).map_err(err)
    }
    pub fn manage(&self, request: String) -> Result<String> {
        self.0.manage(&request).map_err(err)
    }
    pub fn pause(&self) -> Result<()> {
        self.0.pause().map_err(err)
    }
}
