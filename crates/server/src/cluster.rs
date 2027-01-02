//! Several servers with the same tenants, and `/system/cluster/*` to administer that
//! (reference: `ClusterManager.ts`, `ClusterJobRunner.ts`, `ClusterAuditLog.ts`,
//! `clusterHttp.ts`).
//!
//! Each server answers for itself only: they trust each other with encrypted data, not
//! with administration. Nothing here names a document or who wrote it.
use crate::admin::{optional, Who};
use crate::config::{iso, Config};
use crate::devices::Index;
use crate::host::Host;
use crate::http::{at_most_chars, blocking, Fail, Server, R, S};
use crate::hub::{Hub, ServerInfo, TrustedServer};
use crate::live::{News, What};
use crate::peer_url;
use crate::peers::{redact, PeerLogins, Role, Settings, Trouble};
use crate::replicator::{health, unique, Health, Replicator, Scope, LAST_CALL};
use anyhow::Result;
use axum::body::Body;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use mindoodb_core::lock::Mutex;
use mindoodb_core::log;
use mindoodb_core::rights::USER_DIRECTORY_DB;
use mindoodb_core::tenant::Kind;
use mindoodb_core::trust::DIRECTORY_DB;
use mindoodb_core::{ids, now_ms, validate, Identity};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Instant;
use tokio::sync::broadcast;

const MAX_JOBS: usize = 200;
const MAX_AUDIT_FILE: u64 = 5 * 1024 * 1024;
const MAX_KEY: usize = 8192;

