//! What servers say to each other: `/system/peer/*` (reference: `PeerAuthService.ts`,
//! `clusterHttp.ts`, `peer/types.ts`).
//!
//! A server signs in with its key once for all tenants. It may copy entries, but not
//! administer anything.
use crate::http::{blocking, login_field, Fail, Meter, Server, HEARTBEAT, R, S};
use crate::hub::TrustedServer;
use crate::live::{News, What};
use axum::body::{Body, Bytes};
use axum::extract::{Extension, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use mindoodb_core::bloom::{Bloom, BloomSummary};
use mindoodb_core::crypto::unb64;
use mindoodb_core::lock::Mutex;
use mindoodb_core::login::{same_key, signed_by, Challenges, Denied, LegacySignatures, Secret};
use mindoodb_core::now_ms;
use mindoodb_core::rights::USER_DIRECTORY_DB;
use mindoodb_core::sync::{is_network_error, Failed};
use mindoodb_core::transfer::{AccessDenied, InvalidToken, RateLimited, SignInRefused, TooLarge};
use mindoodb_core::trust::DIRECTORY_DB;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::mpsc;

const CHALLENGE_MS: i64 = 5 * 60_000;
const TOKEN_SECONDS: i64 = 60 * 60;
/// So that nobody makes this server allocate without end.
const MAX_BLOOM_BITS: u64 = 1 << 22;

/// Which way entries go, seen from this server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    #[default]
    Bidirectional,
    Push,
    Pull,
    Disabled,
}
impl Direction {
    pub fn pushes(self) -> bool {
        matches!(self, Self::Bidirectional | Self::Push)
    }
    pub fn pulls(self) -> bool {
        matches!(self, Self::Bidirectional | Self::Pull)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    #[default]
    Peer,
    Hub,
    /// Talks to hubs only.
    Spoke,
}
impl Role {
    pub fn talks_to(self, other: Role) -> bool {
        !(self == Self::Spoke && other == Self::Spoke)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Files {
    /// With their documents.
    #[default]
    Eager,
    /// After all documents.
    Lazy,
    Never,
}

/// How this server works with another one. What cannot be read counts as not set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Settings {
    pub direction: Direction,
    pub role: Role,
    pub attachments: Files,
}
impl Settings {
    pub fn of(v: &Map<String, Value>) -> Self {
        fn read<T: Default + for<'a> Deserialize<'a>>(v: Option<&Value>) -> T {
            v.and_then(|v| T::deserialize(v).ok()).unwrap_or_default()
        }
        Self { direction: read(v.get("direction")), role: read(v.get("role")), attachments: read(v.get("attachments")) }
    }
    /// The name of the first one that has a value nobody knows.
    pub fn invalid(v: &Value) -> Option<&'static str> {
        fn bad<T: for<'a> Deserialize<'a>>(v: &Value) -> bool {
            !v.is_null() && T::deserialize(v).is_err()
        }
        let all = [
            ("direction", bad::<Direction>(&v["direction"])),
            ("role", bad::<Role>(&v["role"])),
            ("attachments", bad::<Files>(&v["attachments"])),
        ];
        all.into_iter().find(|(_, bad)| *bad).map(|(name, _)| name)
    }
}

/// The directories first: without them the other server cannot know who wrote the rest.
pub fn in_order(dbs: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut all: Vec<String> = dbs.into_iter().collect();
    let rank = |db: &str| [DIRECTORY_DB, USER_DIRECTORY_DB].iter().position(|d| *d == db).unwrap_or(2);
    all.sort_by(|a, b| (rank(a), a).cmp(&(rank(b), b)));
    all.dedup();
    all
}

/// Without ids of entries, which would name documents.
pub fn redact(text: &str) -> String {
    let (mut out, mut run) = (String::new(), String::new());
    for c in text.chars().map(Some).chain([None]) {
        if let Some(c) = c.filter(char::is_ascii_hexdigit) {
            run.push(c);
            continue;
        }
        out += if run.len() >= 16 { "<redacted>" } else { &run };
        run.clear();
        out.extend(c);
    }
    out
}

/// What went wrong with another server.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Trouble {
    Auth,
    Network,
    AccessDenied,
    Protocol,
    Internal,
}
impl Trouble {
    pub fn of(e: &anyhow::Error) -> Self {
        // A server holds no user identity. A 403 means that these entries are refused.
        if e.is::<AccessDenied>() || e.is::<SignInRefused>() {
            return Self::AccessDenied;
        }
        if e.is::<InvalidToken>() {
            return Self::Auth;
        }
        if e.is::<RateLimited>() {
            return Self::Network;
        }
        if e.is::<TooLarge>() {
            return Self::Protocol;
        }
        if let Some(f) = e.downcast_ref::<Failed>() {
            return if f.status == 401 { Self::Auth } else { Self::Protocol };
        }
        if is_network_error(e) {
            return Self::Network;
        }
        Self::Internal
    }
}

