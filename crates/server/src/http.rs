//! sync-v5 over HTTP (reference: `MindooDBServerCore.ts`, `MindooDBServer.ts`).
//! Missing so far: time stamps.
use crate::admin::{self, Admins};
use crate::cluster::{self, Cluster};
use crate::compress;
use crate::config::{Config, ConfigFile};
use crate::devices::{Discovery, Index};
use crate::direct::Endpoint;
use crate::guests::Credentials;
use crate::host::{Host, Op, Refused, View};
use crate::hub::Hub;
use crate::join_requests::{self, JoinLimits};
use crate::limits::{challenge_key, ip_key, sync_key, AllowList, Count, Limiter, Limits, TrustProxy};
use crate::live::{self, Listener, News, Pace, What};
use crate::memory::{Budget, Chunks};
use crate::peers;
use crate::rest::Rest;
use crate::timestamps::{self, Provider};
use anyhow::{Context, Result};
use axum::body::{to_bytes, Body, Bytes};
use axum::extract::{ConnectInfo, Extension, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use mindoodb_core::crypto::{aes_seal, b64, random, rsa_wrap, seal_for, unb64};
use mindoodb_core::framing::{put_chunk, put_json, GET_FORMAT, PUT_FORMAT};
use mindoodb_core::lock::{Mutex, MutexGuard};
use mindoodb_core::log;
use mindoodb_core::login::{Denied, Token};
use mindoodb_core::rights::JOIN_REQUESTS_DB;
use mindoodb_core::store::{is_missing_dependency, Cursor, ScanFilter};
use mindoodb_core::tenant::Kind;
use mindoodb_core::{now_ms, validate, Entry, EntryMeta, Store};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};

const MAX_IDS: usize = 100_000;
const MAX_PUT_ENTRIES: usize = 10_000;
const MAX_LOGIN_FIELD: usize = 4096;
/// Of a request that anybody may send. The largest is a request to join, with 16 KB.
const MAX_OPEN_BODY: usize = 64 * 1024;
const MAX_SCAN_PAGE: usize = 1000;
/// What a download reads at once.
const PART_BYTES: usize = 512 * 1024;
/// Parts of a download that are in memory: one is sent, one waits, one is read.
const PARTS: usize = 3;
/// Smaller requests do not count for the memory of transfers.
const SMALL_BODY: usize = 64 * 1024;
pub(crate) const HEARTBEAT: Duration = Duration::from_secs(30);

const TOO_MANY_LOGINS: &str = "Too many authentication attempts, please try again later";

const HAVEN: [&str; 6] = [
    "http://localhost:4173",
    "http://localhost:4174",
    "http://localhost:4175",
    "https://haven.mindoodb.com",
    "https://mindoodb-haven-develop.pages.dev",
    "https://haven-ext.mindoodb.com",
];
/// Web pages that may use the server: a list, `none`, or by default Haven's.
pub fn origins(configured: Option<&str>) -> Vec<String> {
    let list = configured.unwrap_or_default().trim();
    if list.is_empty() {
        return HAVEN.map(String::from).to_vec();
    }
    let each = list.split(',').map(str::trim);
    each.filter(|o| !o.is_empty() && !list.eq_ignore_ascii_case("none")).map(String::from).collect()
}

/// How a server is run.
pub struct Options {
    /// Of one request, like `5mb`, `512kb` or a number of bytes.
    pub max_body: String,
    /// What large uploads and downloads use together, like `32mb`. Who does not fit in waits a little.
    pub transfer_memory: String,
    /// Web pages from these addresses may use the server.
    pub origins: Vec<String>,
    pub proxies: TrustProxy,
    /// Who may administer the server.
    pub admin_ips: AllowList,
    /// Default: `config.json` in the data directory.
    pub config_file: Option<PathBuf>,
    /// For development: other servers without TLS and in the own network.
    pub insecure_peers: bool,
    /// How often devices of an address may ask for their tenants within a minute. Each time
    /// takes two requests.
    pub device_requests: u64,
    /// How long a sign-in lasts, in milliseconds.
    pub token_ms: i64,
    /// Whom members may ask for time stamps through this server.
    pub stamps: Vec<Provider>,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            max_body: "5mb".into(),
            transfer_memory: "32mb".into(),
            origins: origins(None),
            proxies: TrustProxy::None,
            admin_ips: AllowList::new(None),
            config_file: None,
            insecure_peers: false,
            device_requests: 10,
            token_ms: 60 * 60_000,
            stamps: vec![],
        }
    }
}

pub struct Server {
    pub hub: Arc<Hub>,
    pub devices: Discovery,
    pub cluster: Arc<Cluster>,
    max_body: usize,
    max_body_text: String,
    transfers: Budget,
    origins: Vec<String>,
    proxies: TrustProxy,
    news: broadcast::Sender<News>,
    pace: Pace,
    pub(crate) limits: Limits,
    pub(crate) join_limits: JoinLimits,
    pub(crate) admins: Admins,
    pub(crate) admin_ips: AllowList,
    pub(crate) config: Arc<RwLock<Config>>,
    pub(crate) config_file: ConfigFile,
    pub(crate) insecure_peers: bool,
    pub(crate) stamps: Vec<Provider>,
}
pub(crate) type S = State<Arc<Server>>;

pub struct Fail(pub StatusCode, pub Option<&'static str>, pub String);
impl Fail {
    pub fn invalid(m: impl Into<String>) -> Self {
        Self(StatusCode::BAD_REQUEST, None, m.into())
    }
    pub(crate) fn token(m: &str) -> Self {
        Self(StatusCode::UNAUTHORIZED, Some("INVALID_TOKEN"), m.into())
    }
    pub fn not_found(m: impl Into<String>) -> Self {
        Self(StatusCode::NOT_FOUND, None, m.into())
    }
}
impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        let mut body = json!({ "error": self.2 });
        if let Some(kind) = self.1 {
            body["type"] = json!(kind);
        }
        (self.0, Json(body)).into_response()
    }
}
/// Details of a failure stay in the log.
impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Self {
        if is_missing_dependency(&e) {
            return Self(StatusCode::CONFLICT, Some("MISSING_DEPENDENCY"), e.to_string());
        }
        log!(Warn, "request failed: {e:#}");
        Self(StatusCode::INTERNAL_SERVER_ERROR, None, "Internal server error".into())
    }
}
impl From<Refused> for Fail {
    fn from(r: Refused) -> Self {
        match r {
            Refused::Invalid(m) => Self::invalid(m),
            Refused::Denied(m) => Self(StatusCode::FORBIDDEN, Some("ACCESS_DENIED"), m),
            Refused::Token(m) => Self(StatusCode::UNAUTHORIZED, Some("INVALID_TOKEN"), m),
            Refused::Failed(e) => e.into(),
        }
    }
}
pub(crate) type R<T> = Result<T, Fail>;

