//! One person at work in one tenant.
use crate::docs::{self, document, texts};
use crate::failure::{bad, refused, Code};
use crate::live::{self, Feed, Lines};
use crate::nav::Navs;
use crate::root::{identity, pull_system, text, Admin};
use crate::syncing::{Syncing, SYSTEM};
use anyhow::{ensure, Result};
use mindoodb_core::app::{App, FileReader, FileWriter};
use mindoodb_core::crypto::{fingerprint, Identity};
use mindoodb_core::db::Db;
use mindoodb_core::files::Attachment;
use mindoodb_core::fulltext::{TextConfig, TextSearch};
use mindoodb_core::join::{Approval, JoinRequest};
use mindoodb_core::query::{query_across, Filter, Query, QueryOptions, Source};
use mindoodb_core::server_admin::ServerAdmin;
use mindoodb_core::summary::UpdateOptions;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{edit::Path, ids, log};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Gets the id of a subscription, the event, and what there is to say.
pub type Tell = dyn Fn(&str, &str, Value) + Send + Sync;

const EVENT: &str = "sync-progress";

pub struct Session {
    id: String,
    app: Arc<App>,
    dir: PathBuf,
    /// In the order they were opened.
    names: Mutex<Vec<String>>,
    /// Those that are kept here and synced now and then. The others are asked of the server each time.
    local: Arc<Mutex<BTreeSet<String>>>,
    navs: Navs,
    lines: Lines,
    syncing: Arc<Syncing>,
    told: Arc<Mutex<BTreeSet<String>>>,
    tell: Arc<Tell>,
    is_closed: AtomicBool,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

fn ok() -> Value {
    json!({ "ok": true })
}
fn need<'v>(p: &'v Value, name: &str) -> Result<&'v str> {
    text(p, name).ok_or_else(|| bad(format!("Missing '{name}' parameter")))
}
fn list(v: &Value) -> Option<Vec<String>> {
    v.as_array().map(|_| texts(v).into_iter().map(Into::into).collect())
}
fn path(v: &Value) -> Result<Path> {
    serde_json::from_value(v.clone()).map_err(|_| bad("the path is not valid"))
}

