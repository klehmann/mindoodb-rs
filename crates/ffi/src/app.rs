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
    /// When the app goes to the background.
    pub fn pause(&self) -> Result<(), MindooError> {
        self.0.pause().map_err(err)
    }
}
