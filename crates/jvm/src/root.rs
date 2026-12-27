//! The directory with everybody's tenants: `<tenant>/<hash of the person's name>`.
use crate::failure::{bad, refused, Code};
use crate::session::{Session, Tell};
use crate::syncing::SYSTEM;
use anyhow::{ensure, Context, Result};
use base64::prelude::{Engine, BASE64_STANDARD};
use mindoodb_core::app::{App, Part};
use mindoodb_core::join::{JoinResponse, NewTenant};
use mindoodb_core::keys::{KeyBag, WrappingKey};
use mindoodb_core::user::{PrivateUserId, PublicUserId};
use mindoodb_core::{crypto, ids, log, Tenant};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

/// Who administers the tenant, as far as it is known here.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Admin {
    pub signing_public_key: String,
    pub encryption_public_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Where the tenant was made. Locked with the administrator's own password.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<PrivateUserId>,
}
impl Admin {
    const FILE: &'static str = "admin.json";
    fn save(&self, dir: &Path) -> Result<()> {
        let (to, new) = (dir.join(Self::FILE), dir.join("admin.new"));
        let mut file = std::fs::File::create(&new)?;
        // Its keys need a password, still it is nobody else's business.
        #[cfg(unix)]
        file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        file.write_all(&serde_json::to_vec(self)?)?;
        file.sync_all()?;
        drop(file);
        Ok(std::fs::rename(new, to)?)
    }
    pub fn load(dir: &Path) -> Result<Self> {
        let bytes = read(&dir.join(Self::FILE))?.context("the file about the administrator is missing")?;
        Ok(serde_json::from_slice(&bytes)?)
    }
    pub fn public(&self) -> PublicUserId {
        PublicUserId {
            username: self.username.clone().unwrap_or_else(|| "cn=admin".into()),
            user_signing_public_key: self.signing_public_key.clone(),
            user_encryption_public_key: self.encryption_public_key.clone(),
        }
    }
}

/// What the Node process kept: `identity.json` beside `stores`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Former {
    version: u64,
    tenant_id: String,
    admin_signing_public_key: String,
    #[serde(default)]
    admin_encryption_public_key: String,
    user: PrivateUserId,
    key_bag_blob_base64: String,
    server_url: Option<String>,
    admin_user: Option<PrivateUserId>,
}
const FORMER: &str = "identity.json";

/// All sessions of a person share what is open.
type Place = Arc<Mutex<Weak<App>>>;
static OPEN: Mutex<Option<HashMap<PathBuf, Place>>> = Mutex::new(None);
fn place(dir: &Path) -> Place {
    let mut all = OPEN.lock().unwrap();
    let all = all.get_or_insert_default();
    all.retain(|_, p| Arc::strong_count(p) > 1 || p.lock().unwrap().strong_count() > 0);
    all.entry(dir.into()).or_default().clone()
}

pub fn text<'v>(p: &'v Value, name: &str) -> Option<&'v str> {
    p[name].as_str().filter(|t| !t.is_empty())
}
fn all<'v, const N: usize>(p: &'v Value, names: [&str; N], what: &str) -> Result<[&'v str; N]> {
    let found = names.map(|n| text(p, n));
    ensure!(found.iter().all(Option::is_some), bad(what));
    Ok(found.map(Option::unwrap_or_default))
}
fn names(p: &Value) -> Vec<&str> {
    crate::docs::texts(&p["databases"])
}
/// An identity as JSON. Who holds it needs the password as well.
pub fn identity(v: &Value) -> Result<Option<PrivateUserId>> {
    if v.is_null() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_value(v.clone()).map_err(|e| bad(format!("this is no identity: {e}")))?))
}
fn server(url: &str) -> &str {
    url.trim_end_matches('/')
}