/// Store access and signatures must not hold up the network.
pub(crate) async fn blocking<T: Send + 'static>(f: impl FnOnce() -> R<T> + Send + 'static) -> R<T> {
    tokio::task::spawn_blocking(f).await.map_err(|e| anyhow::anyhow!("worker: {e}"))?
}
#[track_caller]
fn lock(store: &Mutex<Store>) -> MutexGuard<'_, Store> {
    store.lock().unwrap()
}

impl Server {
    pub fn new(mut hub: Hub, o: Options) -> Result<Self> {
        hub.token_ms = o.token_ms;
        let config_file = ConfigFile(o.config_file.unwrap_or_else(|| hub.dir().join("config.json")));
        let config = config_file.load()?;
        let hub = Arc::new(hub);
        let join_limits = JoinLimits::read(config.json());
        let (all, read, ask) = (hub.clone(), hub.clone(), hub.clone());
        let keys = move |id: &str| read.host(id)?.tenant.signing_keys();
        let index = Index::new(hub.dir().into(), Box::new(move || all.tenants()), Box::new(keys), Default::default());
        let ask = move |id: &str, key: &str| ask.host(id)?.deliver(key);
        let limits = Limits::new(&config.limits, o.device_requests, join_limits.per_ip_and_hour);
        let (news, config) = (broadcast::channel(256).0, Arc::new(RwLock::new(config)));
        let bytes = |text: &str| mindoodb_core::framing::size(text).with_context(|| format!("{text} is not a size"));
        Ok(Self {
            transfers: Budget::new(bytes(&o.transfer_memory)?),
            cluster: Cluster::new(hub.clone(), index.clone(), news.clone(), config.clone()),
            max_body: bytes(&o.max_body)?,
            max_body_text: o.max_body,
            origins: o.origins,
            proxies: o.proxies,
            news,
            pace: Pace::default(),
            limits,
            join_limits,
            admins: Admins::default(),
            admin_ips: o.admin_ips,
            config,
            config_file,
            insecure_peers: o.insecure_peers,
            stamps: o.stamps,
            devices: Discovery::new(index, Arc::new(ask), Duration::from_secs(10)),
            hub,
        })
    }
    fn tell(&self, host: &Host, what: What) {
        // An error only means that nobody listens.
        let _ = self.news.send(News { tenant: host.tenant.id().into(), origin: None, what });
    }
    /// Whether the configuration says to sync with other servers.
    pub fn wants_auto_sync(&self) -> bool {
        self.config.read().unwrap().json()["cluster"]["autoSync"] == true
    }
    /// The file with the key for direct connections, if the configuration turns them on.
    pub fn iroh_key(&self) -> Option<PathBuf> {
        let config = self.config.read().unwrap();
        let iroh = &config.json()["iroh"];
        let file = iroh["secretKeyPath"].as_str().unwrap_or("iroh-secret.key");
        (iroh["enabled"] == true).then(|| self.hub.dir().join(file))
    }
    /// Streams that are open now.
    pub fn listeners(&self) -> usize {
        self.news.receiver_count()
    }
    pub(crate) fn host(&self, tenant: &str) -> R<Arc<Host>> {
        let id = tenant.to_lowercase();
        validate::tenant_id(&id).map_err(|_| Fail::invalid("Invalid tenant ID format"))?;
        if !self.hub.has(&id) {
            return Err(Fail::not_found(format!("Tenant {id} not found on server {}", self.hub.info().name)));
        }
        Ok(self.hub.host(&id)?)
    }
    async fn body(&self, body: Body) -> R<Bytes> {
        Self::read(body, self.max_body).await
    }
    async fn read(body: Body, max: usize) -> R<Bytes> {
        to_bytes(body, max).await.map_err(|e| {
            let source = std::error::Error::source(&e);
            if source.is_some_and(|s| s.is::<http_body_util::LengthLimitError>()) {
                too_large()
            } else {
                unreadable()
            }
        })
    }
    pub(crate) async fn json(&self, body: Body) -> R<Value> {
        parse(&self.body(body).await?)
    }
    /// Before it is known who asks.
    pub(crate) async fn open_json(&self, body: Body) -> R<Value> {
        parse(&Self::read(body, self.max_body.min(MAX_OPEN_BODY)).await?)
    }
}

pub(crate) fn unreadable() -> Fail {
    Fail::invalid("The request body could not be read")
}
fn parse(body: &[u8]) -> R<Value> {
    if body.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice(body).map_err(|_| Fail::invalid("Invalid JSON body"))
}
pub(crate) fn too_large() -> Fail {
    Fail(StatusCode::PAYLOAD_TOO_LARGE, None, "Request body too large".into())
}

