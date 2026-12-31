//! `core::app` for the browser, for `bindings/web/src/worker.ts`. This thread does everything one
//! after the other, so a sync is done in parts, and other work gets its turn in between.
use crate::err;
use js_sys::{Array, Date, Function, Uint8Array, JSON};
use mindoodb_core::app::{App, Device, FileReader, Part, SyncProgress, SyncRun, Walk, With};
use mindoodb_core::watch::Watch;
use serde_json::json;
use std::cell::RefCell;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;
use wasm_bindgen::prelude::*;
use web_sys::{Blob, FileReaderSync};

type Js<T> = Result<T, JsValue>;

thread_local! {
    static CHANGED: RefCell<Function> = RefCell::default();
    static PROGRESS: RefCell<Function> = RefCell::default();
}
/// `changed` is called with the number of a watch, during a write: it may only take a note. The same
/// goes for `progress`, which gets JSON.
#[wasm_bindgen]
pub fn listen(changed: Function, progress: Function) {
    CHANGED.with(|f| f.replace(changed));
    PROGRESS.with(|f| f.replace(progress));
}

#[wasm_bindgen]
pub fn new_password() -> String {
    mindoodb_core::crypto::random::<32>().iter().map(|b| format!("{b:02x}")).collect()
}
#[wasm_bindgen]
pub fn has_tenant(dir: &str) -> bool {
    App::is_in(Path::new(dir))
}
#[wasm_bindgen]
pub fn ask_to_join(dir: &str, link: &str, name: &str, password: &str, device: &str) -> Js<String> {
    App::ask_to_join(Path::new(dir), link, name, password, device).map_err(err)
}
#[wasm_bindgen]
pub fn request_to_join(dir: &str, name: &str, password: &str, device: &str) -> Js<String> {
    App::request_to_join(Path::new(dir), name, password, device).map_err(err)
}
#[wasm_bindgen]
pub fn waiting_request(dir: &str) -> Js<Option<String>> {
    App::waiting_request(Path::new(dir)).map_err(err)
}
#[wasm_bindgen]
pub fn waiting_code(dir: &str) -> Js<Option<String>> {
    App::waiting(Path::new(dir)).map_err(err)
}
#[wasm_bindgen]
pub fn seconds_to_wait(dir: &str) -> Option<u32> {
    App::seconds_to_wait(Path::new(dir))
}
#[wasm_bindgen]
pub fn create_tenant(dir: &str, label: &str, name: &str, password: &str) -> Js<WebApp> {
    App::create(Path::new(dir), label, name, password).map(WebApp::of).map_err(err)
}
#[wasm_bindgen]
pub fn open_tenant(dir: &str, password: &str) -> Js<WebApp> {
    App::open(Path::new(dir), password).map(WebApp::of).map_err(err)
}
#[wasm_bindgen]
pub fn delete_at(dir: &str) -> Js<()> {
    App::delete_at(Path::new(dir)).map_err(err)
}
/// The app keeps the keys, see `App::open_with`.
#[wasm_bindgen]
pub fn open_with(dir: &str, keys: &str) -> Js<WebApp> {
    App::open_with(Path::new(dir), keys).map(WebApp::of).map_err(err)
}
#[wasm_bindgen]
pub fn enter(dir: &str, password: &str, server: Option<String>) -> Js<Option<WebApp>> {
    App::enter(Path::new(dir), password, server.as_deref()).map(|a| a.map(WebApp::of)).map_err(err)
}
#[wasm_bindgen]
pub fn recover(dir: &str, password: &str, device: &str, help: &str, server: Option<String>) -> Js<Option<WebApp>> {
    App::recover_with(Path::new(dir), password, device, help, server.as_deref()).map(|a| a.map(WebApp::of)).map_err(err)
}
/// What guests do with a link, see `App::guest`.
#[wasm_bindgen]
pub fn guest(request: &str) -> Js<String> {
    App::guest(request).map_err(err)
}

fn join_request(r: mindoodb_core::app::JoinRequest) -> serde_json::Value {
    json!({
        "id": r.id, "name": r.name, "device": r.device, "code": r.code, "isProven": r.is_proven, "isOwnName": r.is_own_name,
        "problems": r.problems,
    })
}
fn own_devices(all: Vec<mindoodb_core::app::OwnDevice>) -> serde_json::Value {
    all.into_iter().map(|d| json!({ "id": d.id, "label": d.label, "code": d.code })).collect()
}

