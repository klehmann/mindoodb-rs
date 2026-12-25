//! What a native app needs, in one place: a tenant whose keys and data are in one directory
//! of this device, with documents and queries as JSON. Everything waits until it is done, so
//! an app calls it from a thread of its own.
#[cfg(not(target_family = "wasm"))]
mod show;
#[cfg(not(target_family = "wasm"))]
mod team;
#[cfg(not(target_family = "wasm"))]
pub use team::JoinRequest;

use crate::crypto::Identity;
use crate::db::{Db, NewDoc};
use crate::invitations::InvitationLink;
use crate::join::{discover, Delivery, NewTenant};
use crate::join_inbox::{Admit, Admitted};
use crate::keys::{KeyBag, WrappingKey};
use crate::person::State;
use crate::query::Query;
use crate::rights::{JOIN_REQUESTS_DB, USER_DIRECTORY_DB};
use crate::store::{Location, Storage};
use crate::sync::HttpClient;
use crate::tenant::Kind;
use crate::transfer::{Options, Outcome};
use crate::trust::DIRECTORY_DB;
use crate::user::PrivateUserId;
use crate::watch::Watch;
use crate::Tenant;
use anyhow::{anyhow, ensure, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const ACCOUNT: &str = "account.json";
const KEYS: &str = "keys.bag";
const REQUEST: &str = "request.json";
const STORAGE: &str = "storage.json";

/// The private keys in it are encrypted with the password.
#[derive(Serialize, Deserialize)]
struct Account {
    tenant: String,
    admin_key: String,
    user: PrivateUserId,
    /// Only on the device that founded the tenant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    admin: Option<PrivateUserId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server: Option<String>,
}
/// Until an administrator lets this device in.
#[derive(Serialize, Deserialize)]
struct Waiting {
    user: PrivateUserId,
    server: String,
    tenant: String,
    code: String,
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Synced {
    pub received: usize,
    pub sent: usize,
    /// The server did not take them.
    pub refused: usize,
}
/// A further device of the person at this one.
#[derive(Clone, Debug, PartialEq)]
pub struct OwnDevice {
    pub id: String,
    pub label: String,
    /// What `App::device_code` says there.
    pub code: String,
}
pub struct App {
    tenant: Tenant,
    dir: PathBuf,
    account: Mutex<Account>,
    admin: Option<Identity>,
    /// `KeyBag::cursor` of what is in the file.
    saved: Mutex<u64>,
    syncing: Mutex<()>,
}

impl App {
    /// Whether there is a tenant in this directory.
    pub fn is_in(dir: &Path) -> bool {
        dir.join(ACCOUNT).exists()
    }
    /// How the entries will be kept in this directory, before there is a tenant in it. The keys
    /// and what is derived from documents are encrypted in any case.
    pub fn set_storage(dir: &Path, storage: Storage) -> Result<()> {
        if Self::storage(dir)? == storage {
            return Ok(());
        }
        ensure!(!Self::is_in(dir), "the tenant in {} is kept in another way already", dir.display());
        write(&dir.join(STORAGE), &serde_json::to_vec(&storage)?)
    }
    pub fn storage(dir: &Path) -> Result<Storage> {
        Ok(read(&dir.join(STORAGE))?.unwrap_or_default())
    }
    fn location(dir: &Path) -> Result<Location> {
        Ok(Location { dir: Some(dir.join("data")), storage: Self::storage(dir)? })
    }
    /// Founds a tenant. This device is its administrator, and nothing leaves it.
    pub fn create(dir: &Path, tenant: &str, name: &str, password: &str) -> Result<Self> {
        ensure!(!Self::is_in(dir), "there is a tenant in {} already", dir.display());
        let user = PrivateUserId::create(name, password)?;
        let admin = PrivateUserId::create(&format!("cn=admin/o={tenant}"), password)?;
        let t = Tenant::create(NewTenant {
            id: tenant,
            label: None,
            admin: &admin,
            admin_password: password,
            user: &user,
            password,
            keys: user.new_key_bag(password)?,
            at: Self::location(dir)?,
            admin_adds_devices: false,
            accept_old_entries: false,
        })?;
        Self::keep(t, dir, password, Some(admin), None)
    }
    pub fn open(dir: &Path, password: &str) -> Result<Self> {
        let account: Account = read(&dir.join(ACCOUNT))?.with_context(|| format!("there is no tenant in {}", dir.display()))?;
        let user = &account.user;
        let wrapping = WrappingKey::derive(&user.user_encryption_key_pair.private_key, password)?;
        let keys = KeyBag::load(wrapping, &std::fs::read(dir.join(KEYS))?)?;
        let tenant = Tenant::open(&account.tenant, &account.admin_key, user, password, keys, Self::location(dir)?)?;
        let admin = account.admin.as_ref().map(|a| a.unlock(password)).transpose()?;
        let saved = Mutex::new(tenant.keys().cursor());
        Ok(Self { tenant, dir: dir.into(), account: Mutex::new(account), admin, saved, syncing: Mutex::default() })
    }
    /// Asks to be let into a tenant, by an invitation link or its part behind the `#`. The
    /// code is for comparing with the administrator. Then `enter` until it works.
    pub fn ask_to_join(dir: &Path, link: &str, name: &str, password: &str, device: &str) -> Result<String> {
        ensure!(!Self::is_in(dir), "there is a tenant in {} already", dir.display());
        let link = InvitationLink::parse(link).ok_or_else(|| anyhow!("this is not an invitation link"))?;
        let mut user = PrivateUserId::create(name, password)?;
        user.ensure_user_key(password)?;
        let sent = link.send(&user.unlock(password)?, &user.join_request(Some(device)), None)?;
        let waiting = Waiting { user, server: link.server_url, tenant: link.tenant_id, code: sent.code.clone() };
        write(&dir.join(REQUEST), &serde_json::to_vec(&waiting)?)?;
        Ok(sent.code)
    }
    /// The code of a request that is still waiting.
    pub fn waiting(dir: &Path) -> Result<Option<String>> {
        Ok(read::<Waiting>(&dir.join(REQUEST))?.map(|w| w.code))
    }
    /// None as long as nobody let this device in.
    pub fn enter(dir: &Path, password: &str) -> Result<Option<Self>> {
        if Self::is_in(dir) {
            return Self::open(dir, password).map(Some);
        }
        let w: Waiting = read(&dir.join(REQUEST))?.context("this device did not ask to join a tenant")?;
        let here = |d: &Delivery| d.tenant_id.eq_ignore_ascii_case(&w.tenant);
        let Some(found) = discover(&w.server, &w.user.unlock(password)?)?.into_iter().find(here) else { return Ok(None) };
        let keys = w.user.new_key_bag(password)?;
        let (t, _) = Tenant::enter(&w.server, &found, &w.user, password, keys, Self::location(dir)?)?;
        let app = Self::keep(t, dir, password, None, Some(w.server))?;
        crate::summary::delete_file(&dir.join(REQUEST))?;
        Ok(Some(app))
    }
    /// The account last: with it the tenant exists.
    fn keep(tenant: Tenant, dir: &Path, password: &str, admin: Option<PrivateUserId>, server: Option<String>) -> Result<Self> {
        let (id, admin_key) = (tenant.id().to_string(), tenant.root_admin().to_string());
        let account = Account { tenant: id, admin_key, user: tenant.private_user(password)?, admin, server };
        let admin = account.admin.as_ref().map(|a| a.unlock(password)).transpose()?;
        let json = serde_json::to_vec(&account)?;
        let app =
            Self { tenant, dir: dir.into(), account: Mutex::new(account), admin, saved: Mutex::new(u64::MAX), syncing: Mutex::default() };
        app.save_keys()?;
        write(&dir.join(ACCOUNT), &json)?;
        Ok(app)
    }
    fn save_keys(&self) -> Result<()> {
        let mut saved = self.saved.lock().unwrap();
        let (now, bytes) = {
            let keys = self.tenant.keys();
            (keys.cursor(), keys.save()?)
        };
        if now != *saved {
            write(&self.dir.join(KEYS), &bytes)?;
            *saved = now;
        }
        Ok(())
    }
    pub fn tenant(&self) -> &Tenant {
        &self.tenant
    }
    /// For what only an administrator may do. None on devices that joined.
    pub fn admin(&self) -> Option<&Identity> {
        self.admin.as_ref()
    }
    /// The same with encrypted keys, as it is in the directory.
    pub fn admin_user(&self) -> Option<PrivateUserId> {
        self.account.lock().unwrap().admin.clone()
    }
    pub fn server(&self) -> Option<String> {
        self.account.lock().unwrap().server.clone()
    }
    /// The server that `sync` works with.
    pub fn set_server(&self, url: Option<&str>) -> Result<()> {
        let mut account = self.account.lock().unwrap();
        account.server = url.map(Into::into);
        write(&self.dir.join(ACCOUNT), &serde_json::to_vec(&*account)?)
    }

    // ---- documents

    fn db(&self, db: &str) -> Result<Db<'_>> {
        self.tenant.open_db(db)
    }
    /// Returns the id of the new document.
    pub fn create_doc(&self, db: &str, fields: &str) -> Result<String> {
        Ok(self.db(db)?.create_doc(NewDoc { values: object(fields)?, ..Default::default() })?.id)
    }
    /// None if there is no such document.
    pub fn doc(&self, db: &str, id: &str) -> Result<Option<String>> {
        Ok(self.db(db)?.find(id)?.map(|d| d.to_json()).transpose()?.map(|v| v.to_string()))
    }
    /// Sets these fields and leaves the others alone. `null` takes a field away.
    pub fn update_doc(&self, db: &str, id: &str, fields: &str) -> Result<()> {
        let (fields, db) = (object(fields)?, self.db(db)?);
        let mut doc = db.get(id)?;
        db.edit(&mut doc, |d| {
            fields.into_iter().try_for_each(|(name, value)| match value {
                Value::Null => d.remove(name.as_str()),
                value => d.set(name.as_str(), value),
            })
        })
    }
    pub fn delete_doc(&self, db: &str, id: &str) -> Result<()> {
        self.db(db)?.delete(id)
    }
    /// In the format of the TypeScript variant's `queryDocuments`.
    pub fn query(&self, db: &str, query: &str) -> Result<String> {
        let query = Query::from_json(&serde_json::from_str(query).context("the query is no JSON")?, &|name| self.db(name))?;
        Ok(serde_json::to_string(&self.db(db)?.query(&query)?)?)
    }
    /// Calls `f` after every change, on the thread that writes. It must not use the
    /// database, only arrange that another thread does. Ends with the `Watch`.
    pub fn watch(&self, db: &str, f: impl Fn() + Send + Sync + 'static) -> Result<Watch> {
        let watch = Watch::with_waker(f);
        watch.add(&self.db(db)?);
        Ok(watch)
    }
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

    // ---- others

    /// Brings these databases and those that are here to the state of the server, and what
    /// is new here to the server.
    pub fn sync(&self, dbs: &[&str]) -> Result<Synced> {
        let _one = self.syncing.lock().unwrap();
        let server = self.server().context("no server is set")?;
        let mut out = Synced::default();
        let t = &self.tenant;
        // Who may do what comes first.
        self.sync_db(&server, DIRECTORY_DB, &mut out)?;
        self.sync_db(&server, USER_DIRECTORY_DB, &mut out)?;
        t.note_user_directory_fetched();
        t.reconcile_user_keys(false)?;
        t.reconcile_keys()?;
        self.save_keys()?;
        let mut all = t.db_ids()?;
        all.extend(dbs.iter().map(|d| d.to_string()));
        for db in all.iter().filter(|db| ![DIRECTORY_DB, USER_DIRECTORY_DB, JOIN_REQUESTS_DB].contains(&db.as_str())) {
            self.sync_db(&server, db, &mut out)?;
        }
        Ok(out)
    }
    fn sync_db(&self, server: &str, id: &str, out: &mut Synced) -> Result<()> {
        let db = self.db(id)?;
        let docs = match (&self.admin, id) {
            (Some(admin), DIRECTORY_DB) => HttpClient::connect_as_admin(server, self.tenant.id(), id, admin),
            _ => HttpClient::connect(server, self.tenant.id(), id, &self.tenant.who),
        };
        let o = Options::default();
        let mut add = |got: Option<Outcome>, sent: Option<Outcome>| {
            out.received += got.map_or(0, |o| o.transferred);
            out.sent += sent.as_ref().map_or(0, |o| o.transferred);
            out.refused += sent.map_or(0, |o| o.rejected.len());
        };
        add(Some(db.pull_from(&docs, &o)?), None);
        // Only administrators may write there.
        if id != DIRECTORY_DB || self.admin.is_some() {
            add(None, Some(db.push_to(&docs, &o)?));
        }
        if id != DIRECTORY_DB && id != USER_DIRECTORY_DB {
            let files = docs.of(Kind::Attachments);
            add(Some(db.pull_from(&files, &o)?), Some(db.push_to(&files, &o)?));
        }
        Ok(())
    }
    /// Lets everyone in who asked with an invitation link of this tenant. An app should show
    /// the requests and their codes to the administrator first, see `Tenant::join_requests`.
    pub fn admit_everyone(&self) -> Result<Vec<String>> {
        let admin = self.admin().context("only an administrator can let others in")?;
        let server = self.server().context("no server is set")?;
        self.tenant.sync_join_requests(&server, admin)?;
        let waiting = self.tenant.join_requests(admin, false)?;
        if waiting.is_empty() {
            return Ok(vec![]);
        }
        let admit = Admit { server_url: Some(&server), allow_self_grant: true, ..Default::default() };
        let done = self.tenant.admit_join_requests(admin, &waiting, &admit)?;
        self.sync(&[])?;
        self.tenant.sync_join_requests(&server, admin)?;
        let name = |a: Admitted| match a.error {
            Some(e) => Err(anyhow!("{} was not let in: {e}", a.username.unwrap_or(a.doc_id))),
            None => Ok(a.username.unwrap_or(a.doc_id)),
        };
        done.into_iter().map(name).collect()
    }
    /// Whether this device has the keys of its person. A second device does not when it was let
    /// in: the first one has to approve it, so that an administrator alone cannot add one.
    pub fn is_approved(&self) -> Result<bool> {
        Ok(self.tenant.enrollment()?.state == State::Approved)
    }
    /// For comparing before this device is approved on another one.
    pub fn device_code(&self) -> String {
        code(&self.tenant.my_fingerprint())
    }
    /// Devices of the same person that are not approved yet, after `sync`.
    pub fn waiting_devices(&self) -> Result<Vec<OwnDevice>> {
        if !self.is_approved()? {
            return Ok(vec![]);
        }
        let named =
            |r: crate::person::DeviceRow| OwnDevice { code: code(&r.fingerprint), id: r.fingerprint, label: r.label.unwrap_or_default() };
        Ok(self.tenant.pending_user_key_devices()?.into_iter().map(named).collect())
    }
    /// The other device learns of it after `sync` on both.
    pub fn decide_device(&self, id: &str, approve: bool) -> Result<()> {
        if approve {
            self.tenant.approve_device(id)
        } else {
            self.tenant.decline_device(id)
        }
    }
    /// When the app goes to the background: the next start is quicker.
    pub fn pause(&self) -> Result<()> {
        self.save_keys()?;
        self.tenant.save_caches()
    }
}

fn code(fingerprint: &str) -> String {
    let digits: Vec<char> = fingerprint.chars().filter(char::is_ascii_hexdigit).take(12).collect();
    digits.chunks(4).map(String::from_iter).collect::<Vec<_>>().join("-")
}
fn object(json: &str) -> Result<Map<String, Value>> {
    serde_json::from_str(json).context("the fields must be a JSON object")
}
fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match std::fs::read(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        bytes => Ok(Some(serde_json::from_slice(&bytes?).with_context(|| format!("{} is damaged", path.display()))?)),
    }
}
/// The old or the new content, never half of it.
fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    crate::summary::replace_file(path, bytes)
}