/// Counts a request for its client.
#[derive(Clone)]
pub(crate) struct Meter {
    pub ip: Option<IpAddr>,
    /// Set for direct connections, which have no address.
    caller: Option<String>,
    /// How the client stands with the limit that was checked last.
    last: Arc<Mutex<Option<Count>>>,
}
impl Meter {
    /// What a limit per address counts under.
    pub fn key(&self) -> String {
        self.caller.as_ref().map_or_else(|| ip_key(self.ip), |id| format!("iroh:{id}"))
    }
    pub fn spend(&self, limiter: &Limiter, key: &str, message: &str) -> R<()> {
        let count = limiter.hit(key);
        *self.last.lock().unwrap() = Some(count);
        if count.exceeded {
            return Err(Fail(StatusCode::TOO_MANY_REQUESTS, None, message.into()));
        }
        Ok(())
    }
    pub fn challenge(&self, app: &Server, tenant: &str, user: Option<&str>, device: Option<&str>) -> R<()> {
        self.spend(&app.limits.challenge, &challenge_key(tenant, &self.key(), user, device), TOO_MANY_LOGINS)
    }
    pub fn authenticate(&self, app: &Server, tenant: &str) -> R<()> {
        self.spend(&app.limits.authenticate, &format!("{tenant}:{}", self.key()), TOO_MANY_LOGINS)
    }
    fn device(&self, app: &Server) -> R<()> {
        self.spend(&app.limits.device, &self.key(), "Too many device discovery requests, please try again later")
    }
    fn headers(&self, h: &mut HeaderMap) {
        let Some(c) = *self.last.lock().unwrap() else { return };
        let mut set = |name: &'static str, value: String| {
            h.insert(HeaderName::from_static(name), value.parse().expect("digits"));
        };
        set("ratelimit-policy", format!("{};w={}", c.limit.max, c.limit.window_ms.div_ceil(1000)));
        set("ratelimit-limit", c.limit.max.to_string());
        set("ratelimit-remaining", c.remaining.to_string());
        set("ratelimit-reset", c.reset.to_string());
        if c.exceeded {
            set("retry-after", c.reset.to_string());
        }
    }
}

pub fn router(server: Arc<Server>) -> Router {
    Router::new()
        .route("/health", get(|| async { Json(json!({ "status": "ok", "timestamp": now_ms() })) }))
        .route("/.well-known/mindoodb-server-info", get(info))
        .route("/.well-known/mindoodb-tenants/{tenant}/publicinfos-fingerprints", get(fingerprints))
        .route("/device/challenge", post(device_challenge))
        .route("/device/discover", post(device_discover))
        .route("/{tenant}/auth/challenge", post(challenge))
        .route("/{tenant}/auth/authenticate", post(authenticate))
        .route("/{tenant}/guest-tickets/status", post(ticket_status))
        .route("/{tenant}/sync/{kind}/{op}", get(sync_get).post(sync_post))
        .merge(join_requests::router())
        .merge(timestamps::router())
        .merge(admin::router(&server))
        .merge(peers::router(&server))
        .route("/.well-known/mindoodb-cluster", get(cluster::mirrors))
        .fallback(|| async { Fail::not_found("Not found") })
        .layer(middleware::from_fn_with_state(server.clone(), guard))
        .with_state(server)
}

fn length(headers: &HeaderMap) -> Option<usize> {
    headers.get(header::CONTENT_LENGTH)?.to_str().ok()?.parse().ok()
}

/// Applies to every request: limits, and headers for web pages.
async fn guard(State(app): S, mut req: Request, next: Next) -> Response {
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip());
    // A proxy may add a header of its own instead of extending the one it got.
    let forwarded: Vec<&str> = req.headers().get_all("x-forwarded-for").iter().filter_map(|v| v.to_str().ok()).collect();
    let caller = req.extensions().get::<Endpoint>().map(|c| c.0.clone());
    let meter = Meter { ip: app.proxies.client(peer, Some(&forwarded.join(","))), caller, last: Arc::default() };
    let origin = req.headers().get(header::ORIGIN).cloned();
    let allowed = origin.filter(|o| app.origins.iter().any(|a| a == "*" || a.as_bytes() == o.as_bytes()));
    let preflight = req.method() == Method::OPTIONS;
    let accept = req.headers().get(header::ACCEPT_ENCODING).cloned();
    let size = length(req.headers());
    let mut r = if preflight {
        StatusCode::NO_CONTENT.into_response()
    } else if let Err(f) = meter.spend(&app.limits.global, &meter.key(), "Too many requests, please try again later") {
        f.into_response()
    } else if size.is_some_and(|n| n > app.max_body) {
        too_large().into_response()
    } else {
        req.extensions_mut().insert(meter.clone());
        // Who asks to be told before sending has sent nothing yet, and need not.
        let waits = req.headers().contains_key(header::EXPECT);
        let (head, body) = req.into_parts();
        let (body, rest) = Rest::lend(body);
        let r = next.run(Request::from_parts(head, body)).await;
        if r.status().is_client_error() && !waits {
            rest.discard(app.max_body).await;
        }
        compress::answer(accept, r).await
    };
    let h = r.headers_mut();
    meter.headers(h);
    h.insert(header::VARY, HeaderValue::from_static("Origin, Accept-Encoding"));
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("SAMEORIGIN"));
    if let Some(o) = allowed {
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, o);
        if preflight {
            h.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET,POST,PUT,PATCH,DELETE"));
            h.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, HeaderValue::from_static("Content-Type,Authorization"));
        }
    }
    r
}

async fn info(State(app): S) -> R<Json<Value>> {
    let mut v = serde_json::to_value(app.hub.info()).map_err(anyhow::Error::from)?;
    v["clusterRole"] = json!(app.cluster.role());
    v["maxJsonRequestBodyLimit"] = json!(app.max_body_text);
    v["maxJsonRequestBodyBytes"] = json!(app.max_body);
    v["timestamping"] = json!({ "enabled": !app.stamps.is_empty(), "providers": app.stamps });
    Ok(Json(v))
}

async fn fingerprints(State(app): S, Path(tenant): Path<String>) -> R<Json<Value>> {
    blocking(move || {
        let id = tenant.to_lowercase();
        validate::tenant_id(&id).map_err(|e| Fail::invalid(e.to_string()))?;
        let all = if app.hub.has(&id) { app.hub.fingerprints(&id)? } else { vec![] };
        if all.is_empty() {
            return Err(Fail::not_found("Tenant not found on server"));
        }
        Ok(Json(json!({ "tenantId": id, "fingerprints": all })))
    })
    .await
}

pub(crate) fn at_most_chars(s: &str, max: usize, name: &str) -> R<()> {
    if s.chars().count() > max {
        return Err(Fail::invalid(format!("{name} must be at most {max} characters")));
    }
    Ok(())
}
/// A text field of a login; an absent one is None.
pub(crate) fn login_field<'a>(body: &'a Value, name: &str) -> R<Option<&'a str>> {
    match &body[name] {
        Value::Null => Ok(None),
        Value::String(s) if s.len() <= MAX_LOGIN_FIELD => Ok(Some(s)),
        Value::String(_) => Err(Fail::invalid(format!("{name} must be at most {MAX_LOGIN_FIELD} characters"))),
        _ => Err(Fail::invalid(format!("{name} must be a string"))),
    }
}

