//! `core::app` for Swift and Kotlin. All calls wait: use a background queue or
//! `Dispatchers.IO`.
use crate::{err, MindooError, SyncResult};
use mindoodb_core::app::App;
use mindoodb_core::store;
use std::path::Path;
use std::sync::Arc;

/// Is told about changes, on any thread. It must not use the database itself, only arrange
/// that another thread does.
#[uniffi::export(with_foreign)]
pub trait ChangeListener: Send + Sync {
    fn changed(&self);
}
/// A further device of the person at this one.
#[derive(uniffi::Record)]
pub struct OwnDevice {
    pub id: String,
    pub label: String,
    /// What `device_code` says there.
    pub code: String,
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
    /// Why it cannot be accepted. Empty if it can.
    pub problems: Vec<String>,
}

#[derive(uniffi::Object)]
pub struct Mindoo(App);

/// Whether there is a tenant in this directory.
#[uniffi::export]
pub fn has_tenant(dir: String) -> bool {
    App::is_in(Path::new(&dir))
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
    App::ask_to_join(Path::new(&dir), &link, &name, &password, &device).map_err(err)
}
/// The code of a request that is still waiting.
#[uniffi::export]
pub fn waiting_code(dir: String) -> Result<Option<String>, MindooError> {
    App::waiting(Path::new(&dir)).map_err(err)
}
/// None as long as nobody let this device in.
#[uniffi::export]
pub fn enter(dir: String, password: String) -> Result<Option<Arc<Mindoo>>, MindooError> {
    Ok(App::enter(Path::new(&dir), &password).map_err(err)?.map(|a| Arc::new(Mindoo(a))))
}

#[uniffi::export]
impl Mindoo {
    /// Founds a tenant that is only on this device.
    #[uniffi::constructor]
    pub fn create(dir: String, tenant: String, name: String, password: String) -> Result<Arc<Self>, MindooError> {
        Ok(Arc::new(Self(App::create(Path::new(&dir), &tenant, &name, &password).map_err(err)?)))
    }
    #[uniffi::constructor]
    pub fn open(dir: String, password: String) -> Result<Arc<Self>, MindooError> {
        Ok(Arc::new(Self(App::open(Path::new(&dir), &password).map_err(err)?)))
    }
    pub fn tenant_id(&self) -> String {
        self.0.tenant().id().into()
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
    /// With the server of the invitation: these databases and those that are here.
    pub fn sync(&self, dbs: Vec<String>) -> Result<SyncResult, MindooError> {
        let s = self.0.sync(&dbs.iter().map(String::as_str).collect::<Vec<_>>()).map_err(err)?;
        Ok(SyncResult { received: s.received as u32, sent: s.sent as u32 })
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
        let found = self.0.waiting_devices().map_err(err)?;
        Ok(found.into_iter().map(|d| OwnDevice { id: d.id, label: d.label, code: d.code }).collect())
    }
    /// The other device learns of it after `sync` on both.
    pub fn decide_device(&self, id: String, approve: bool) -> Result<(), MindooError> {
        self.0.decide_device(&id, approve).map_err(err)
    }
    /// More than `update_doc` can: inside of fields, parts of texts and lists. As
    /// `applyDocumentUpdate` in TypeScript has it.
    pub fn change_doc(&self, db: String, id: String, update: String) -> Result<(), MindooError> {
        self.0.change_doc(&db, &id, &update).map_err(err)
    }
    pub fn undelete_doc(&self, db: String, id: String) -> Result<(), MindooError> {
        self.0.undelete_doc(&db, &id).map_err(err)
    }
    /// Totals by groups.
    pub fn aggregate(&self, db: String, query: String) -> Result<String, MindooError> {
        self.0.aggregate(&db, &query).map_err(err)
    }
    /// A page of documents below categories, with totals. The rows stay on this device under
    /// `name`. `{ "rows": [..], "next": place or null }`
    pub fn view(&self, db: String, name: Option<String>, design: String, page: String) -> Result<String, MindooError> {
        self.0.view(&db, name.as_deref(), &design, &page).map_err(err)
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
    pub fn remove_file(&self, db: String, id: String, file: String) -> Result<(), MindooError> {
        self.0.remove_file(&db, &id, &file).map_err(err)
    }
    pub fn is_admin(&self) -> bool {
        self.0.admin().is_some()
    }
    /// Puts the tenant on a server. `user` is the identity file of somebody who may create tenants
    /// there, with its password.
    pub fn publish(&self, url: String, user: Option<String>, password: Option<String>) -> Result<(), MindooError> {
        let user = user.as_deref().map(|u| (u, password.as_deref().unwrap_or_default()));
        self.0.publish(&url, user).map_err(err)
    }
    /// A link with which people can ask to join.
    pub fn invite(&self, label: Option<String>, days: u32) -> Result<String, MindooError> {
        self.0.invite(label.as_deref(), days).map_err(err)
    }
    pub fn join_requests(&self) -> Result<Vec<JoinRequest>, MindooError> {
        let one = |r: mindoodb_core::app::JoinRequest| JoinRequest {
            id: r.id,
            name: r.name,
            device: r.device,
            code: r.code,
            is_proven: r.is_proven,
            problems: r.problems,
        };
        Ok(self.0.join_requests().map_err(err)?.into_iter().map(one).collect())
    }
    pub fn decide_join_request(&self, id: String, accept: bool) -> Result<(), MindooError> {
        self.0.decide_join_request(&id, accept).map_err(err)
    }
    /// Tells when it is time for `sync`: something is new on the server, or the connection is back.
    pub fn follow_server(&self, listener: Arc<dyn ChangeListener>) -> Result<Arc<ServerSubscription>, MindooError> {
        Ok(Arc::new(ServerSubscription(self.0.follow_server(move || listener.changed()).map_err(err)?)))
    }
    /// When the app goes to the background.
    pub fn pause(&self) -> Result<(), MindooError> {
        self.0.pause().map_err(err)
    }
}