pub struct Cluster {
    pub hub: Arc<Hub>,
    pub peers: PeerLogins,
    index: Arc<Index>,
    news: broadcast::Sender<News>,
    config: Arc<RwLock<Config>>,
    identity: OnceLock<Identity>,
    replicators: Mutex<Vec<Arc<Replicator>>>,
    started: AtomicBool,
    jobs: Mutex<VecDeque<Job>>,
    audit: Audit,
}
impl Drop for Cluster {
    fn drop(&mut self) {
        // Without waiting: this may be one of their threads.
        self.all().iter().for_each(|r| r.halt());
    }
}
impl Cluster {
    pub(crate) fn new(hub: Arc<Hub>, index: Arc<Index>, news: broadcast::Sender<News>, config: Arc<RwLock<Config>>) -> Arc<Self> {
        let audit = Audit(Mutex::new(hub.dir().join("cluster").join("audit.jsonl")));
        let (peers, identity, replicators, started, jobs) = Default::default();
        let new = Arc::new(Self { hub, peers, index, news, config, identity, replicators, started, jobs, audit });
        new.reload();
        new
    }
    pub(crate) fn listen(&self) -> broadcast::Receiver<News> {
        self.news.subscribe()
    }
    /// Of this server.
    pub fn role(&self) -> Role {
        let config = self.config.read().unwrap();
        serde_json::from_value(config.json()["cluster"]["role"].clone()).unwrap_or_default()
    }
    pub(crate) fn identity(&self) -> Result<&Identity> {
        if self.identity.get().is_none() {
            let _ = self.identity.set(self.hub.unlock()?);
        }
        Ok(self.identity.get().expect("just set"))
    }
    /// The server that has this token.
    pub fn server_of(&self, token: &str) -> Option<TrustedServer> {
        self.peers.server_of(&self.hub.trusted_servers(), token)
    }
    fn all(&self) -> Vec<Arc<Replicator>> {
        self.replicators.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub fn replicator(&self, name: &str) -> Option<Arc<Replicator>> {
        self.all().into_iter().find(|r| r.name == name)
    }

    /// Follows the list of trusted servers. Those that stay keep what they know.
    pub fn reload(self: &Arc<Self>) {
        let mut all = self.replicators.lock().unwrap_or_else(|e| e.into_inner());
        let servers: Vec<TrustedServer> = self.hub.trusted_servers().into_iter().filter(|s| s.url().is_some()).collect();
        all.retain(|r| {
            let stays = servers.iter().any(|s| s.info.name == r.name);
            if !stays {
                r.halt();
            }
            stays
        });
        for s in servers {
            let known = all.iter().find(|r| r.name == s.info.name).cloned();
            match known {
                Some(r) => r.update(s),
                None => all.push(Arc::new(Replicator::new(s, Arc::downgrade(self)))),
            }
        }
        if self.is_started() {
            all.iter().for_each(Replicator::start);
        }
    }
    /// Syncs by itself from now on.
    pub fn start(self: &Arc<Self>) {
        self.started.store(true, Ordering::Relaxed);
        self.reload();
    }
    pub fn stop(&self) {
        self.started.store(false, Ordering::Relaxed);
        let all = std::mem::take(&mut *self.replicators.lock().unwrap_or_else(|e| e.into_inner()));
        all.iter().for_each(|r| r.halt());
        let end = Instant::now() + LAST_CALL;
        all.iter().for_each(|r| r.stop_until(end));
    }
    pub fn is_started(&self) -> bool {
        self.started.load(Ordering::Relaxed)
    }
    /// A store has something new. `origin`: the server it came from.
    pub(crate) fn changed(&self, host: &Host, db: &str, kind: Kind, origin: Option<&str>) -> Result<()> {
        let tenant = host.tenant.id();
        let data = {
            // Telling others is no reason to keep it open.
            let store = host.tenant.open_store(db, kind).map_or_else(|| host.store(db, kind), Ok)?;
            let s = store.lock().unwrap();
            json!({ "dbId": db, "storeKind": kind.name(), "epoch": s.epoch, "maxReceiptOrder": s.max_order() })
        };
        if kind == Kind::Docs && [DIRECTORY_DB, USER_DIRECTORY_DB].contains(&db) {
            self.index.changed(tenant);
        }
        // An error only means that nobody listens.
        let _ = self.news.send(News { tenant: tenant.into(), origin: origin.map(String::from), what: What::Change(kind, data) });
        self.all().iter().for_each(|r| r.heard_here(tenant, db, kind, origin));
        Ok(())
    }

    pub fn topology(&self) -> Value {
        let peers: Vec<Value> = self.all().iter().map(|r| r.topology()).collect();
        json!({ "server": { "name": self.hub.info().name, "role": self.role() }, "peers": peers })
    }
    /// The server is as well as the worst of its links.
    pub fn status(&self) -> Value {
        let (peers, reasons): (Vec<Value>, Vec<_>) = self.all().iter().map(|r| r.status()).unzip();
        let reasons = unique(reasons.into_iter().flatten());
        let health = if peers.is_empty() { Health::Ok } else { health(&reasons) };
        json!({
            "server": self.hub.info().name, "health": health, "reasons": reasons, "autoSyncEnabled": self.is_started(),
            "generatedAt": iso(now_ms()), "peers": peers,
        })
    }
    pub fn tenant_status(&self, id: &str) -> Value {
        let peers: Vec<Value> = self.all().iter().map(|r| json!({ "name": r.name, "tenant": r.tenant(id) })).collect();
        json!({ "tenantId": id, "generatedAt": iso(now_ms()), "peers": peers })
    }
    /// Other servers with this tenant, and nothing about other tenants.
    pub fn mirrors(&self, tenant: &str) -> Vec<Value> {
        let found = self.all().into_iter().filter(|r| r.tenant(tenant).is_some());
        found.filter_map(|r| Some(json!({ "name": r.name, "url": r.url()?, "role": r.settings().role }))).collect()
    }
}

/// Something an administrator started.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub kind: Action,
    pub scope: Value,
    /// `queued`, `running`, `succeeded` or `failed`
    pub state: &'static str,
    created_at: String,
    started_at: Option<String>,
    finished_at: Option<String>,
    progress: Value,
    pub result: Option<Done>,
    pub error: Option<String>,
    error_class: Option<Trouble>,
    requested_by: String,
}
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Done {
    pub transferred_entries: usize,
    pub transferred_bytes: usize,
    pub rejected_entries: usize,
    pub tenants_processed: usize,
    pub databases_processed: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Sync,
    /// The same: what was refused is offered again with every run.
    RetryRejected,
    RefreshIntersection,
    Pause,
    Resume,
}
#[derive(Clone, Debug, Default)]
pub struct Target {
    pub peer: Option<String>,
    pub tenant: Option<String>,
    pub db: Option<String>,
}
impl Target {
    fn json(&self) -> Value {
        let mut v = json!({});
        for (name, x) in [("peer", &self.peer), ("tenantId", &self.tenant), ("dbId", &self.db)] {
            if let Some(x) = x {
                v[name] = json!(x);
            }
        }
        v
    }
}
impl Cluster {
    pub fn job(&self, id: &str) -> Option<Job> {
        self.jobs.lock().unwrap().iter().find(|j| j.id == id).cloned()
    }
    /// Newest first.
    pub fn jobs(&self, limit: usize) -> Vec<Job> {
        self.jobs.lock().unwrap().iter().rev().take(limit).cloned().collect()
    }
    fn change_job(&self, id: &str, change: impl FnOnce(&mut Job)) {
        if let Some(j) = self.jobs.lock().unwrap().iter_mut().find(|j| j.id == id) {
            change(j);
        }
    }
    /// Starts it and returns at once. Err if there is no such server.
    pub fn run(self: &Arc<Self>, kind: Action, on: &Target, by: &str) -> Result<Job, String> {
        let mut targets = self.all();
        targets.retain(|r| on.peer.as_ref().is_none_or(|p| *p == r.name));
        if targets.is_empty() {
            let (detail, why) = match &on.peer {
                Some(p) => ("unknown peer", format!("Unknown peer: {p}")),
                None => ("no peers configured", "No peers configured".to_string()),
            };
            self.audit
                .write(json!({ "actor": by, "action": kind, "scope": on.json(), "jobId": null, "outcome": "rejected", "detail": detail }));
            return Err(why);
        }
        let job = Job {
            id: ids::uuid_v4(),
            kind,
            scope: on.json(),
            state: "queued",
            created_at: iso(now_ms()),
            started_at: None,
            finished_at: None,
            progress: json!({ "total": targets.len(), "completed": 0 }),
            result: None,
            error: None,
            error_class: None,
            requested_by: by.into(),
        };
        // Before it runs, in case the server does not survive it.
        self.audit.write(json!({ "actor": by, "action": kind, "scope": on.json(), "jobId": job.id, "outcome": "accepted" }));
        {
            let mut all = self.jobs.lock().unwrap();
            all.push_back(job.clone());
            while all.len() > MAX_JOBS {
                // Somebody still asks about those that run.
                let Some(old) = all.iter().position(|j| j.finished_at.is_some()) else { break };
                all.remove(old);
            }
        }
        let (me, id, scope) = (self.clone(), job.id.clone(), Scope { tenant: on.tenant.clone(), db: on.db.clone(), until: None });
        std::thread::spawn(move || {
            me.change_job(&id, |j| (j.state, j.started_at) = ("running", Some(iso(now_ms()))));
            let mut done = Done::default();
            let mut failed = None;
            for (n, r) in targets.iter().enumerate() {
                failed = act(kind, r, &scope, &mut done).err();
                if failed.is_some() {
                    break;
                }
                me.change_job(&id, |j| j.progress = json!({ "total": targets.len(), "completed": n + 1 }));
            }
            me.change_job(&id, |j| {
                j.finished_at = Some(iso(now_ms()));
                match failed {
                    None => (j.state, j.result) = ("succeeded", Some(done)),
                    Some((why, class)) => (j.state, j.error, j.error_class) = ("failed", Some(redact(&why)), Some(class)),
                }
            });
        });
        Ok(job)
    }
}
fn act(kind: Action, r: &Replicator, scope: &Scope, done: &mut Done) -> Result<(), (String, Trouble)> {
    match kind {
        Action::Sync | Action::RetryRejected => {
            let out = r.sync_now(scope);
            done.transferred_entries += out.pushed + out.pulled;
            done.transferred_bytes += out.bytes;
            done.rejected_entries += out.rejected;
            done.tenants_processed += out.tenants;
            done.databases_processed += out.databases;
            if !out.errors.is_empty() {
                return Err((out.errors.join("; "), out.trouble.unwrap_or(Trouble::Internal)));
            }
        }
        Action::RefreshIntersection => {
            done.tenants_processed += r.compare().map_err(|e| (format!("{e:#}"), Trouble::of(&e)))?.len();
        }
        Action::Pause => r.pause(),
        Action::Resume => r.resume(),
    }
    Ok(())
}