async fn challenge(State(app): S, Path(tenant): Path<String>, Extension(meter): Extension<Meter>, body: Body) -> R<Json<Value>> {
    let body = app.open_json(body).await?;
    meter.challenge(&app, &tenant.to_lowercase(), body["username"].as_str(), body["signingPublicKey"].as_str())?;
    blocking(move || {
        let host = app.host(&tenant)?;
        let (user, device) = (login_field(&body, "username")?, login_field(&body, "signingPublicKey")?);
        if user.is_some_and(|u| u.is_empty() || u.chars().count() > 256 || u.contains(|c: char| c.is_ascii_control())) {
            return Err(Fail::invalid("username must have 1 to 256 characters and no control characters"));
        }
        let c = match &body["fetchKey"] {
            Value::Null => host.challenge(user, device),
            certificate => host.challenge_to_fetch(certificate.clone()),
        };
        let c = c.map_err(|e| match e {
            Denied::Unknown(m) => Fail(StatusCode::NOT_FOUND, Some("USER_NOT_FOUND"), m),
            Denied::Revoked(m) => Fail(StatusCode::FORBIDDEN, Some("USER_REVOKED"), m),
            Denied::Failed(m) => anyhow::anyhow!("challenge: {m}").into(),
        })?;
        Ok(Json(json!({ "challenge": c })))
    })
    .await
}

async fn authenticate(State(app): S, Path(tenant): Path<String>, Extension(meter): Extension<Meter>, body: Body) -> R<Response> {
    meter.authenticate(&app, &tenant.to_lowercase())?;
    let body = app.open_json(body).await?;
    blocking(move || {
        let host = app.host(&tenant)?;
        let text = |name| login_field(&body, name).map(|f| f.filter(|s| !s.is_empty()));
        let (Some(c), Some(signature)) = (text("challenge")?, text("signature")?) else {
            return Err(Fail::invalid("challenge and signature are required"));
        };
        let signature = unb64(signature).map_err(|_| Fail::invalid("signature must be base64"))?;
        // Only guests send these.
        let short = |v: &Value, name: &str, max: usize| match v {
            Value::String(s) if s.chars().count() > max => Err(Fail::invalid(format!("{name} must be at most {max} characters"))),
            Value::Null | Value::String(_) => Ok(v.as_str().map(String::from)),
            _ => Err(Fail::invalid(format!("{name} must be a string"))),
        };
        let pin = short(&body["pin"], "pin", 256)?;
        let encryption_key = short(&body["encryptionPublicKey"], "encryptionPublicKey", MAX_LOGIN_FIELD)?;
        let remember = short(&body["rememberDevice"], "rememberDevice", 1024)?;
        let device = short(&body["renew"]["devicePublicKey"], "renew.devicePublicKey", 1024)?;
        let device_signature = short(&body["renew"]["deviceSignature"], "renew.deviceSignature", 512)?;
        let guest = Credentials {
            pin: pin.as_deref(),
            encryption_key: encryption_key.as_deref(),
            remember: remember.as_deref(),
            renew: device.as_deref().zip(device_signature.as_deref()),
        };
        let (ok, answer) = host.authenticate(c, &signature, &guest);
        Ok((if ok { StatusCode::OK } else { StatusCode::UNAUTHORIZED }, Json(answer)).into_response())
    })
    .await
}

/// How the server sees guest tickets, for whoever owns them.
async fn ticket_status(
    State(app): S,
    Path(tenant): Path<String>,
    Extension(meter): Extension<Meter>,
    headers: HeaderMap,
    body: Body,
) -> R<Json<Value>> {
    meter.authenticate(&app, &tenant.to_lowercase())?;
    let body = app.open_json(body).await?;
    let token = bearer(&headers)?;
    blocking(move || {
        let list = body["ticketIds"].as_array().filter(|l| l.iter().all(Value::is_string));
        let list = list.ok_or_else(|| Fail::invalid("ticketIds must be an array of strings"))?;
        at_most(list.len(), 500, "ticketIds")?;
        let host = app.host(&tenant)?;
        let who = host.validate(&token).filter(|t| !t.is_guest()).ok_or_else(|| Fail::token("Invalid or expired token"))?;
        Ok(Json(json!({ "statuses": host.ticket_status(&who, &ids(&body, "ticketIds")?)? })))
    })
    .await
}

fn required<'a>(body: &'a Value, name: &str) -> R<&'a str> {
    let v = login_field(body, name).ok().flatten().map(str::trim).filter(|s| !s.is_empty());
    v.ok_or_else(|| Fail::invalid(format!("{name} is required, at most {MAX_LOGIN_FIELD} characters")))
}
async fn device_challenge(State(app): S, Extension(meter): Extension<Meter>, body: Body) -> R<Json<Value>> {
    meter.device(&app)?;
    let body = app.open_json(body).await?;
    Ok(Json(json!({ "challenge": app.devices.challenge(required(&body, "signingPublicKey")?) })))
}
async fn device_discover(State(app): S, Extension(meter): Extension<Meter>, body: Body) -> R<Json<Value>> {
    meter.device(&app)?;
    let body = app.open_json(body).await?;
    blocking(move || {
        let signature = unb64(required(&body, "signature")?).map_err(|_| Fail::invalid("signature must be base64"))?;
        let found = app.devices.discover(required(&body, "challenge")?, &signature, &app.hub.legacy);
        let found = found.map_err(|e| Fail(StatusCode::UNAUTHORIZED, None, e.to_string()))?;
        Ok(Json(json!({ "tenants": found })))
    })
    .await
}

/// A request of a device that is logged in.
struct Caller {
    app: Arc<Server>,
    host: Arc<Host>,
    who: Token,
    kind: Kind,
}