pub struct Root(PathBuf);
impl Root {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        // So the same directory has one name here.
        Self(std::path::absolute(&dir).unwrap_or(dir))
    }
    /// How many are open below it. What a session began and did not end yet counts as well.
    pub fn open_count(&self) -> usize {
        let all = OPEN.lock().unwrap();
        all.iter().flatten().filter(|(dir, p)| dir.starts_with(&self.0) && p.lock().unwrap().strong_count() > 0).count()
    }
    fn dir(&self, tenant: &str, username: &str) -> PathBuf {
        let safe = |c: char| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' };
        let tenant: String = tenant.chars().map(safe).collect();
        // Not the directory above.
        let tenant = if tenant.chars().all(|c| c == '.') { tenant.replace('.', "_") } else { tenant };
        self.0.join(tenant).join(&crypto::sha256_hex(username.as_bytes())[..32])
    }
    pub fn call(&self, method: &str, p: &Value) -> Result<Value> {
        match method {
            "tenant.create" => self.create_tenant(p),
            "identity.createUser" => {
                let [name, password] = all(p, ["username", "password"], "identity.createUser requires username and password")?;
                let mut user = PrivateUserId::create(name, password)?;
                user.ensure_user_key(password)?;
                Ok(json!({
                    "username": user.username, "signingPublicKey": user.user_signing_key_pair.public_key,
                    "encryptionPublicKey": user.user_encryption_key_pair.public_key, "identity": user,
                }))
            }
            "identity.createJoinRequest" => {
                let user = identity(&p["identity"])?.ok_or_else(|| bad("identity.createJoinRequest requires identity"))?;
                let r = user.join_request(Some(text(p, "label").map(str::trim).unwrap_or("Java")));
                let is_object = text(p, "format") == Some("object");
                let request = if is_object { json!(r) } else { r.to_uri()?.into() };
                Ok(json!({ "format": if is_object { "object" } else { "uri" }, "joinRequest": request }))
            }
            "identity.joinTenant" => self.join_tenant(p),
            _ => Err(bad(format!("Unknown method: {method}"))),
        }
    }
    fn create_tenant(&self, p: &Value) -> Result<Value> {
        let needed = ["adminName", "adminPassword", "userName", "userPassword"];
        let what = "tenant.create requires adminName, adminPassword, userName, userPassword";
        let [admin_name, admin_password, name, password] = all(p, needed, what)?;
        let given = |name| text(p, name).map(str::trim).filter(|t| !t.is_empty());
        let (id, label) = (given("tenantId").map_or_else(ids::object_id, Into::into), given("tenantLabel"));
        let dir = self.dir(&id, name);
        let place = place(&dir);
        let mut place = place.lock().unwrap();
        free(&dir)?;
        let admin = PrivateUserId::create(admin_name, admin_password)?;
        let mut user = PrivateUserId::create(name, password)?;
        user.ensure_user_key(password)?;
        std::fs::create_dir_all(&dir)?;
        let app = Tenant::create(NewTenant {
            id: &id,
            label,
            admin: &admin,
            admin_password,
            user: &user,
            password,
            keys: user.new_key_bag(password)?,
            at: App::location(&dir)?,
            admin_adds_devices: false,
            accept_old_entries: false,
        })
        .and_then(|t| {
            let public = admin.to_public();
            Admin {
                signing_public_key: public.user_signing_public_key,
                encryption_public_key: public.user_encryption_public_key,
                username: Some(admin.username.clone()),
                identity: Some(admin.clone()),
            }
            .save(&dir)?;
            App::adopt(&dir, t, password, text(p, "serverUrl").map(server))
        });
        // Nothing was there before, and nobody has seen it.
        let app = Arc::new(app.inspect_err(|_| _ = delete_dir(&dir))?);
        for db in names(p) {
            app.tenant().open_db(db)?;
        }
        *place = Arc::downgrade(&app);
        Ok(json!({
            "tenantId": id, "tenantLabel": label, "userId": name, "adminUserId": admin.username, "databases": names(p),
            "envDir": dir, "identityFile": dir.join("account.json"), "adminIdentity": admin,
        }))
    }
    fn join_tenant(&self, p: &Value) -> Result<Value> {
        let what = "identity.joinTenant requires joinResponse, user, password";
        let ([password], user) = (all(p, ["password"], what)?, identity(&p["user"])?.ok_or_else(|| bad(what))?);
        let r = match &p["joinResponse"] {
            Value::Null => return Err(bad(what)),
            Value::String(uri) => JoinResponse::from_uri(uri),
            v => serde_json::from_value(v.clone()).map_err(Into::into),
        };
        let r = r.map_err(|e| bad(format!("Not a join response: {e:#}")))?;
        let url = text(p, "serverUrl").or(r.server_url.as_deref()).map(server);
        let dir = self.dir(&r.tenant_id, &user.username);
        let place = place(&dir);
        let mut place = place.lock().unwrap();
        free(&dir)?;
        user.unlock(password).map_err(|_| refused(Code::NotAuthorized, "Wrong password for this identity"))?;
        std::fs::create_dir_all(&dir)?;
        let join = || -> Result<App> {
            let t = Tenant::join(&r, &user, password, user.new_key_bag(password)?, text(p, "sharePassword"), App::location(&dir)?)?;
            Admin {
                signing_public_key: r.admin_signing_public_key.clone(),
                encryption_public_key: r.admin_encryption_public_key.clone(),
                username: r.admin_username.clone(),
                identity: None,
            }
            .save(&dir)?;
            let app = App::adopt(&dir, t, password, url)?;
            // That this person may be here stands on the server only.
            if let Some(url) = url {
                pull_system(&app, url)?;
            }
            names(p).into_iter().try_for_each(|db| app.tenant().open_db(db).map(drop))?;
            Ok(app)
        };
        // So it can be tried again.
        let app = Arc::new(join().inspect_err(|_| _ = delete_dir(&dir))?);
        *place = Arc::downgrade(&app);
        Ok(json!({
            "tenantId": r.tenant_id, "tenantLabel": r.tenant_label, "userId": user.username, "databases": names(p),
            "envDir": dir, "identityFile": dir.join("account.json"), "serverUrl": url,
        }))
    }

    pub fn open(&self, p: &Value, tell: Arc<Tell>) -> Result<Session> {
        let [tenant, name, password] = all(p, ["tenantId", "userId", "password"], "session.open requires tenantId, userId, password")?;
        let dir = self.dir(tenant, name);
        let denied = |e: anyhow::Error| refused(Code::NotAuthorized, format!("{e:#}"));
        let app = share(&dir, password).map_err(denied)?;
        Session::open(app, dir, &names(p), tell).map_err(denied)
    }
}