/// Who did what, one JSON object per line.
struct Audit(Mutex<PathBuf>);
impl Audit {
    /// Failing to write must not keep anybody from stopping a server that runs wild.
    fn write(&self, mut record: Value) {
        record["at"] = json!(iso(now_ms()));
        let file = self.0.lock().unwrap();
        let written = (|| {
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir)?;
            }
            if std::fs::metadata(&*file).is_ok_and(|m| m.len() >= MAX_AUDIT_FILE) {
                std::fs::rename(&*file, file.with_extension(format!("jsonl.{}", now_ms())))?;
            }
            std::fs::OpenOptions::new().create(true).append(true).open(&*file)?.write_all(format!("{record}\n").as_bytes())
        })();
        if let Err(e) = written {
            log!(Warn, "{}: {e}", file.display());
        }
    }
    /// Newest first, and where the next page starts. Older files are for people.
    fn read(&self, limit: usize, before: Option<&str>) -> Value {
        let limit = limit.clamp(1, 500);
        let text = std::fs::read_to_string(&*self.0.lock().unwrap()).unwrap_or_default();
        let records = text.lines().rev().filter_map(|l| serde_json::from_str::<Value>(l).ok());
        let records = records.filter(|r| before.is_none_or(|b| r["at"].as_str().is_some_and(|at| at < b)));
        let records: Vec<Value> = records.take(limit).collect();
        let next = records.last().filter(|_| records.len() == limit).map(|r| r["at"].clone());
        json!({ "records": records, "nextCursor": next })
    }
}