/// What came from JavaScript.
trait Arg: Sized {
    fn of(v: JsValue) -> Option<Self>;
}
impl Arg for String {
    fn of(v: JsValue) -> Option<Self> {
        v.as_string()
    }
}
impl Arg for bool {
    fn of(v: JsValue) -> Option<Self> {
        v.as_bool()
    }
}
impl Arg for u32 {
    fn of(v: JsValue) -> Option<Self> {
        v.as_f64().map(|n| n as u32)
    }
}
impl Arg for u64 {
    fn of(v: JsValue) -> Option<Self> {
        v.as_f64().map(|n| n as u64)
    }
}
impl Arg for Vec<String> {
    fn of(v: JsValue) -> Option<Self> {
        v.dyn_into::<Array>().ok()?.iter().map(|s| s.as_string()).collect()
    }
}
impl Arg for Vec<u8> {
    fn of(v: JsValue) -> Option<Self> {
        Some(v.dyn_into::<Uint8Array>().ok()?.to_vec())
    }
}
impl Arg for BlobReader {
    fn of(v: JsValue) -> Option<Self> {
        Some(Self { blob: v.dyn_into().ok()?, at: 0., files: FileReaderSync::new().ok()? })
    }
}
impl<T: Arg> Arg for Option<T> {
    fn of(v: JsValue) -> Option<Self> {
        if v.is_undefined() || v.is_null() {
            Some(None)
        } else {
            T::of(v).map(Some)
        }
    }
}
/// What goes there.
trait Out {
    fn js(self) -> JsValue;
}
macro_rules! out {
    ($($t:ty),*) => { $(impl Out for $t { fn js(self) -> JsValue { self.into() } })* };
}
out!(String, bool, u32, WebWatch, WebFile, WebWalk);
impl Out for () {
    fn js(self) -> JsValue {
        JsValue::UNDEFINED
    }
}
impl Out for Vec<String> {
    fn js(self) -> JsValue {
        self.into_iter().map(JsValue::from).collect::<Array>().into()
    }
}
impl Out for Vec<u8> {
    fn js(self) -> JsValue {
        Uint8Array::from(&self[..]).buffer().into()
    }
}
impl<T: Out> Out for Option<T> {
    fn js(self) -> JsValue {
        self.map_or(JsValue::UNDEFINED, Out::js)
    }
}
impl Out for serde_json::Value {
    fn js(self) -> JsValue {
        JSON::parse(&self.to_string()).unwrap_or_default()
    }
}

/// A file of the browser, which stays where it is. Only a worker can read it without waiting.
struct BlobReader {
    blob: Blob,
    at: f64,
    files: FileReaderSync,
}
impl Read for BlobReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let end = (self.at + buf.len() as f64).min(self.blob.size());
        let part = self.blob.slice_with_f64_and_f64(self.at, end);
        let bytes = part.and_then(|p| self.files.read_as_array_buffer(&p));
        let bytes = Uint8Array::new(&bytes.map_err(|e| io::Error::other(format!("the file cannot be read: {e:?}")))?.into());
        let n = bytes.length() as usize;
        bytes.copy_to(&mut buf[..n]);
        self.at += n as f64;
        Ok(n)
    }
}