pub fn pull_system(app: &App, url: &str) -> Result<()> {
    for db in SYSTEM {
        for files in [false, true] {
            app.sync_one(url, db, Part { files, sending: false }, None, &|_| ())?;
        }
    }
    Ok(())
}
fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        r => r.map(Some).with_context(|| format!("cannot read {}", path.display())),
    }
}
fn delete_dir(dir: &Path) -> Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
/// Nothing is ever overwritten, not even what nobody can open.
fn free(dir: &Path) -> Result<()> {
    let is_taken = App::is_in(dir) || dir.join(FORMER).exists();
    ensure!(!is_taken, refused(Code::BadRequest, "This person is in this tenant here already: open a session"));
    let is_empty = std::fs::read_dir(dir).map_or(true, |mut all| all.next().is_none());
    ensure!(is_empty, bad(format!("There are files without an account in {}: move them away first", dir.display())));
    Ok(())
}

/// The tenant of a person, which is open once however many sessions there are.
fn share(dir: &Path, password: &str) -> Result<Arc<App>> {
    let place = place(dir);
    let mut place = place.lock().unwrap();
    if let Some(app) = place.upgrade() {
        ensure!(app.is_password(password), "Wrong password");
        return Ok(app);
    }
    let app = match App::is_in(dir) {
        true => App::open(dir, password)?,
        false => take_over(dir, password)?,
    };
    let app = Arc::new(app);
    *place = Arc::downgrade(&app);
    Ok(app)
}
/// What the Node process kept stays as it is; nobody reads it again.
fn take_over(dir: &Path, password: &str) -> Result<App> {
    let old = read(&dir.join(FORMER))?.context("There is no such person in this tenant here")?;
    let old: Former = serde_json::from_slice(&old).context("identity.json is not valid")?;
    ensure!(old.version == 1, "Unsupported identity bundle version: {}", old.version);
    let user = &old.user;
    user.unlock(password)?;
    let wrapping = WrappingKey::derive(&user.user_encryption_key_pair.private_key, password)?;
    let keys = KeyBag::load(wrapping, &BASE64_STANDARD.decode(&old.key_bag_blob_base64)?)?;
    let at = App::location(dir)?;
    let tenant = Tenant::open(&old.tenant_id, &old.admin_signing_public_key, user, password, keys, at)?;
    let n = tenant.take_over_files(&dir.join("stores"), &dir.join("taking-over"))?;
    log!(Info, "took over {n} entries of the former client in {}", dir.display());
    Admin {
        signing_public_key: old.admin_signing_public_key,
        encryption_public_key: old.admin_encryption_public_key,
        username: old.admin_user.as_ref().map(|a| a.username.clone()),
        identity: old.admin_user,
    }
    .save(dir)?;
    App::adopt(dir, tenant, password, old.server_url.as_deref())
}