/// Goes behind the checks for administrators.
pub(crate) fn admin_router() -> Router<Arc<Server>> {
    Router::new()
        .route("/system/cluster/topology", get(|State(app): S| async move { Json(app.cluster.topology()) }))
        .route("/system/cluster/status", get(|State(app): S| async move { Json(app.cluster.status()) }))
        .route("/system/cluster/status/tenants/{id}", get(tenant_status))
        .route("/system/cluster/jobs", get(jobs))
        .route("/system/cluster/jobs/{id}", get(job))
        .route("/system/cluster/audit", get(audit))
        .route("/system/cluster/actions/{action}", post(action))
        .route("/system/cluster/peers", get(|State(app): S| async move { Json(json!({ "peers": app.cluster.topology()["peers"] })) }))
        .route("/system/cluster/peers/{name}", post(create).patch(update).delete(remove))
}
type Q = Query<HashMap<String, String>>;
fn limit(q: &HashMap<String, String>) -> usize {
    q.get("limit").and_then(|l| l.parse().ok()).unwrap_or(50)
}
async fn tenant_status(State(app): S, Path(id): Path<String>) -> Json<Value> {
    Json(app.cluster.tenant_status(&id.to_lowercase()))
}
async fn jobs(State(app): S, Query(q): Q) -> Json<Value> {
    Json(json!({ "jobs": app.cluster.jobs(limit(&q)) }))
}
async fn job(State(app): S, Path(id): Path<String>) -> R<Json<Value>> {
    app.cluster.job(&id).map(|j| Json(json!(j))).ok_or_else(|| Fail::not_found("Job not found"))
}
async fn audit(State(app): S, Query(q): Q) -> R<Json<Value>> {
    blocking(move || Ok(Json(app.cluster.audit.read(limit(&q), q.get("before").map(String::as_str))))).await
}
async fn action(State(app): S, Path(name): Path<String>, Extension(who): Extension<Who>, body: Body) -> R<Response> {
    let body = app.json(body).await?;
    blocking(move || {
        let kind: Action = serde_json::from_value(json!(name)).map_err(|_| Fail::not_found(format!("Unknown action: {name}")))?;
        let text = |name| optional(&body, name);
        let on = Target { peer: text("peer")?, tenant: text("tenantId")?.map(|t| t.to_lowercase()), db: text("dbId")? };
        let job = app.cluster.run(kind, &on, &who.sub).map_err(Fail::invalid)?;
        Ok((StatusCode::ACCEPTED, Json(json!({ "jobId": job.id, "job": job }))).into_response())
    })
    .await
}