impl Session {
    pub(crate) fn open(app: Arc<App>, dir: PathBuf, dbs: &[&str], tell: Arc<Tell>) -> Result<Self> {
        for db in dbs {
            if let Err(e) = app.tenant().open_db(db) {
                // That this person may be here can stand on the server only.
                let Some(url) = app.server() else { return Err(e) };
                log!(Info, "opening {db} did not work, asking the server who may: {e:#}");
                pull_system(&app, &url)?;
                app.tenant().open_db(db)?;
            }
        }
        let mut names: Vec<String> = vec![];
        for db in dbs {
            if !names.iter().any(|n| n == db) {
                names.push(db.to_string());
            }
        }
        let local = Arc::new(Mutex::new(names.iter().cloned().collect()));
        let told = Arc::new(Mutex::new(BTreeSet::<String>::new()));
        let (to, listeners) = (tell.clone(), told.clone());
        let hear = move |step: &Value| {
            let all: Vec<String> = listeners.lock().unwrap().iter().cloned().collect();
            all.iter().for_each(|id| to(id, EVENT, step.clone()));
        };
        let syncing = Syncing::start(app.clone(), local.clone(), Box::new(hear));
        let (navs, lines) = Default::default();
        let is_closed = AtomicBool::new(false);
        Ok(Self { id: ids::object_id(), app, dir, names: Mutex::new(names), local, navs, lines, syncing, told, tell, is_closed })
    }
    pub fn info(&self) -> Value {
        json!({ "sessionId": self.id, "sessionToken": self.id, "databases": self.names() })
    }
    pub fn close(&self) {
        if self.is_closed.swap(true, Ordering::Relaxed) {
            return;
        }
        self.told.lock().unwrap().clear();
        self.syncing.close();
        self.lines.close_all();
        self.navs.clear();
    }
    fn names(&self) -> Vec<String> {
        self.names.lock().unwrap().clone()
    }
    fn is_remote(&self, db: &str) -> bool {
        !self.local.lock().unwrap().contains(db)
    }
    /// Only what this session opened. One that is on the server first is as it is there now.
    fn known<'p>(&self, p: &'p Value, name: &str) -> Result<&'p str> {
        let db = need(p, name)?;
        let is_open = self.names.lock().unwrap().iter().any(|n| n == db);
        ensure!(is_open, bad(format!("Database \"{db}\" is not open in this session")));
        if self.is_remote(db) {
            self.syncing.refresh_docs(db, false)?;
        }
        Ok(db)
    }
    fn db(&self, p: &Value) -> Result<Db<'_>> {
        self.app.tenant().open_db(self.known(p, "db")?)
    }
    /// To the server at once, if it is there first.
    fn wrote(&self, db: &str) -> Result<()> {
        if self.is_remote(db) {
            self.syncing.refresh_docs(db, true)?;
        }
        Ok(())
    }
    /// The databases of joined documents have to be open as well.
    fn check_joins(&self, query: &Value) -> Result<()> {
        for join in query["include"].as_object().into_iter().flat_map(|all| all.values()) {
            if join["db"].is_string() {
                self.known(join, "db")?;
            }
            self.check_joins(join)?;
        }
        Ok(())
    }

    pub fn call(&self, method: &str, p: &Value) -> Result<Value> {
        ensure!(!self.is_closed.load(Ordering::Relaxed), refused(Code::SessionClosed, "The session is closed"));
        match method {
            "session.close" => self.close(),
            "session.refresh" => {
                self.server("session.refresh")?;
                let sending: &[bool] = match p["direction"].as_str() {
                    Some("push") => &[true],
                    Some("pull") => &[false],
                    _ => &[true, false],
                };
                let db = text(p, "db");
                if db.is_some_and(|d| !SYSTEM.contains(&d) && self.is_remote(d)) {
                    self.known(p, "db")?;
                    return Ok(json!({ "pulled": false, "reconciled": false, "pushed": false, "databases": [] }));
                }
                return self.syncing.refresh(db, sending);
            }
            "session.awaitIndexReady" => {
                let all = text(p, "db").map_or_else(|| self.names(), |d| vec![d.into()]);
                for db in all {
                    self.db(&json!({ "db": db }))?.summary()?.update()?;
                }
                return Ok(json!({ "ready": true }));
            }
            "session.listDatabases" => return Ok(json!({ "databases": self.names() })),
            "session.openDatabase" => return self.open_database(p),
            "session.setServerUrl" => {
                self.set_server(p["serverUrl"].as_str())?;
                return Ok(json!({ "serverUrl": self.app.server() }));
            }
            "session.publishToServer" => return self.publish(p),
            "session.watchSync" => _ = self.told.lock().unwrap().insert(need(p, "subscriptionId")?.into()),
            "session.unwatchSync" => _ = self.told.lock().unwrap().remove(need(p, "subscriptionId")?),
            "session.getBackgroundSync" => return Ok(json!({ "enabled": self.syncing.is_wanted() })),
            "session.setBackgroundSync" => {
                let on = p["enabled"].as_bool().ok_or_else(|| bad("enabled must be a boolean"))?;
                self.syncing.want(on);
                return Ok(json!({ "enabled": on }));
            }
            "tenant.approveJoinRequest" => return self.approve(p),
            "tenant.inspectJoinRequest" => return self.inspect(p),
            "tenant.getLabel" => return Ok(json!({ "tenantId": self.app.tenant().id(), "label": self.app.tenant().label()? })),
            "tenant.setLabel" => return self.set_label(p),
            "keybag.createDocKey" => {
                let id = text(p, "keyId").ok_or_else(|| bad("keybag.createDocKey requires keyId"))?;
                self.app.create_key(id)?;
                return Ok(json!({ "keyId": id, "keys": self.app.tenant().keys().scoped_ids() }));
            }
            "keybag.listKeys" => {
                let keys = self.app.tenant().keys();
                let one = |k: mindoodb_core::keys::KeyDetail| json!({ "scopedKeyId": k.scoped_id, "createdAt": k.created_at, "addedAt": k.added_at, "keyLengthBits": k.bits, "versionIndex": k.version });
                return Ok(json!({ "keys": keys.scoped_ids(), "details": keys.details().into_iter().map(one).collect::<Vec<_>>() }));
            }
            // Every new key is saved right away.
            "keybag.persist" => {}
            "db.queryAcross" => return self.query_across(p),
            "db.liveQuery.start" => {
                let (id, db) = (need(p, "subscriptionId")?, self.known(p, "db")?);
                self.check_joins(&p["query"])?;
                live::query(&self.lines, self.app.clone(), self.tell.clone(), id, db, &p["query"], &p["options"])?;
            }
            "db.liveQuery.stop" => self.lines.close(need(p, "subscriptionId")?),
            "changes.iterateSince" => {
                let (id, db) = (need(p, "subscriptionId")?, self.known(p, "db")?);
                live::changes(&self.lines, self.app.clone(), self.tell.clone(), id, db, live::place(&p["cursor"]), Feed::of(p))?;
            }
            "view.openNavigator" | "view.createNavigator" => {
                match p["sources"].as_array().filter(|s| !s.is_empty()) {
                    Some(all) => all.iter().try_for_each(|s| self.known(s, "db").map(drop))?,
                    None => _ = self.known(p, "db")?,
                }
                return Ok(json!({ "navigatorId": self.navs.open(&self.app, p)? }));
            }
            "nav.call" => {
                let args = p["args"].as_array().map_or(&[][..], |a| a);
                let nav = self.navs.get(need(p, "navigatorId")?)?;
                return Ok(json!({ "result": nav.call(need(p, "method")?, args)? }));
            }
            "nav.subscribe" => {
                let (nav, id) = (self.navs.get(need(p, "navigatorId")?)?, need(p, "subscriptionId")?);
                let shown = nav.clone();
                live::view(&self.lines, self.tell.clone(), id, |f| self.app.watch_view(&nav.db, &nav.design, f), move || shown.refresh())?;
                nav.told.lock().unwrap().push(id.into());
                // What came between opening the view and now.
                nav.refresh()?;
            }
            "nav.unsubscribe" => self.lines.close(need(p, "subscriptionId")?),
            "nav.dispose" => {
                let told = self.navs.remove(need(p, "navigatorId")?).map(|n| std::mem::take(&mut *n.told.lock().unwrap()));
                told.iter().flatten().for_each(|id| self.lines.close(id));
            }
            _ => return self.in_db(method, p),
        }
        Ok(ok())
    }
    /// What is about one database.
    fn in_db(&self, method: &str, p: &Value) -> Result<Value> {
        // Known methods first: a wrong name is a wrong name, with a database or without.
        let Some((group, what)) =
            method.split_once('.').filter(|(g, _)| ["documents", "db", "fulltext", "changes", "attachments"].contains(g))
        else {
            return Err(bad(format!("Unknown method: {method}")));
        };
        let name = need(p, "db")?;
        let db = || self.db(p);
        let doc = || Ok::<_, anyhow::Error>((db()?, self.app.tenant().open_db(name)?.get(need(p, "docId")?)?));
        let o = &p["options"];
        Ok(match (group, what) {
            ("documents", "get") => {
                let (_, d) = doc()?;
                let types = if o["fieldTypes"] == true { Some(docs::field_types(&d)?) } else { None };
                let mut out = document(d)?;
                if let Some(types) = types {
                    out["fieldTypes"] = types;
                }
                out
            }
            ("documents", "list") => json!({ "ids": db()?.doc_ids(&texts(&o["idPrefix"]))? }),
            ("documents", "listDeleted") => json!({ "ids": db()?.deleted_doc_ids(&texts(&o["idPrefix"]))? }),
            ("documents", "getHeadCursor") => json!({ "cursor": live::cursor(db()?.latest_change()) }),
            ("documents", "create") => {
                let d = document(docs::create(&db()?, o)?)?;
                self.wrote(name)?;
                d
            }
            ("documents", "createMany") => {
                let all = docs::create_all(&db()?, &p["inputs"])?.into_iter().map(document).collect::<Result<Vec<_>>>()?;
                self.wrote(name)?;
                json!({ "documents": all })
            }
            ("documents", "update") => self.update(p)?,
            ("documents", "delete" | "deleteMany" | "undelete") => {
                match what {
                    "delete" => db()?.delete(need(p, "docId")?)?,
                    "undelete" => db()?.undelete(need(p, "docId")?)?,
                    _ => db()?.delete_all(&texts(&p["docIds"]))?,
                }
                self.wrote(name)?;
                ok()
            }
            ("documents", "getRichText") => {
                let ((_, mut d), at) = (doc()?, path(&p["path"])?);
                json!({ "path": at, "spans": d.spans(at)?, "heads": d.heads() })
            }
            ("documents", "getTextCursors" | "resolveTextCursors") => {
                db()?;
                let what_for = if what == "getTextCursors" { &p["positions"] } else { &p["cursors"] };
                let what_for = if what_for.is_null() { json!([]) } else { what_for.clone() };
                let args = json!([need(p, "docId")?, p["path"], what_for, { "heads": p["heads"] }]);
                self.app
                    .database(name, &json!({ "call": what, "args": args }).to_string())?
                    .map_or(Ok(Value::Null), |v| serde_json::from_str(&v))?
            }
            ("documents", "listHistory") => {
                let mut all = vec![];
                for r in db()?.history(need(p, "docId")?)? {
                    let mut r = r?;
                    all.push(json!({
                        "data": r.doc.to_json()?, "heads": r.doc.heads(), "isDeleted": r.doc.deleted,
                        "changeCreatedAt": r.entry.created_at, "changeCreatedByPublicKey": r.entry.created_by_public_key,
                    }));
                }
                json!({ "history": all })
            }
            ("documents", "getAtRevision") => {
                let at = p["timestamp"].as_f64().ok_or_else(|| bad("timestamp must be a number"))?;
                json!({ "document": db()?.get_at(need(p, "docId")?, at as i64)?.map(document).transpose()? })
            }
            ("db", "query") => {
                self.known(p, "db")?;
                self.check_joins(&p["query"])?;
                ask(&self.app, name, &p["query"], o)?
            }
            ("db", "aggregate") => {
                self.known(p, "db")?;
                serde_json::from_str(&self.app.aggregate(name, &p["request"].to_string())?)?
            }
            ("fulltext", "getSetup") => json!({ "config": db()?.text_setup()? }),
            ("fulltext", "setSetup") => {
                let config = &p["config"];
                let new = TextConfig::from_json(config);
                ensure!(new.is_some() || config.is_null(), bad("the full-text configuration is not valid"));
                db()?.set_text_setup(new.as_ref())?;
                self.wrote(name)?;
                ok()
            }
            ("changes", "read") => {
                let limit = p["limit"].as_i64().unwrap_or(100).clamp(1, 10_000) as usize;
                let from = live::place(&p["cursor"]);
                let (all, at, more) = Feed::of(p).part(&db()?, from, limit)?;
                json!({ "changes": all, "cursor": live::cursor(at), "done": !more })
            }
            ("changes", "count") => json!({ "count": Feed::of(p).count(&db()?, live::place(&p["cursor"]))? }),
            ("attachments", "list") => json!({ "attachments": docs::files(&doc()?.1)? }),
            ("attachments", "remove") => {
                let (db, mut d) = doc()?;
                let file = find(&d, p)?;
                db.edit(&mut d, |d| d.remove_attachment(&file.attachment_id))?;
                self.wrote(name)?;
                json!({ "heads": d.heads() })
            }
            _ => return Err(bad(format!("Unknown method: {method}"))),
        })
    }
    fn update(&self, p: &Value) -> Result<Value> {
        let base = list(&p["baseHeads"]);
        let update = docs::update(&p["operations"], base.clone().filter(|b| !b.is_empty()))?;
        let db = self.db(p)?;
        let mut d = db.get(need(p, "docId")?)?;
        let before: HashSet<String> = d.heads().into_iter().collect();
        db.update(&mut d, update)?;
        self.wrote(need(p, "db")?)?;
        let mut out = json!({ "heads": d.heads() });
        if let Some(base) = base {
            out["conflictExpected"] = (before != base.into_iter().collect()).into();
        }
        Ok(out)
    }
    fn query_across(&self, p: &Value) -> Result<Value> {
        let all = p["sources"].as_array().filter(|s| !s.is_empty()).ok_or_else(|| bad("sources must list at least one database"))?;
        let mut sources = vec![];
        for s in all {
            let mut one = Source::from(&self.db(s)?);
            one.origin = text(s, "origin").or(text(s, "db")).map(Into::into);
            let given = |name: &str| Some(&s[name]).filter(|v| !v.is_null());
            one.filter = given("filter").map(Filter::from_json).transpose()?;
            one.text = given("text").map(TextSearch::from_json).transpose()?;
            one.id_prefixes = given("idPrefix").map(|v| texts(v).into_iter().map(Into::into).collect());
            sources.push(one);
        }
        let query = if p["query"].is_null() { json!({}) } else { p["query"].clone() };
        let query = Query::from_json(&query, &|name| self.db(&json!({ "db": name })))?;
        Ok(serde_json::to_value(query_across(&sources, &query, &UpdateOptions::default())?)?)
    }

    // ---- files

    pub fn read(&self, p: &Value) -> Result<Reader> {
        let (db, d) = {
            let db = self.db(p)?;
            let d = db.get(need(p, "docId")?)?;
            (db, d)
        };
        let file = find(&d, p)?;
        if self.is_remote(need(p, "db")?) {
            self.app.fetch_file(self.server("this")?.as_str(), need(p, "db")?, &file)?;
        }
        drop(db);
        let from = self.app.open_file(need(p, "db")?, &d.id, &file.attachment_id)?;
        Ok(Reader { from, at: Mutex::new(p["startOffset"].as_u64().unwrap_or(0)) })
    }
    pub fn write(&self, p: &Value) -> Result<Writer> {
        let (db, doc) = (self.known(p, "db")?.to_string(), need(p, "docId")?.to_string());
        self.app.tenant().open_db(&db)?.get(&doc)?;
        let to = self.app.write_file(&db, &doc, need(p, "fileName")?, text(p, "mimeType").unwrap_or("application/octet-stream"))?;
        let server = if self.is_remote(&db) { Some(self.syncing.clone()) } else { None };
        Ok(Writer { app: self.app.clone(), to, db, doc, server })
    }

    // ---- the server

    fn server(&self, what: &str) -> Result<String> {
        let missing = || bad(format!("{what} needs a serverUrl (session.setServerUrl or session.publishToServer)"));
        self.app.server().ok_or_else(missing)
    }
    fn set_server(&self, url: Option<&str>) -> Result<()> {
        self.app.set_server(url.map(|u| u.trim_end_matches('/')).filter(|u| !u.is_empty()))?;
        self.syncing.follow_server();
        Ok(())
    }
    fn open_database(&self, p: &Value) -> Result<Value> {
        let id = text(p, "dbId").ok_or_else(|| bad("Missing dbId"))?;
        let mode = text(p, "mode").unwrap_or("local");
        ensure!(["local", "remote"].contains(&mode), bad(format!("Invalid database mode: {mode}")));
        let is_open = self.names.lock().unwrap().iter().any(|n| n == id);
        if is_open {
            let now = if self.is_remote(id) { "remote" } else { "local" };
            ensure!(now == mode, bad(format!("Database \"{id}\" is already open in {now} mode")));
        } else {
            if mode == "remote" {
                let what = "Remote database open requires a serverUrl (call session.setServerUrl or publishToServer first)";
                ensure!(self.app.server().is_some(), bad(what));
            }
            self.app.tenant().open_db(id)?;
            if mode == "remote" {
                self.syncing.refresh_docs(id, false)?;
            } else {
                self.local.lock().unwrap().insert(id.into());
            }
            self.names.lock().unwrap().push(id.into());
        }
        Ok(json!({ "dbId": id, "mode": mode, "databases": self.names() }))
    }

    // ---- the administrator

    /// Whose identity it is, if the program or this directory has it.
    fn admin_id(&self, p: &Value) -> Result<Option<PrivateUserId>> {
        Ok(identity(&p["adminIdentity"])?.or(Admin::load(&self.dir)?.identity))
    }
    fn unlock(admin: &PrivateUserId, password: &str) -> Result<Identity> {
        admin.unlock(password).map_err(|_| refused(Code::NotAuthorized, "Wrong admin password"))
    }
    fn send_system(&self, admin: Option<&Identity>) -> Result<Vec<Value>> {
        self.app.server().map_or(Ok(vec![]), |_| self.syncing.send_system(admin))
    }
    fn publish(&self, p: &Value) -> Result<Value> {
        let url = text(p, "serverUrl").ok_or_else(|| bad("session.publishToServer requires serverUrl"))?.trim_end_matches('/');
        let (system, system_password) = (identity(&p["systemAdminUser"])?, text(p, "systemAdminPassword"));
        let both = "session.publishToServer needs systemAdminUser and systemAdminPassword together";
        ensure!(system.is_some() == system_password.is_some(), bad(both));
        let id = self.admin_id(p)?;
        let admin = id.as_ref().zip(text(p, "adminPassword")).map(|(a, password)| Self::unlock(a, password)).transpose()?;
        let system = system
            .zip(system_password)
            .map(|(s, password)| s.unlock(password).map_err(|_| refused(Code::NotAuthorized, "Wrong system administrator password")));
        let system = system.transpose()?;
        let nobody = || bad("session.publishToServer needs adminPassword, or systemAdminUser and systemAdminPassword");
        let who = system.as_ref().or(admin.as_ref()).ok_or_else(nobody)?;
        let mut public = id.as_ref().map_or_else(|| Admin::load(&self.dir).map(|a| a.public()), |a| Ok(a.to_public()))?;
        if let Some(name) = text(p, "adminUsername") {
            public.username = name.into();
        }
        self.app.tenant().publish_to_server(&ServerAdmin::new(url, who), &public, admin.as_ref())?;
        self.set_server(Some(url))?;
        // Without who belongs to the tenant and their keys on the server, nobody can sync.
        Ok(json!({ "ok": true, "serverUrl": url, "pushed": self.send_system(admin.as_ref())? }))
    }
    fn approve(&self, p: &Value) -> Result<Value> {
        ensure!(!p["joinRequest"].is_null(), bad("tenant.approveJoinRequest requires joinRequest"));
        let password = text(p, "adminPassword").ok_or_else(|| bad("tenant.approveJoinRequest requires adminPassword"))?;
        let request = request(&p["joinRequest"])?;
        let id = self.admin_id(p)?;
        let admin = if p["adminSigningKey"].is_null() {
            let missing = "tenant.approveJoinRequest requires adminSigningKey or adminIdentity (or a session that created the tenant)";
            Self::unlock(id.as_ref().ok_or_else(|| bad(missing))?, password)?
        } else {
            let key =
                serde_json::from_value(p["adminSigningKey"].clone()).map_err(|e| bad(format!("adminSigningKey is not valid: {e}")))?;
            self.app.tenant().admin_with_key(&key, password).map_err(|_| refused(Code::NotAuthorized, "Wrong admin password"))?
        };
        let (known, own) = (Admin::load(&self.dir)?, self.app.server());
        let keys: Option<Vec<&str>> = p["sharedDocKeyIds"].is_array().then(|| texts(&p["sharedDocKeyIds"]));
        let r = self.app.tenant().approve_join(
            &admin,
            &request,
            &Approval {
                username: text(p, "username"),
                label: text(p, "label"),
                admin_username: text(p, "adminUsername").or(id.as_ref().map(|a| a.username.as_str())).or(known.username.as_deref()),
                tenant_label: text(p, "tenantLabel"),
                server_url: text(p, "serverUrl").or(own.as_deref()),
                keys: keys.as_deref(),
                root_encryption_key: Some(known.encryption_public_key.as_str()).filter(|k| !k.is_empty()),
                ..Default::default()
            },
        )?;
        let is_object = text(p, "format") == Some("object");
        let response = if is_object { json!(r) } else { r.to_uri()?.into() };
        // Only with this on the server can the new member sync.
        let pushed = self.send_system(id.is_some().then_some(&admin))?;
        Ok(json!({ "format": if is_object { "object" } else { "uri" }, "joinResponse": response, "pushed": pushed }))
    }
    fn inspect(&self, p: &Value) -> Result<Value> {
        ensure!(!p["joinRequest"].is_null(), bad("tenant.inspectJoinRequest requires joinRequest"));
        let (r, tenant) = (request(&p["joinRequest"])?, self.app.tenant());
        let there = match &r.username {
            None => Value::Null,
            Some(name) => {
                let (devices, wipe) = (tenant.user_devices(name)?, tenant.device_keys(name)?.wipe);
                let one = |d: &mindoodb_core::people::Device| {
                    let wiped = wipe.contains(&d.signing_public_key);
                    Ok(
                        json!({ "label": d.label, "signingPublicKeyFingerprint": fingerprint(&d.signing_public_key), "wipeRequested": wiped }),
                    )
                };
                let is_known = devices.iter().any(|d| d.signing_public_key == r.signing_public_key);
                let all = devices.iter().map(one).collect::<Result<Vec<_>>>()?;
                json!({ "exists": !devices.is_empty(), "deviceAlreadyGranted": is_known, "devices": all })
            }
        };
        Ok(json!({
            "version": r.v, "username": r.username, "label": r.label,
            "signingPublicKey": r.signing_public_key, "encryptionPublicKey": r.encryption_public_key,
            "signingPublicKeyFingerprint": fingerprint(&r.signing_public_key),
            "encryptionPublicKeyFingerprint": fingerprint(&r.encryption_public_key),
            "hasUserKey": r.user_public_key.is_some(), "requestedDocKeyIds": r.requested_doc_key_ids, "directoryUser": there,
        }))
    }
    fn set_label(&self, p: &Value) -> Result<Value> {
        let label = text(p, "label").map(str::trim).filter(|l| !l.is_empty());
        let label = label.ok_or_else(|| bad("tenant.setLabel requires a non-empty label"))?;
        let password = text(p, "adminPassword").ok_or_else(|| bad("tenant.setLabel requires adminPassword"))?;
        let missing = "tenant.setLabel needs the tenant admin (adminIdentity, or a session that created the tenant)";
        let id = self.admin_id(p)?.ok_or_else(|| refused(Code::NotAuthorized, missing))?;
        let admin = Self::unlock(&id, password)?;
        self.app.tenant().set_label(&admin, label)?;
        Ok(json!({ "label": label, "pushed": self.send_system(Some(&admin))? }))
    }
}
pub fn ask(app: &App, db: &str, query: &Value, options: &Value) -> Result<Value> {
    let query = Query::from_json(query, &|name| app.tenant().open_db(name))?;
    // The former client answered such queries without looking at the documents, and wrongly.
    let full_scan = options["allowFullScan"] == true || query.asks_witness()?;
    let options = QueryOptions { full_scan, update: UpdateOptions::default() };
    Ok(serde_json::to_value(app.tenant().open_db(db)?.query_with(&query, &options)?)?)
}
fn request(v: &Value) -> Result<JoinRequest> {
    let r = match v {
        Value::String(uri) => JoinRequest::from_uri(uri),
        v => serde_json::from_value(v.clone()).map_err(Into::into),
    };
    r.map_err(|e| bad(format!("Not a join request: {e:#}")))
}
/// By its id, or the first of that name.
fn find(d: &mindoodb_core::doc::Document, p: &Value) -> Result<Attachment> {
    let (id, name) = (text(p, "attachmentId"), text(p, "fileName"));
    let found = d.attachments()?.into_iter().find(|a| match id {
        Some(id) => a.attachment_id == id,
        None => Some(a.file_name.as_str()) == name,
    });
    found.ok_or_else(|| refused(Code::NotFound, format!("Attachment not found: {}", id.or(name).unwrap_or_default())))
}