pub(crate) fn bearer(headers: &HeaderMap) -> R<String> {
    let token = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    token.map(String::from).ok_or_else(|| Fail::token("Missing or invalid Authorization header"))
}
async fn caller(app: &Arc<Server>, tenant: String, kind: &str, headers: &HeaderMap, meter: Meter) -> R<Caller> {
    let kind = match kind {
        "docs" => Kind::Docs,
        "attachments" => Kind::Attachments,
        _ => return Err(Fail::not_found("Not found")),
    };
    let token = bearer(headers);
    let app = app.clone();
    blocking(move || {
        let host = app.host(&tenant)?;
        // Another server has one token for all tenants.
        let server = token.as_ref().ok().and_then(|t| app.cluster.server_of(t)).map(|s| {
            let who = Token::new(s.info.name, host.tenant.id(), &s.info.signing_public_key, 0);
            Token { is_server: true, ..who }
        });
        let device = token.as_ref().ok().and_then(|t| host.logins.read(&host.tenant, t)).map(|t| t.device_signing_key);
        let device = device.or_else(|| server.as_ref().map(|s| s.device_signing_key.clone()));
        let key = sync_key(host.tenant.id(), device.as_deref(), &meter.key());
        meter.spend(&app.limits.sync, &key, "Too many sync requests, please try again later")?;
        let who = match server {
            Some(s) => s,
            None => host.validate_to_read(&token?).ok_or_else(|| Fail::token("Invalid or expired token"))?,
        };
        Ok(Caller { app, host, who, kind })
    })
    .await
}

async fn sync_get(
    State(app): S,
    Path((tenant, kind, op)): Path<(String, String, String)>,
    Query(query): Query<HashMap<String, String>>,
    Extension(meter): Extension<Meter>,
    headers: HeaderMap,
) -> R<Response> {
    let c = caller(&app, tenant, &kind, &headers, meter).await?;
    let db = query.get("dbId").filter(|d| !d.is_empty()).cloned();
    if op == "events" {
        return events(c, query).await;
    }
    blocking(move || {
        let db = db.unwrap_or_default();
        let view = match op.as_str() {
            "capabilities" => c.host.enter_for(&c.who, &db, c.kind, Op::Probe)?,
            _ => c.host.enter(&c.who, &db, c.kind)?,
        };
        match op.as_str() {
            "capabilities" => Ok(Json(json!({ "capabilities": {
                "protocolVersion": "sync-v5", "supportsCursorScan": true, "supportsIdBloomSummary": true,
                "supportsCompactionStatus": true, "supportsMaterializationPlanning": true,
                "supportsBatchMaterializationPlanning": true, "supportsAttachmentReadPlanning": true,
                "serverTime": now_ms(), "supportsAccessControlV1": true, "supportsRemoteWipeV1": true,
                "supportsStoreHead": true, "supportsFetchKeys": true, "supportsSessionKeyWrap": true, "supportsBinaryEntries": true,
                "supportsPayloadOnlyEntries": true, "supportsChangeEvents": true, "supportsLiveChannel": true,
            } }))
            .into_response()),
            "getAllIds" => {
                let store = c.host.store(&db, c.kind)?;
                let ids = lock(&store).all_ids()?;
                Ok(Json(json!({ "ids": visible(&store, &view, ids)? })).into_response())
            }
            _ => Err(Fail::not_found("Not found")),
        }
    })
    .await
}