fn save(app: &Server, name: &str, body: &Value, is_new: bool, by: &str) -> R<Response> {
    at_most_chars(name, 256, "name")?;
    let known = app.hub.trusted_servers().into_iter().find(|s| s.is(name));
    if is_new && known.is_some() {
        return Err(Fail(StatusCode::CONFLICT, None, "Peer already exists".into()));
    }
    if !is_new && known.is_none() {
        return Err(Fail::not_found("Peer not found"));
    }
    let (name, mut settings) = known.as_ref().map_or((name.to_string(), Default::default()), |k| (k.info.name.clone(), k.settings.clone()));
    let key = |field: &'static str, old: Option<&String>| {
        let new = optional(body, field)?.filter(|k| !k.is_empty()).or(old.cloned());
        let key = new.ok_or_else(|| Fail::invalid("signingPublicKey and encryptionPublicKey are required"))?;
        at_most_chars(&key, MAX_KEY, field).map(|_| key)
    };
    let info = ServerInfo {
        signing_public_key: key("signingPublicKey", known.as_ref().map(|k| &k.info.signing_public_key))?,
        encryption_public_key: key("encryptionPublicKey", known.as_ref().map(|k| &k.info.encryption_public_key))?,
        name: name.clone(),
    };
    if let Some(bad) = Settings::invalid(body) {
        return Err(Fail::invalid(format!("Invalid {bad}: {}", body[bad].as_str().map_or(body[bad].to_string(), String::from))));
    }
    if let Some(url) = optional(body, "url")? {
        at_most_chars(&url, 2048, "url")?;
        peer_url::check_peer(&url, app.insecure_peers).map_err(|e| Fail::invalid(e.to_string()))?;
    }
    for field in ["url", "direction", "role", "attachments"] {
        if !body[field].is_null() {
            settings.insert(field.into(), body[field].clone());
        }
    }
    let peer = TrustedServer { info, settings };
    if !app.hub.save_trusted(peer.clone(), is_new)? {
        return Err(Fail(StatusCode::CONFLICT, None, "Peer was changed by somebody else".into()));
    }
    app.cluster.reload();
    app.cluster.audit_peer(if is_new { "peer-create" } else { "peer-update" }, &name, by);
    let status = if is_new { StatusCode::CREATED } else { StatusCode::OK };
    Ok((status, Json(json!({ "success": true, "peer": peer }))).into_response())
}
impl Cluster {
    fn audit_peer(&self, action: &str, name: &str, by: &str) {
        self.audit.write(json!({ "actor": by, "action": action, "scope": { "peer": name }, "jobId": null, "outcome": "accepted" }));
    }
}
async fn create(State(app): S, Path(name): Path<String>, Extension(who): Extension<Who>, body: Body) -> R<Response> {
    let body = app.json(body).await?;
    blocking(move || save(&app, &name, &body, true, &who.sub)).await
}
async fn update(State(app): S, Path(name): Path<String>, Extension(who): Extension<Who>, body: Body) -> R<Response> {
    let body = app.json(body).await?;
    blocking(move || save(&app, &name, &body, false, &who.sub)).await
}
async fn remove(State(app): S, Path(name): Path<String>, Extension(who): Extension<Who>) -> R<Json<Value>> {
    blocking(move || {
        if !app.hub.distrust(&name)? {
            return Err(Fail::not_found("Peer not found"));
        }
        app.cluster.reload();
        app.cluster.audit_peer("peer-delete", &name, &who.sub);
        Ok(Json(json!({ "success": true })))
    })
    .await
}

/// Where else a tenant is, for a client whose server does not answer.
pub(crate) async fn mirrors(State(app): S, Query(q): Q) -> R<Json<Value>> {
    let id = q.get("tenantId").filter(|t| !t.is_empty()).ok_or_else(|| Fail::invalid("tenantId query parameter is required"))?;
    let id = id.to_lowercase();
    validate::tenant_id(&id).map_err(|_| Fail::invalid("Invalid tenantId format"))?;
    if !app.hub.has(&id) {
        return Err(Fail::not_found("Tenant not found on server"));
    }
    Ok(Json(json!({ "tenantId": id, "mirrors": app.cluster.mirrors(&id) })))
}