/// A file, piece by piece.
pub struct Reader {
    from: FileReader,
    at: Mutex<u64>,
}
impl Reader {
    pub fn next(&self) -> Result<Option<Vec<u8>>> {
        const PIECE: u64 = 256 * 1024;
        let mut at = self.at.lock().unwrap();
        let piece = self.from.read(*at, PIECE)?;
        *at += piece.len() as u64;
        Ok(Some(piece).filter(|p| !p.is_empty()))
    }
}
pub struct Writer {
    app: Arc<App>,
    to: FileWriter,
    db: String,
    doc: String,
    /// Where it goes at once.
    server: Option<Arc<Syncing>>,
}
impl Writer {
    pub fn write(&self, bytes: Vec<u8>) -> Result<()> {
        self.to.write(bytes)
    }
    pub fn finish(&self) -> Result<Value> {
        let id = self.to.finish()?;
        let mut d = self.app.tenant().open_db(&self.db)?.get(&self.doc)?;
        let file = find(&d, &json!({ "attachmentId": id }))?;
        if let Some(s) = &self.server {
            s.refresh_docs(&self.db, true)?;
        }
        Ok(json!({ "attachment": docs::file(&file), "heads": d.heads() }))
    }
    pub fn cancel(&self) {
        self.to.cancel()
    }
}