/// Servers that signed in here.
#[derive(Default)]
pub struct PeerLogins {
    /// The key of the server that asked.
    challenges: Challenges<String>,
    secret: Secret,
    /// The tenants a server asked about that are here as well. It hears of no others.
    shared: Mutex<HashMap<String, HashSet<String>>>,
}
#[derive(Serialize, Deserialize)]
struct Token {
    sub: String,
    publicsignkey: String,
    /// Only a token that says so is one of a server.
    peer: bool,
    iat: i64,
    exp: i64,
}
fn find(servers: &[TrustedServer], key: &str) -> Option<TrustedServer> {
    servers.iter().find(|s| same_key(&s.info.signing_public_key, key)).cloned()
}
impl PeerLogins {
    pub fn challenge(&self, servers: &[TrustedServer], key: &str) -> Option<String> {
        find(servers, key).map(|s| self.challenges.issue(s.info.signing_public_key, CHALLENGE_MS))
    }
    pub fn authenticate(
        &self,
        servers: &[TrustedServer],
        challenge: &str,
        signature: &[u8],
        legacy: &LegacySignatures,
    ) -> Result<String, Denied> {
        let failed = |m: &str| Denied::Failed(m.into());
        let key = self.challenges.take(challenge)?;
        // It may be gone since it asked.
        let server = find(servers, &key).ok_or_else(|| failed("Peer is no longer trusted"))?;
        if !signed_by(&key, challenge, signature, legacy, "peer") {
            return Err(failed("Invalid signature"));
        }
        let iat = now_ms() / 1000;
        let token = Token { sub: server.info.name, publicsignkey: key, peer: true, iat, exp: iat + TOKEN_SECONDS };
        self.secret.sign(&token).map_err(|e| failed(&e.to_string()))
    }
    /// The server with this token, as long as it is trusted.
    pub fn server_of(&self, servers: &[TrustedServer], token: &str) -> Option<TrustedServer> {
        let t = self.secret.read::<Token>(token).filter(|t| t.peer && t.exp > now_ms() / 1000)?;
        find(servers, &t.publicsignkey).filter(|s| s.info.name == t.sub)
    }
    fn share(&self, server: &str, tenants: &[String]) {
        self.shared.lock().unwrap().insert(server.into(), tenants.iter().cloned().collect());
    }
    /// No server hears of a tenant before it has asked about it.
    pub fn shares(&self, server: &str, tenant: &str) -> bool {
        self.shared.lock().unwrap().get(server).is_some_and(|t| t.contains(tenant))
    }
}

/// The server that sent a request.
#[derive(Clone)]
struct From(String);

pub fn router(server: &Arc<Server>) -> Router<Arc<Server>> {
    let guarded = Router::new()
        .route("/system/peer/tenant-bloom", post(tenant_bloom))
        .route("/system/peer/databases", get(databases))
        .route("/system/peer/events", get(events))
        .route("/system/peer/sync", post(sync))
        .route_layer(middleware::from_fn_with_state(server.clone(), authorize));
    Router::new()
        .route("/system/peer/challenge", post(challenge))
        .route("/system/peer/authenticate", post(authenticate))
        .merge(guarded)
        .route_layer(middleware::from_fn_with_state(server.clone(), gate))
}
async fn gate(State(app): S, Extension(meter): Extension<Meter>, req: Request, next: Next) -> Response {
    match meter.spend(&app.limits.peer, &meter.key(), "Too many peer requests, please try again later") {
        Ok(()) => next.run(req).await,
        Err(f) => f.into_response(),
    }
}
fn no(why: impl Into<String>) -> Fail {
    Fail(StatusCode::UNAUTHORIZED, None, why.into())
}
async fn authorize(State(app): S, mut req: Request, next: Next) -> Response {
    let token = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    let Some(token) = token else { return no("Missing or invalid Authorization header").into_response() };
    let Some(server) = app.cluster.server_of(token) else { return no("Invalid or expired peer token").into_response() };
    req.extensions_mut().insert(From(server.info.name));
    next.run(req).await
}