async fn sync_post(
    State(app): S,
    Path((tenant, kind, op)): Path<(String, String, String)>,
    Extension(meter): Extension<Meter>,
    headers: HeaderMap,
    body: Body,
) -> R<Response> {
    // Nobody unknown gets to send large bodies.
    let c = caller(&app, tenant, &kind, &headers, meter).await?;
    let size = length(&headers).unwrap_or(app.max_body);
    let binary = op == "putEntriesBinary";
    // JSON is in memory twice, as text and as values.
    let _place = match size {
        ..SMALL_BODY => None,
        _ => app.transfers.take(if binary { size } else { 2 * size }).await,
    };
    if binary {
        let (db, entries) = read_entries(Chunks::new(body, app.max_body)).await?;
        return blocking(move || put(&c, &db, entries)).await;
    }
    let body = app.body(body).await?;
    blocking(move || {
        let parsed = serde_json::from_slice(&body).map_err(|_| Fail::invalid("Invalid JSON body"));
        drop(body);
        let body: Value = parsed?;
        let db = body["dbId"].as_str().unwrap_or_default().to_string();
        if op == "putEntries" {
            return put_json_entries(&c, &db, body);
        }
        if op == "publishLive" {
            let message = live::message(&c.host, &c.who, c.kind, &body, &c.app.pace)?;
            c.app.tell(&c.host, What::Live(message));
            return Ok(Json(json!({ "ok": true })).into_response());
        }
        let does = match op.as_str() {
            // What was delivered already is not sent again.
            "hasEntries" => Op::Put,
            "scanEntriesSince"
            | "getEntries"
            | "getEntriesBinary"
            | "findEntries"
            | "findNewEntries"
            | "findNewEntriesForDoc"
            | "getEntryMetadata" => Op::Read,
            "getStoreHead" | "getIdBloomSummary" => Op::Compare,
            _ => Op::Survey,
        };
        let view = c.host.enter_for(&c.who, &db, c.kind, does)?;
        if db == JOIN_REQUESTS_DB {
            c.host.sweep_requests_if_due(5 * 60_000);
        }
        let store = c.host.store(&db, c.kind)?;
        let docs = |f: ScanFilter, known| metas(&store, &view, &f, known);
        let out = match op.as_str() {
            "scanEntriesSince" => return scan(&store, &view, &body),
            "getEntries" | "getEntriesBinary" => return get_entries(&c, store, view, &body, op == "getEntriesBinary"),
            "findNewEntries" => return docs(ScanFilter::default(), ids(&body, "haveIds")?),
            "findNewEntriesForDoc" => {
                return docs(ScanFilter { doc_id: Some(text(&body, "docId")?), ..Default::default() }, ids(&body, "haveIds")?)
            }
            "findEntries" => {
                let filter = ScanFilter {
                    entry_types: vec![text(&body, "type")?],
                    created_from: body["creationDateFrom"].as_i64(),
                    created_until: body["creationDateUntil"].as_i64(),
                    ..Default::default()
                };
                return docs(filter, vec![]);
            }
            "getStoreHead" => {
                let s = lock(&store);
                json!({ "head": { "epoch": view.epoch(&s), "maxReceiptOrder": s.max_order(), "entryCount": s.count()? } })
            }
            "getIdBloomSummary" => json!({ "summary": lock(&store).bloom()? }),
            // Compaction is the file store's; SQLite does not need it.
            "getCompactionStatus" => json!({ "status": {
                "enabled": false, "compactionMinFiles": 0, "compactionMaxBytes": 0, "totalCompactions": 0, "totalCompactedFiles": 0,
                "totalCompactedBytes": 0, "totalCompactionDurationMs": 0, "lastCompactionAt": null, "lastCompactedFiles": 0,
                "lastCompactedBytes": 0, "lastCompactionDurationMs": 0,
            } }),
            "getEntryMetadata" => {
                let s = lock(&store);
                let found = s.get_meta(&text(&body, "id")?)?;
                let shown = found.as_ref().map_or(Ok(false), |m| view.shows(&s, m))?;
                json!({ "entry": found.filter(|_| shown) })
            }
            "hasEntries" => {
                let asked = ids(&body, "ids")?;
                let s = lock(&store);
                let present = s.present(&asked)?;
                let mut known: Vec<String> = asked.into_iter().filter(|i| present.contains(i)).collect();
                if !view.knows_all() {
                    let metas = known.iter().map(|id| s.get_meta(id)).collect::<Result<Vec<_>>>()?;
                    let told = metas.into_iter().flatten().map(|m| Ok(view.knows(&s, &m)?.then_some(m.id)));
                    known = told.filter_map(Result::transpose).collect::<Result<_>>()?;
                }
                json!({ "ids": known })
            }
            "resolveDependencies" => {
                let start = text(&body, "startId")?;
                let o = &body["options"];
                let s = lock(&store);
                if !view.is_open() && !s.get_meta(&start)?.map_or(Ok(false), |m| view.shows(&s, &m))? {
                    json!({ "ids": [] })
                } else {
                    let stop = o["stopAtEntryType"].as_str();
                    let found = s.resolve(&start, stop, o["maxDepth"].as_u64().map(|d| d as usize))?;
                    drop(s);
                    json!({ "ids": visible(&store, &view, found)? })
                }
            }
            "planDocumentMaterialization" => json!({ "plan": plan(&store, &view, &text(&body, "docId")?)? }),
            "planDocumentMaterializationBatch" => {
                let plans: Vec<Value> = ids(&body, "docIds")?.iter().map(|d| plan(&store, &view, d)).collect::<Result<_>>()?;
                json!({ "plan": { "plans": plans } })
            }
            "planAttachmentReadByWalkingMetadata" => {
                let last = text(&body, "lastChunkId")?;
                let size = |v: &Value, name: &str| v.as_u64().ok_or_else(|| Fail::invalid(format!("{name} is required")));
                let (all, o) = (size(&body["attachmentSize"], "attachmentSize")?, &body["options"]);
                let start = size(&o["startByte"], "options.startByte")?;
                let end = if o["endByteExclusive"].is_null() { all } else { size(&o["endByteExclusive"], "options.endByteExclusive")? };
                let s = lock(&store);
                if !view.is_open() && !s.get_meta(&last)?.map_or(Ok(false), |m| view.shows(&s, &m))? {
                    return Err(Fail(
                        StatusCode::FORBIDDEN,
                        Some("ACCESS_DENIED"),
                        "Attachment is outside the principal's read scope".into(),
                    ));
                }
                let plan = mindoodb_core::files::read_plan(&s, &last, all, start, end);
                json!({ "plan": plan.map_err(|e| Fail::invalid(e.to_string()))? })
            }
            _ => return Err(Fail::not_found("Not found")),
        };
        Ok(Json(out).into_response())
    })
    .await
}

fn text(body: &Value, name: &str) -> R<String> {
    let v = body[name].as_str().filter(|s| !s.is_empty());
    v.map(String::from).ok_or_else(|| Fail::invalid(format!("{name} is required")))
}
fn at_most(n: usize, max: usize, name: &str) -> R<()> {
    if n > max {
        return Err(Fail::invalid(format!("{name} must contain at most {max} elements (received {n})")));
    }
    Ok(())
}
/// Each id once, or a short request could ask for the same large entry many times.
fn ids(body: &Value, name: &str) -> R<Vec<String>> {
    let list = body[name].as_array().map(Vec::as_slice).unwrap_or_default();
    at_most(list.len(), MAX_IDS, name)?;
    let mut seen = HashSet::new();
    Ok(list.iter().filter_map(Value::as_str).filter(|id| seen.insert(*id)).map(String::from).collect())
}

/// The ids, without entries the device may not see.
fn visible(store: &Mutex<Store>, view: &View, ids: Vec<String>) -> Result<Vec<String>> {
    if view.is_open() {
        return Ok(ids);
    }
    let s = lock(store);
    let shown = |id: &String| s.get_meta(id)?.map_or(Ok(false), |m| view.shows(&s, &m));
    ids.into_iter().filter_map(|id| shown(&id).map(|ok| ok.then_some(id)).transpose()).collect()
}
fn shown(s: &Store, view: &View, metas: Vec<EntryMeta>) -> Result<Vec<EntryMeta>> {
    metas.into_iter().filter_map(|m| view.shows(s, &m).map(|ok| ok.then_some(m)).transpose()).collect()
}
fn plan(store: &Mutex<Store>, view: &View, doc: &str) -> Result<Value> {
    let s = lock(store);
    let metas = shown(&s, view, s.doc_metas(doc)?)?;
    let p = mindoodb_core::plan::plan(doc, &metas);
    Ok(json!({ "docId": doc, "snapshotEntryId": p.snapshot, "entryIdsToApply": p.apply }))
}

fn raw_json(text: String) -> Response {
    ([(header::CONTENT_TYPE, "application/json")], text).into_response()
}