/// Reports changes under its number until it is freed.
#[wasm_bindgen]
pub struct WebWatch(#[allow(dead_code)] Watch);
#[wasm_bindgen]
pub struct WebFile(FileReader);
#[wasm_bindgen]
impl WebFile {
    pub fn size(&self) -> f64 {
        self.0.size() as f64
    }
    pub fn read(&self, start: f64, length: f64) -> Js<Uint8Array> {
        self.0.read(start as u64, length as u64).map(|b| Uint8Array::from(&b[..])).map_err(err)
    }
}

#[wasm_bindgen]
pub struct WebWalk(Walk);
#[wasm_bindgen]
impl WebWalk {
    pub fn ask(&self, request: &str) -> Js<String> {
        self.0.ask(request).map_err(err)
    }
}

#[wasm_bindgen]
pub struct WebApp {
    app: Arc<App>,
    sync: RefCell<Option<SyncRun>>,
}
impl WebApp {
    fn of(app: App) -> Self {
        Self { app: Arc::new(app), sync: RefCell::default() }
    }
}
fn teller(number: u32) -> impl Fn() + Send + Sync + 'static {
    move || CHANGED.with(|f| _ = f.borrow().call1(&JsValue::NULL, &number.into()))
}
/// Methods by the names that the other bindings generate for theirs.
#[wasm_bindgen]
pub struct WebAhead {
    #[wasm_bindgen(readonly)]
    pub next: Option<f64>,
    ahead: mindoodb_core::summary::Ahead,
}
#[wasm_bindgen]
impl WebAhead {
    /// Once.
    pub fn packet(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.ahead.packet)
    }
}
/// Signatures that the sync needs soon.
#[wasm_bindgen]
pub struct WebChecks(mindoodb_core::crypto::ToCheck);
#[wasm_bindgen]
impl WebChecks {
    /// Once.
    pub fn packet(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0.packet)
    }
    pub fn checked(self, answer: &[u8]) {
        self.0.checked(answer);
    }
}
/// Whether there are other workers for `to_check`.
#[wasm_bindgen]
pub fn check_ahead(is_on: bool) {
    mindoodb_core::crypto::check_ahead(is_on);
}
#[wasm_bindgen]
pub fn to_check(most: u32) -> Option<WebChecks> {
    mindoodb_core::crypto::to_check(most as usize).map(WebChecks)
}
#[wasm_bindgen]
pub fn check_packet(packet: &[u8]) -> Js<Vec<u8>> {
    mindoodb_core::crypto::check_packet(packet).map_err(err)
}
/// Needs no tenant and no files.
#[wasm_bindgen]
pub fn read_packet(packet: &[u8]) -> Js<Vec<u8>> {
    mindoodb_core::summary::read_packet(packet).map_err(err)
}