fn text(body: &Value, name: &str) -> R<Option<String>> {
    Ok(login_field(body, name)?.filter(|s| !s.is_empty()).map(String::from))
}
async fn challenge(State(app): S, body: Body) -> R<Json<Value>> {
    let body = app.open_json(body).await?;
    let key = text(&body, "publicsignkey")?.ok_or_else(|| Fail::invalid("publicsignkey is required"))?;
    let c = app.cluster.peers.challenge(&app.hub.trusted_servers(), &key).ok_or_else(|| no("Unknown peer"))?;
    Ok(Json(json!({ "challenge": c })))
}
async fn authenticate(State(app): S, body: Body) -> R<Json<Value>> {
    let body = app.open_json(body).await?;
    let (Some(c), Some(signature)) = (text(&body, "challenge")?, text(&body, "signature")?) else {
        return Err(Fail::invalid("challenge and signature are required"));
    };
    let signature = unb64(&signature).map_err(|_| Fail::invalid("signature must be base64"))?;
    let token = app.cluster.peers.authenticate(&app.hub.trusted_servers(), &c, &signature, &app.hub.legacy);
    Ok(Json(json!({ "success": true, "token": token.map_err(|e| no(e.to_string()))? })))
}

/// Which tenants both have. Neither tells the other which ones it has besides.
async fn tenant_bloom(State(app): S, Extension(from): Extension<From>, body: Body) -> R<Json<Value>> {
    let body = app.json(body).await?;
    if !body["bloom"].is_object() {
        return Err(Fail::invalid("bloom summary is required"));
    }
    let bad = || Fail::invalid("Invalid bloom summary");
    let bloom = BloomSummary::deserialize(&body["bloom"]).ok().filter(|b| (1..=MAX_BLOOM_BITS).contains(&b.bit_count)).ok_or_else(bad)?;
    let bloom = Bloom::from_summary(bloom).map_err(|_| bad())?;
    blocking(move || {
        let found: Vec<String> = app.hub.tenants()?.into_iter().filter(|t| bloom.might_contain(t)).collect();
        app.cluster.peers.share(&from.0, &found);
        Ok(Json(json!({ "tenantIds": found })))
    })
    .await
}
async fn databases(State(app): S, Extension(from): Extension<From>, Query(query): Query<HashMap<String, String>>) -> R<Json<Value>> {
    let tenant = query.get("tenantId").filter(|t| !t.is_empty()).cloned().ok_or_else(|| Fail::invalid("tenantId is required"))?;
    if !app.cluster.peers.shares(&from.0, &tenant) {
        return Err(Fail::not_found("Tenant not found"));
    }
    blocking(move || Ok(Json(json!({ "databases": app.host(&tenant)?.tenant.db_ids()? })))).await
}

/// None if the server is not to hear about it: it sent it, or does not have the tenant.
pub fn frame(logins: &PeerLogins, server: &str, news: &News) -> Option<String> {
    let What::Change(_, data) = &news.what else { return None };
    if news.origin.as_deref() == Some(server) || !logins.shares(server, &news.tenant) {
        return None;
    }
    let mut data = data.clone();
    data["tenantId"] = json!(news.tenant);
    Some(format!("event: change\ndata: {data}\n\n"))
}
async fn events(State(app): S, Extension(from): Extension<From>) -> Response {
    let mut news = app.cluster.listen();
    let app = Arc::downgrade(&app);
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    tokio::spawn(async move {
        let mut frame = "event: hello\ndata: {}\n\n".to_string();
        let mut beat = tokio::time::interval_at(tokio::time::Instant::now() + HEARTBEAT, HEARTBEAT);
        loop {
            if !frame.is_empty() && tx.send(Ok(std::mem::take(&mut frame).into())).await.is_err() {
                return;
            }
            let heard = tokio::select! {
                _ = tx.closed() => return,
                _ = beat.tick() => None,
                n = news.recv() => match n {
                    Ok(n) => Some(n),
                    Err(_) => return, // it connects again and catches up
                },
            };
            let Some(app) = app.upgrade() else { return };
            if !app.hub.trusted_servers().iter().any(|s| s.info.name == from.0) {
                return;
            }
            frame = match heard {
                Some(n) => self::frame(&app.cluster.peers, &from.0, &n).unwrap_or_default(),
                None => format!(": heartbeat {}\n\n", now_ms()),
            };
        }
    });
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    let head = [(header::CONTENT_TYPE, "text/event-stream"), (header::CACHE_CONTROL, "no-cache, no-transform")];
    (head, [("x-accel-buffering", "no")], Body::from_stream(stream)).into_response()
}

/// "I have something for you": this server gets it by itself, so that one place knows how
/// far both are.
async fn sync(State(app): S, Extension(from): Extension<From>, body: Body) -> R<Response> {
    let body = app.json(body).await?;
    let replicator = app.cluster.replicator(&from.0).ok_or_else(|| {
        let why = format!("No outbound session configured for peer {} (missing url in trusted-servers.json)", from.0);
        Fail(StatusCode::CONFLICT, None, why)
    })?;
    let (tenant, db) = (text(&body, "tenantId")?, text(&body, "dbId")?);
    replicator.sync_soon(tenant, db);
    Ok((StatusCode::ACCEPTED, Json(json!({ "accepted": true }))).into_response())
}