/// Metadata of all matching entries but the known ones, page by page.
fn metas(store: &Mutex<Store>, view: &View, filter: &ScanFilter, known: Vec<String>) -> R<Response> {
    let known: HashSet<String> = known.into_iter().collect();
    let (mut out, mut cursor) = (String::from("{\"entries\":["), None);
    loop {
        let s = lock(store);
        let page = s.scan_filtered(cursor.as_ref(), MAX_SCAN_PAGE, filter)?;
        let entries = shown(&s, view, page.entries)?;
        drop(s);
        for m in entries.iter().filter(|m| !known.contains(&m.id)) {
            if !out.ends_with('[') {
                out.push(',');
            }
            out += &serde_json::to_string(m).map_err(anyhow::Error::from)?;
        }
        cursor = page.next;
        if !page.more {
            return Ok(raw_json(out + "]}"));
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Filters {
    doc_id: Option<String>,
    entry_types: Option<Vec<String>>,
    creation_date_from: Option<i64>,
    creation_date_until: Option<i64>,
}

fn scan(store: &Mutex<Store>, view: &View, body: &Value) -> R<Response> {
    let bad = |name: &'static str| move |_| Fail::invalid(format!("{name} is invalid"));
    let cursor: Option<Cursor> = serde_json::from_value(body["cursor"].clone()).map_err(bad("cursor"))?;
    let f: Option<Filters> = serde_json::from_value(body["filters"].clone()).map_err(bad("filters"))?;
    let limit = body["limit"].as_f64().map_or(MAX_SCAN_PAGE, |l| (l as usize).clamp(1, MAX_SCAN_PAGE));
    let s = lock(store);
    let everything = view.is_open() && body["filters"].as_object().is_none_or(|f| f.values().all(Value::is_null));
    let (rows, next, more) = if everything {
        // The stored JSON goes out as it is, without parsing it.
        let mut rows = s.scan_json(cursor.as_ref(), limit + 1)?;
        let more = rows.len() > limit;
        rows.truncate(limit);
        let next = rows.last().map(|j| serde_json::from_str::<EntryMeta>(j)).transpose().map_err(anyhow::Error::from)?;
        (rows, next.map(|m| Cursor { receipt_order: m.receipt_order.unwrap_or(0), id: m.id }).or(cursor), more)
    } else {
        let f = f.unwrap_or_default();
        let filter = ScanFilter {
            doc_id: f.doc_id,
            entry_types: f.entry_types.unwrap_or_default(),
            created_from: f.creation_date_from,
            created_until: f.creation_date_until,
        };
        let page = s.scan_filtered(cursor.as_ref(), limit, &filter)?;
        let entries = shown(&s, view, page.entries)?;
        // The cursor must not name an entry that is hidden. Each place in the order
        // belongs to one entry, so anything behind all ids does as well.
        let mut next = page.next;
        if let Some(c) = next.as_mut().filter(|c| cursor.as_ref() != Some(*c) && entries.last().is_none_or(|m| m.id != c.id)) {
            c.id = char::MAX.into();
        }
        (entries.iter().map(serde_json::to_string).collect::<Result<_, _>>().map_err(anyhow::Error::from)?, next, page.more)
    };
    let next = json!(next);
    let end = format!("],\"nextCursor\":{next},\"hasMore\":{more},\"epoch\":\"{}\"}}", view.epoch(&s));
    drop(s);
    let start = "{\"entries\":[";
    // Its size is known, so that the text does not move while it grows.
    let mut out = String::with_capacity(start.len() + rows.iter().map(|r| r.len() + 1).sum::<usize>() + end.len());
    out += start;
    for (i, row) in rows.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out += &row;
    }
    Ok(raw_json(out + &end))
}

/// Payloads are encrypted once more for the device that asked.
fn get_entries(c: &Caller, store: Arc<Mutex<Store>>, view: View, body: &Value, binary: bool) -> R<Response> {
    let asked = ids(body, "ids")?;
    let device = c.host.encryption_key(&c.who)?;
    let device =
        device.ok_or_else(|| Fail(StatusCode::NOT_FOUND, Some("USER_NOT_FOUND"), "No encryption key is known for this device".into()))?;
    let key = random::<32>();
    let wrapped = b64(&rsa_wrap(&device, &key)?);
    let list = Entries { store, view, ids: asked, at: 0 };
    if binary {
        let payload_only = body["payloadOnly"] == true;
        let mut head = vec![];
        put_json(&mut head, &json!({ "format": GET_FORMAT, "wrappedSessionKey": wrapped, "payloadOnly": payload_only }))?;
        let write = move |out: &mut Vec<u8>, e: Entry| {
            let iv = random::<12>();
            let mut meta = if payload_only { json!({ "id": e.meta.id }) } else { serde_json::to_value(&e.meta)? };
            meta["iv"] = json!(b64(&iv));
            put_json(out, &meta)?;
            put_chunk(out, &aes_seal(&key, &iv, &e.data)?);
            Ok(())
        };
        return send_entries(&c.app, list, "application/octet-stream", head, Box::new(write), String::new());
    }
    let for_all = body["sessionKeyWrap"] == true;
    let mut comma = "";
    let write = move |out: &mut Vec<u8>, e: Entry| {
        let iv = random::<12>();
        let mut m = serde_json::to_value(&e.meta)?;
        if for_all {
            m["iv"] = json!(b64(&iv));
            m["sessionEncryptedPayload"] = json!(b64(&aes_seal(&key, &iv, &e.data)?));
        } else {
            // Old clients: a key of its own for each entry.
            m["rsaEncryptedPayload"] = json!(b64(&seal_for(&device, &e.data)?));
        }
        out.extend_from_slice(std::mem::replace(&mut comma, ",").as_bytes());
        Ok(serde_json::to_writer(out, &m)?)
    };
    let end = if for_all { format!("],\"wrappedSessionKey\":{}}}", json!(wrapped)) } else { "]}".into() };
    send_entries(&c.app, list, "application/json", b"{\"entries\":[".to_vec(), Box::new(write), end)
}

/// Entries that were asked for, without those that the device may not see.
struct Entries {
    store: Arc<Mutex<Store>>,
    view: View,
    ids: Vec<String>,
    at: usize,
}
type Write = Box<dyn FnMut(&mut Vec<u8>, Entry) -> Result<()> + Send>;
impl Entries {
    fn is_done(&self) -> bool {
        self.at == self.ids.len()
    }
    /// Adds the next ones until there is a part of some size.
    fn part(&mut self, out: &mut Vec<u8>, write: &mut Write) -> R<()> {
        while !self.is_done() && out.len() < PART_BYTES {
            let id = std::mem::take(&mut self.ids[self.at]);
            self.at += 1;
            let shown = visible(&self.store, &self.view, vec![id])?;
            lock(&self.store).for_each(&shown, |e| write(out, e))?;
        }
        Ok(())
    }
}

/// Reads the next part only when the client has taken the ones before, so a slow one costs neither much memory nor a
/// thread.
fn send_entries(app: &Arc<Server>, mut list: Entries, kind: &'static str, head: Vec<u8>, mut write: Write, end: String) -> R<Response> {
    let mut out = head;
    list.part(&mut out, &mut write)?;
    let kind = [(header::CONTENT_TYPE, kind)];
    if list.is_done() {
        out.extend_from_slice(end.as_bytes());
        return Ok((kind, out).into_response());
    }
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(PARTS - 2);
    let app = app.clone();
    tokio::spawn(async move {
        let mut place = None;
        loop {
            if tx.send(Ok(out.into())).await.is_err() || list.is_done() {
                return; // client is gone, or has everything
            }
            if place.is_none() {
                place = Some(app.transfers.take(PARTS * PART_BYTES).await);
            }
            let (mut l, mut w, end) = (list, write, end.clone());
            let part = blocking(move || {
                let mut out = vec![];
                l.part(&mut out, &mut w)?;
                if l.is_done() {
                    out.extend_from_slice(end.as_bytes());
                }
                Ok((l, w, out))
            });
            match part.await {
                Ok(next) => (list, write, out) = next,
                // Breaks the connection, so that the client notices.
                Err(_) => return drop(tx.send(Err(std::io::Error::other("read failed"))).await),
            }
        }
    });
    Ok((kind, Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(rx))).into_response())
}

/// The database and the entries of an upload. They are taken from the message while it arrives, so that it is never in
/// memory as a whole beside them.
async fn read_entries(mut from: Chunks) -> R<(String, Vec<Entry>)> {
    let head: Value = serde_json::from_slice(&from.require().await?).map_err(|_| Fail::invalid("the message header is invalid"))?;
    if head["format"] != PUT_FORMAT {
        return Err(Fail::invalid(format!("Unsupported binary entry format: {}", head["format"])));
    }
    let mut entries = vec![];
    while let Some(m) = from.next().await? {
        at_most(entries.len() + 1, MAX_PUT_ENTRIES, "entries")?;
        let meta = serde_json::from_slice(&m).map_err(|_| Fail::invalid("an entry's metadata is invalid"))?;
        entries.push(Entry { meta, data: from.require().await? });
    }
    Ok((head["dbId"].as_str().unwrap_or_default().into(), entries))
}
fn put_json_entries(c: &Caller, db: &str, mut body: Value) -> R<Response> {
    let list = body["entries"].as_array_mut().map(std::mem::take).unwrap_or_default();
    at_most(list.len(), MAX_PUT_ENTRIES, "entries")?;
    let read = |mut v: Value| -> Option<Entry> {
        let data = unb64(v.as_object_mut()?.remove("encryptedData")?.as_str()?).ok()?;
        Some(Entry { meta: serde_json::from_value(v).ok()?, data })
    };
    let entries: Option<Vec<Entry>> = list.into_iter().map(read).collect();
    put(c, db, entries.ok_or_else(|| Fail::invalid("an entry is invalid"))?)
}
fn put(c: &Caller, db: &str, entries: Vec<Entry>) -> R<Response> {
    let ack = c.host.put(&c.who, db, c.kind, entries, now_ms())?;
    if !ack.receipts.is_empty() {
        c.app.cluster.changed(&c.host, db, c.kind, c.who.is_server.then_some(c.who.sub.as_str()))?;
        if c.kind == Kind::Docs && db == JOIN_REQUESTS_DB {
            // An administrator may have decided.
            c.host.sweep_requests_now();
        }
    }
    Ok(Json(json!({ "success": true, "receipts": ack.receipts, "rejected": ack.rejected })).into_response())
}

/// Server-sent events: which databases of the tenant have something new, and messages. The
/// stream ends when the device loses its access, or the one to a database it listens to.
async fn events(c: Caller, query: HashMap<String, String>) -> R<Response> {
    let mut news = c.app.news.subscribe();
    let host = Arc::downgrade(&c.host);
    let from = Arc::new((c.who, c.kind, query));
    let first = from.clone();
    let listener = blocking(move || Listener::new(&c.host, &first.0, first.1, &first.2)).await?;
    let may_stay = move || {
        let (host, from) = (host.upgrade(), from.clone());
        blocking(move || {
            let who = host.as_ref().and_then(|h| h.still_valid(&from.0));
            Ok(host.zip(who).is_some_and(|(h, who)| Listener::new(&h, &who, from.1, &from.2).is_ok()))
        })
    };
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    tokio::spawn(async move {
        let mut frame = "event: hello\ndata: {\"protocolVersion\":\"sync-v5\"}\n\n".to_string();
        let mut beat = tokio::time::interval_at(tokio::time::Instant::now() + HEARTBEAT, HEARTBEAT);
        loop {
            if !frame.is_empty() && tx.send(Ok(std::mem::take(&mut frame).into())).await.is_err() {
                return;
            }
            let check = tokio::select! {
                _ = tx.closed() => return,
                _ = beat.tick() => {
                    frame = format!(": heartbeat {}\n\n", now_ms());
                    true
                }
                n = news.recv() => match n {
                    Ok(n) => {
                        frame = listener.frame(&n).unwrap_or_default();
                        listener.is_about_access(&n)
                    }
                    // Too slow, something is lost: the client connects again and catches up.
                    Err(_) => return,
                },
            };
            if check && !may_stay().await.unwrap_or(false) {
                return;
            }
        }
    });
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    let head = [(header::CONTENT_TYPE, "text/event-stream"), (header::CACHE_CONTROL, "no-cache, no-transform")];
    Ok((head, [("x-accel-buffering", "no")], Body::from_stream(stream)).into_response())
}