macro_rules! methods {
    ($($call:literal($($arg:ident: $type:ty),*) = |$app:ident| $work:expr;)*) => {
        fn run(app: &App, name: &str, args: &Array) -> anyhow::Result<JsValue> {
            let mut args = args.iter();
            match name {
                $($call => {
                    $(let $arg = <$type as Arg>::of(args.next().unwrap_or_default())
                        .ok_or_else(|| anyhow::anyhow!(concat!($call, ": the value for ", stringify!($arg), " does not fit")))?;)*
                    let $app = app;
                    Ok(Out::js($work?))
                })*
                _ => anyhow::bail!("browsers cannot do this: {name}"),
            }
        }
    };
}
methods! {
    "label"() = |app| app.label();
    "createDoc"(db: String, fields: String) = |app| app.create_doc(&db, &fields);
    "doc"(db: String, id: String) = |app| app.doc(&db, &id);
    "updateDoc"(db: String, id: String, fields: String) = |app| app.update_doc(&db, &id, &fields);
    "changeDoc"(db: String, id: String, update: String) = |app| app.change_doc(&db, &id, &update);
    "changeDocs"(db: String, updates: String) = |app| app.change_docs(&db, &updates);
    "editDoc"(db: String, id: String, steps: String, since: Option<String>) = |app| app.edit_doc(&db, &id, &steps, since.as_deref());
    "text"(db: String, id: String, field: String) = |app| app.text(&db, &id, &field);
    "deleteDoc"(db: String, id: String) = |app| app.delete_doc(&db, &id);
    "undeleteDoc"(db: String, id: String) = |app| app.undelete_doc(&db, &id);
    "undeleteDocs"(db: String, ids: String) = |app| app.undelete_docs(&db, &ids);
    "createDraft"(label: Option<String>) = |app| app.create_draft(label.as_deref());
    "drafts"() = |app| app.drafts();
    "draftChanges"(draft: String, db: Option<String>) = |app| app.draft_changes(&draft, db.as_deref());
    "draftDiff"(draft: String, db: String, id: String) = |app| app.draft_diff(&draft, &db, &id);
    "commitDraft"(draft: String, db: Option<String>, docs: Option<Vec<String>>) =
        |app| app.commit_draft(&draft, db.as_deref(), docs.as_deref());
    "forgetPast"(db: String, at: u64) = |app| app.forget_past(&db, at as i64);
    "discardDraft"(draft: String, db: Option<String>, docs: Option<Vec<String>>) =
        |app| app.discard_draft(&draft, db.as_deref(), docs.as_deref());
    "query"(db: String, query: String) = |app| app.query(&db, &query);
    "changesSince"(db: String, after: Option<String>, limit: u32) = |app| app.changes_since(&db, after.as_deref(), limit as usize);
    "aggregate"(db: String, query: String) = |app| app.aggregate(&db, &query);
    "view"(db: String, design: String, page: String) = |app| app.view(&db, &design, &page);
    "updateView"(db: String, design: String, milliseconds: u32) = |app| app.update_view(&db, &design, milliseconds);
    "walk"(db: String, design: String, options: String) = |app| app.walk(&db, &design, &options).map(WebWalk);
    "setFields"(db: String, config: String) = |app| app.set_fields(&db, &config);
    "setSearch"(db: String, config: String) = |app| app.set_search(&db, &config);
    "search"(db: String, words: String, limit: u32) = |app| app.search(&db, &words, limit as usize);
    "history"(db: String, id: String, from: u32, limit: u32) = |app| app.history(&db, &id, from as usize, limit as usize);
    "docAfter"(db: String, id: String, change: String) = |app| app.doc_after(&db, &id, &change);
    "restoreDoc"(db: String, id: String, change: String) = |app| app.restore_doc(&db, &id, &change);
    "files"(db: String, id: String) = |app| app.files(&db, &id);
    "addFile"(db: String, id: String, name: String, mime_type: String, from: BlobReader) =
        |app| app.attach(&db, &id, &name, &mime_type, from);
    "appendFile"(db: String, id: String, file: String, from: BlobReader) = |app| app.append(&db, &id, &file, from);
    "file"(db: String, id: String, file: String) = |app| app.file(&db, &id, &file);
    "fileRange"(db: String, id: String, file: String, start: u64, end: u64) = |app| app.file_range(&db, &id, &file, start, end);
    "openFile"(db: String, id: String, file: String) = |app| app.open_file(&db, &id, &file).map(WebFile);
    "removeFile"(db: String, id: String, file: String) = |app| app.remove_file(&db, &id, &file);
    "changePassword"(old: String, new: String) = |app| app.change_password(&old, &new);
    "publish"(url: String, user: Option<String>, password: Option<String>) =
        |app| app.publish(&url, user.as_deref().map(|u| (u, password.as_deref().unwrap_or_default())));
    "invite"(label: Option<String>, days: u32, person: Option<String>) = |app| app.invite(label.as_deref(), days, person.as_deref());
    "joinRequests"() = |app| app.join_requests().map(|all| all.into_iter().map(join_request).collect::<serde_json::Value>());
    "readRequest"(text: String) = |app| app.read_request(&text).map(join_request);
    "decideJoinRequest"(id: String, accept: bool) = |app| app.decide_join_request(&id, accept);
    "isApproved"() = |app| app.is_approved();
    "waitingDevices"() = |app| app.waiting_devices().map(own_devices);
    "databases"() =
        |app| app.databases().map(|all| all.into_iter().map(|d| json!({ "name": d.name, "unsent": d.unsent })).collect::<serde_json::Value>());
    "deleteDatabase"(db: String, unsent_too: bool) = |app| app.delete_database(&db, unsent_too);
    "deleteTenant"(anyway: bool) = |app| app.delete_tenant(anyway);
    "canAddDevices"() = |app| app.can_add_devices();
    "addOwnDevice"(request: String) = |app| app.add_own_device(&request);
    "ownDevices"() = |app| app.own_devices().map(own_devices);
    "removeOwnDevice"(id: String) = |app| app.remove_own_device(&id);
    "decideDevice"(id: String, approve: bool) = |app| app.decide_device(&id, approve);
    "devices"() = |app| {
        let one = |d: Device| json!({ "id": d.id, "name": d.name, "label": d.label, "isMine": d.is_mine, "isNearby": d.is_nearby });
        app.devices().map(|all| all.into_iter().map(one).collect::<serde_json::Value>())
    };
    "documents"(db: String, request: String) = |app| app.documents(&db, &request);
    "exportDocs"(db: String, docs: Vec<String>) = |app| app.export_docs(&db, &docs);
    "importDocs"(db: String, archive: Vec<u8>) = |app| app.import_docs(&db, &archive);
    "manage"(request: String) = |app| app.manage(&request);
    "directory"(request: String) = |app| app.directory(&request);
    "person"(request: String) = |app| app.person(&request);
    "pause"() = |app| app.pause();
    "server"() = |app| anyhow::Ok(app.server());
    // For `open_with`.
    "takeKeys"(keys: String) = |app| app.take_keys(&keys);
    "keysSince"(cursor: u64) = |app| anyhow::Ok(app.keys_since(cursor));
    "entryMetas"(db: String, files: bool, doc: Option<String>) = |app| app.entry_metas(&db, files, doc.as_deref());
    "entryIds"(db: String, files: bool) = |app| app.entry_ids(&db, files);
    "entries"(db: String, files: bool, ids: Vec<String>) = |app| app.entries(&db, files, &ids);
    "waitingIds"(db: String, files: bool) = |app| app.waiting_ids(&db, files);
    "takeReceipts"(db: String, files: bool, metas: String) = |app| app.take_receipts(&db, files, &metas);
    "takeEntries"(db: String, files: bool, entries: Vec<u8>) = |app| app.take_entries(&db, files, &entries);
    "readChunks"(db: String, id: String, file: String, entries: Vec<u8>) = |app| app.read_chunks(&db, &id, &file, &entries);
    "takeDraft"(info: String) = |app| app.take_draft(&info);
    "taken"(what: String, place: Option<String>) = |app| app.taken(&what, place.as_deref());
    "askStore"(db: String, files: bool, method: String, args: String) = |app| app.ask_store(&db, files, &method, &args);
    "isGenuine"(db: Option<String>, entry: Vec<u8>) = |app| app.is_genuine(db.as_deref(), &entry);
    "refusesFromDevice"(db: String, entries: Vec<u8>) = |app| app.refuses_from_device(&db, &entries);
    "database"(db: String, request: String) = |app| app.database(&db, &request);
    "writeDoc"(db: String, id: String, change: String, how: String, data: BlobReader) = |app| app.write_doc(&db, &id, &change, &how, data);
    "exportArchive"(db: String, docs: Vec<String>, options: String) = |app| app.export_archive(&db, &docs, &options);
    "importArchive"(db: String, files: Vec<u8>, options: String, check: bool) = |app| app.import_archive(&db, &files, &options, check);
    "changedDocs"(db: String, after: u64, limit: u32) = |app| app.changed_docs(&db, after, limit as usize);
    "docIds"(db: String, deleted: bool) = |app| app.doc_ids(&db, deleted);
    "docState"(db: String, id: String) = |app| app.doc_state(&db, &id);
    "docStateAt"(db: String, id: String, at: u64) = |app| app.doc_state_at(&db, &id, at as i64);
    "revisions"(db: String, id: String, from: u32, limit: u32) = |app| app.revisions(&db, &id, from as usize, limit as usize);
    "created"(db: String) = |app| app.created(&db);
    "unreadable"(db: String) = |app| app.unreadable(&db);
    "may"(db: String, what: String, id: Option<String>, fields: Option<String>) = |app| app.may(&db, &what, id.as_deref(), fields.as_deref());
    "createDocWith"(db: String, options: String) = |app| app.create_doc_with(&db, &options);
    // The last argument is the number to report under.
    "changes"(db: String, number: u32) = |app| app.watch(&db, teller(number)).map(WebWatch);
    "queryChanges"(db: String, query: String, number: u32) = |app| app.watch_query(&db, &query, teller(number)).map(WebWatch);
    "viewChanges"(db: String, design: String, number: u32) = |app| app.watch_view(&db, &design, teller(number)).map(WebWatch);
    "liveAddress"(db: String, refused: Option<String>) = |app| app.live_address(&db, refused.as_deref()).map(|a| json!(a));
    "openLive"(db: String, key: Option<String>, event: String) = |app| app.open_live(&db, key.as_deref(), &event).map(|m| m.map(|m| m.json()));
    "newsAddress"(refused: Option<String>) = |app| app.news_address(refused.as_deref()).map(|a| json!(a));
}
#[wasm_bindgen]
impl WebApp {
    pub fn call(&self, name: &str, args: &Array) -> Js<JsValue> {
        run(&self.app, name, args).map_err(err)
    }
    /// Documents that a query of this database will need, for `read_packet` in other workers. `after` is `next` of the one
    /// before. Nothing if there are too few.
    pub fn ahead(&self, db: &str, after: Option<f64>) -> Js<Option<WebAhead>> {
        let ahead = self.app.ahead(db, after.map(|n| n as i64)).map_err(err)?;
        Ok(ahead.map(|a| WebAhead { next: a.next.map(|n| n as f64), ahead: a }))
    }
    /// In their order. Without an answer they are read here.
    pub fn take_in(&self, db: &str, ahead: WebAhead, answer: Option<Vec<u8>>) -> Js<()> {
        self.app.take_in(db, ahead.ahead, &answer.unwrap_or_default()).map_err(err)
    }
    /// What does not change: `[id, whether it is an administrator's, code of this device]`
    pub fn about(&self) -> Array {
        Array::of3(&self.app.tenant().id().into(), &self.app.is_admin().into(), &self.app.device_code().into())
    }
    /// Then `sync_part` until it returns something.
    pub fn start_sync(&self, dbs: Vec<String>) -> Js<()> {
        let dbs: Vec<&str> = dbs.iter().map(String::as_str).collect();
        mindoodb_core::forget_answers();
        self.sync.replace(Some(self.app.start_sync(&dbs).map_err(err)?));
        Ok(())
    }
    /// One database with one server, as somebody else with `who`, or with a device. The parts are 0 for fetching documents, 1
    /// for sending them, 2 and 3 the same for files.
    pub fn start_sync_of(
        &self,
        url: Option<String>,
        who: Option<String>,
        device: Option<String>,
        db: &str,
        first: u32,
        last: u32,
    ) -> Js<()> {
        let part = |n: u32| Part { files: n > 1, sending: n % 2 == 1 };
        mindoodb_core::forget_answers();
        let with = match (&url, &who, &device) {
            (_, _, Some(id)) => With::Device(id),
            (Some(url), None, _) => With::Server(url),
            (Some(url), Some(who), _) => With::ServerAs(url, who),
            _ => return Err(err(anyhow::anyhow!("with whom?"))),
        };
        self.sync.replace(Some(self.app.start_sync_of(with, db, part(first), part(last)).map_err(err)?));
        Ok(())
    }
    /// As `start_sync`, with another device.
    pub fn start_sync_device(&self, id: &str, dbs: Vec<String>) -> Js<()> {
        let dbs: Vec<&str> = dbs.iter().map(String::as_str).collect();
        self.sync.replace(Some(self.app.start_sync_device(id, &dbs).map_err(err)?));
        Ok(())
    }
    /// Before the next part: `[address, frame]` for an endpoint. It needs `take_answer`.
    pub fn question(&self) -> Option<Array> {
        let q = self.sync.borrow().as_ref()?.question()?;
        Some(Array::of2(&q.address.into(), &Uint8Array::from(&q.frame[..])))
    }
    /// The frame that came back, or why none did.
    pub fn take_answer(&self, frame: Option<Vec<u8>>, error: Option<String>) {
        if let Some(run) = &*self.sync.borrow() {
            run.answer(frame.ok_or_else(|| error.unwrap_or_else(|| "no answer".into())));
        }
    }
    pub fn endpoint_key(&self) -> Vec<u8> {
        self.app.endpoint_key().to_vec()
    }
    /// The endpoint with that key has this id. `reply` answers what others ask it.
    pub fn start_direct(&self, id: &str, label: &str) -> Js<()> {
        self.app.start_direct_later(id, label).map_err(err)
    }
    pub fn stop_direct(&self) {
        self.app.stop_direct();
    }
    pub fn reply(&self, peer: &str, frame: &[u8]) -> Js<Vec<u8>> {
        self.app.reply_to_device(peer, frame).map_err(err)
    }
    /// Between two parts: is there when it makes sense to go on, because the server answered.
    pub fn sync_waits(&self) -> Option<js_sys::Promise> {
        mindoodb_core::is_waiting().then(mindoodb_core::answer)
    }
    /// The batch that takes longer than this many milliseconds is the last one for now.
    pub fn sync_part(&self, budget: f64, cancel: bool) -> Js<JsValue> {
        let mut run = self.sync.take().ok_or_else(|| err(anyhow::anyhow!("there is no sync")))?;
        if cancel {
            run.cancel();
        }
        let (end, refusals) = (Date::now() + budget, run.refusals());
        let part = self.app.sync_part(run, &progressed, &|| Date::now() > end).map_err(err)?;
        Ok(match part {
            Ok(s) => {
                let mut out = json!({ "received": s.received, "sent": s.sent, "refused": s.refused, "cancelled": s.cancelled });
                if let Some(all) = refusals {
                    out["refusals"] = json!(&*all.lock().unwrap());
                }
                out.js()
            }
            Err(run) => {
                self.sync.replace(Some(run));
                JsValue::UNDEFINED
            }
        })
    }
}
fn progressed(p: SyncProgress) {
    let step = json!({
        "fraction": p.fraction, "database": p.db, "isFiles": p.files, "isSending": p.sending, "entries": p.entries, "bytes": p.bytes,
    });
    PROGRESS.with(|f| _ = f.borrow().call1(&JsValue::NULL, &step.js()));
}
