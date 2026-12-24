//! Minimal sync server of the spike: one tenant, one database, sync-v5 over HTTP.
//!   mdb-server <trust.json> <dataDir> <port> [bindAddress]
//!
//! NOT for production: trusted devices come from a static file instead of the
//! tenant directory, there is no access control, rate limit, TLS or live feed.
use anyhow::{anyhow, bail, Context, Result};
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use mindoodb_core::crypto::{aes_seal, b64, challenge_bytes, hex, random, rsa_wrap, unb64, verify_ed25519, Witness};
use mindoodb_core::framing::{put_chunk, put_json, Reader, GET_FORMAT, PUT_FORMAT};
use mindoodb_core::store::Cursor;
use mindoodb_core::{now_ms, Entry, Store};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

const MAX_SCAN_PAGE: usize = 1000;
const MAX_PUT_BODY: usize = 16 << 20;
const MAX_SESSIONS: usize = 1000;
const CHALLENGE_MS: i64 = 5 * 60_000;
const TOKEN_MS: i64 = 60 * 60_000;

struct Device {
    signing_pem: String,
    encryption_pem: String,
}
struct App {
    tenant: String,
    db: String,
    devices: Vec<Device>,
    store: Mutex<Store>,
    witness: Witness,
    /// challenge or token -> (device index, expiry)
    challenges: Mutex<HashMap<String, (usize, i64)>>,
    tokens: Mutex<HashMap<String, (usize, i64)>>,
}
type S = State<Arc<App>>;

struct Fail(StatusCode, String);
impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}
impl From<anyhow::Error> for Fail {
    fn from(e: anyhow::Error) -> Self {
        eprintln!("request failed: {e:#}");
        Fail(StatusCode::BAD_REQUEST, "bad request".into())
    }
}
type R<T> = Result<T, Fail>;

fn unauthorized() -> Fail {
    Fail(StatusCode::UNAUTHORIZED, "Invalid or expired token".into())
}

fn remember(map: &Mutex<HashMap<String, (usize, i64)>>, key: String, device: usize, ttl: i64) {
    let mut m = map.lock().unwrap();
    let now = now_ms();
    if m.len() >= MAX_SESSIONS {
        m.retain(|_, v| v.1 > now);
        if m.len() >= MAX_SESSIONS {
            m.clear();
        }
    }
    m.insert(key, (device, now + ttl));
}

impl App {
    fn store(&self) -> MutexGuard<'_, Store> {
        self.store.lock().unwrap()
    }
    fn device(&self, tenant: &str, headers: &HeaderMap) -> R<&Device> {
        let token = headers.get("authorization").and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
        let found = token.and_then(|t| self.tokens.lock().unwrap().get(t).copied());
        match found {
            Some((d, until)) if tenant == self.tenant && until > now_ms() => Ok(&self.devices[d]),
            _ => Err(unauthorized()),
        }
    }
    fn check_db(&self, body: &Value) -> R<()> {
        if body["dbId"] == self.db.as_str() {
            Ok(())
        } else {
            Err(Fail(StatusCode::NOT_FOUND, "unknown database".into()))
        }
    }
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> R<T> + Send + 'static) -> R<T> {
    tokio::task::spawn_blocking(f).await.map_err(|e| Fail(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
}

async fn challenge(State(app): S, Path(tenant): Path<String>, Json(body): Json<Value>) -> R<Json<Value>> {
    let h = hex(&random::<16>());
    let c = format!("mindoodb-auth-challenge/v2:{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]);
    // Unknown devices also get a challenge; the login then fails like a wrong signature.
    let device = app.devices.iter().position(|d| body["signingPublicKey"] == d.signing_pem.as_str());
    if let (Some(d), true) = (device, tenant == app.tenant) {
        remember(&app.challenges, c.clone(), d, CHALLENGE_MS);
    }
    Ok(Json(json!({ "challenge": c })))
}

async fn authenticate(State(app): S, Json(body): Json<Value>) -> Response {
    let c = body["challenge"].as_str().unwrap_or_default();
    let found = app.challenges.lock().unwrap().remove(c);
    let ok = found.filter(|(_, until)| *until > now_ms()).filter(|(d, _)| {
        let check = || -> Result<bool> {
            let sig = unb64(body["signature"].as_str().unwrap_or_default())?;
            verify_ed25519(&app.devices[*d].signing_pem, &challenge_bytes(c)?, &sig)
        };
        check().unwrap_or(false)
    });
    match ok {
        Some((d, _)) => {
            let token = hex(&random::<32>());
            remember(&app.tokens, token.clone(), d, TOKEN_MS);
            Json(json!({ "success": true, "token": token })).into_response()
        }
        None => (StatusCode::UNAUTHORIZED, Json(json!({ "success": false, "error": "Authentication failed" }))).into_response(),
    }
}

async fn capabilities(State(app): S, Path(tenant): Path<String>, headers: HeaderMap) -> R<Json<Value>> {
    app.device(&tenant, &headers)?;
    Ok(Json(json!({ "capabilities": {
        "protocolVersion": "sync-v5", "supportsCursorScan": true, "supportsIdBloomSummary": false,
        "supportsCompactionStatus": false, "supportsMaterializationPlanning": false,
        "supportsBatchMaterializationPlanning": false, "supportsAttachmentReadPlanning": false,
        "serverTime": now_ms(), "supportsStoreHead": true, "supportsSessionKeyWrap": true,
        "supportsBinaryEntries": true, "supportsPayloadOnlyEntries": true } })))
}

async fn head(State(app): S, Path(tenant): Path<String>, headers: HeaderMap, Json(body): Json<Value>) -> R<Json<Value>> {
    app.device(&tenant, &headers)?;
    app.check_db(&body)?;
    blocking(move || {
        let s = app.store();
        Ok(Json(json!({ "head": { "epoch": s.epoch, "maxReceiptOrder": s.max_order(), "entryCount": s.count()? } })))
    })
    .await
}

/// The stored JSON goes out as it is, without parsing it.
async fn scan(State(app): S, Path(tenant): Path<String>, headers: HeaderMap, Json(body): Json<Value>) -> R<Response> {
    app.device(&tenant, &headers)?;
    app.check_db(&body)?;
    if body["filters"].as_object().is_some_and(|f| f.values().any(|v| !v.is_null())) {
        return Err(Fail(StatusCode::NOT_IMPLEMENTED, "scan filters are not part of the spike".into()));
    }
    blocking(move || {
        let cursor: Option<Cursor> = serde_json::from_value(body["cursor"].clone()).map_err(anyhow::Error::from)?;
        let limit = body["limit"].as_u64().map_or(MAX_SCAN_PAGE, |l| (l as usize).clamp(1, MAX_SCAN_PAGE));
        let s = app.store();
        let mut rows = s.scan_json(cursor.as_ref(), limit + 1)?;
        let more = rows.len() > limit;
        rows.truncate(limit);
        let next = match rows.last() {
            Some(j) => {
                let v: Value = serde_json::from_str(j).map_err(anyhow::Error::from)?;
                json!({ "receiptOrder": v["receiptOrder"], "id": v["id"] })
            }
            None => json!(cursor),
        };
        let out = format!(
            "{{\"entries\":[{}],\"nextCursor\":{next},\"hasMore\":{more},\"epoch\":\"{}\"}}",
            rows.join(","),
            s.epoch
        );
        Ok(([("content-type", "application/json")], out).into_response())
    })
    .await
}

async fn has(State(app): S, Path(tenant): Path<String>, headers: HeaderMap, Json(body): Json<Value>) -> R<Json<Value>> {
    app.device(&tenant, &headers)?;
    app.check_db(&body)?;
    blocking(move || {
        let ids = ids_of(&body);
        let present = app.store().present(&ids)?;
        Ok(Json(json!({ "ids": ids.iter().filter(|i| present.contains(*i)).collect::<Vec<_>>() })))
    })
    .await
}

fn ids_of(body: &Value) -> Vec<String> {
    body["ids"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect()
}

/// Streams the entries: at most a few chunks are in memory, however many ids
/// the client asks for.
async fn get_entries(State(app): S, Path(tenant): Path<String>, headers: HeaderMap, Json(body): Json<Value>) -> R<Response> {
    let encryption_pem = app.device(&tenant, &headers)?.encryption_pem.clone();
    app.check_db(&body)?;
    let payload_only = body["payloadOnly"] == true;
    let key = random::<32>();
    let wrapped = b64(&rsa_wrap(&encryption_pem, &key)?);
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Bytes, std::io::Error>>(2);
    tokio::task::spawn_blocking(move || {
        let run = || -> Result<()> {
            let mut out = Vec::new();
            put_json(&mut out, &json!({ "format": GET_FORMAT, "wrappedSessionKey": wrapped, "payloadOnly": payload_only }))?;
            for part in ids_of(&body).chunks(50) {
                app.store().for_each(part, |e| {
                    let iv = random::<12>();
                    let mut meta = if payload_only { json!({ "id": e.meta.id }) } else { serde_json::to_value(&e.meta)? };
                    meta["iv"] = json!(b64(&iv));
                    put_json(&mut out, &meta)?;
                    put_chunk(&mut out, &aes_seal(&key, &iv, &e.data)?);
                    Ok(())
                })?;
                if tx.blocking_send(Ok(std::mem::take(&mut out).into())).is_err() {
                    return Ok(()); // client is gone
                }
            }
            if !out.is_empty() {
                let _ = tx.blocking_send(Ok(out.into()));
            }
            Ok(())
        };
        if let Err(e) = run() {
            eprintln!("getEntries failed: {e:#}");
            let _ = tx.blocking_send(Err(std::io::Error::other("read failed")));
        }
    });
    let stream = tokio_stream::wrappers::ReceiverStream::new(rx);
    Ok(([("content-type", "application/octet-stream")], Body::from_stream(stream)).into_response())
}

async fn put_entries(State(app): S, Path(tenant): Path<String>, headers: HeaderMap, body: Bytes) -> R<Json<Value>> {
    app.device(&tenant, &headers)?;
    blocking(move || {
        let mut r = Reader(&body);
        let header: Value = serde_json::from_slice(r.require()?).map_err(anyhow::Error::from)?;
        if header["format"] != PUT_FORMAT {
            return Err(Fail(StatusCode::BAD_REQUEST, "unsupported binary entry format".into()));
        }
        app.check_db(&header)?;
        let (mut accepted, mut rejected) = (vec![], vec![]);
        let now = now_ms();
        while let Some(meta) = r.next_chunk()? {
            let mut e = Entry { meta: serde_json::from_slice(meta).map_err(anyhow::Error::from)?, data: r.require()?.to_vec() };
            let trusted = app.devices.iter().any(|d| d.signing_pem == e.meta.created_by_public_key);
            match e.verify() {
                Ok(()) if trusted => {
                    app.witness.stamp(&mut e.meta, &app.db, now);
                    accepted.push(e);
                }
                Ok(()) => rejected.push(json!({ "id": e.meta.id, "reason": "unknown author", "rejectionClass": "signature" })),
                Err(x) => rejected.push(json!({ "id": e.meta.id, "reason": x.to_string(), "rejectionClass": "signature" })),
            }
        }
        app.store().put(&accepted)?;
        let receipts: Vec<_> = accepted.into_iter().map(|e| e.meta).collect();
        Ok(Json(json!({ "success": true, "receipts": receipts, "rejected": rejected })))
    })
    .await
}

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 {
        bail!("usage: mdb-server <trust.json> <dataDir> <port> [bindAddress]");
    }
    let t: Value = serde_json::from_slice(&std::fs::read(&a[1]).context("trust file")?)?;
    let s = |k: &str| t[k].as_str().map(String::from).ok_or_else(|| anyhow!("{k} is missing in the trust file"));
    std::fs::create_dir_all(&a[2])?;
    let seed_path = format!("{}/witness.seed", a[2]);
    let seed: [u8; 32] = match std::fs::read(&seed_path) {
        Ok(b) => b.try_into().map_err(|_| anyhow!("damaged {seed_path}"))?,
        Err(_) => {
            use std::{io::Write, os::unix::fs::OpenOptionsExt};
            let b = random::<32>();
            std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&seed_path)?.write_all(&b)?;
            b
        }
    };
    let app = Arc::new(App {
        tenant: s("tenantId")?,
        db: s("dbId")?,
        devices: vec![Device { signing_pem: s("signingPublicKeyPem")?, encryption_pem: s("encryptionPublicKeyPem")? }],
        store: Mutex::new(Store::open(format!("{}/docs.db", a[2]))?),
        witness: Witness::from_seed(&seed)?,
        challenges: Default::default(),
        tokens: Default::default(),
    });
    let router = Router::new()
        .route("/health", get(|| async { Json(json!({ "status": "ok" })) }))
        .route("/{tenant}/auth/challenge", post(challenge))
        .route("/{tenant}/auth/authenticate", post(authenticate))
        .route("/{tenant}/sync/docs/capabilities", get(capabilities))
        .route("/{tenant}/sync/docs/getStoreHead", post(head))
        .route("/{tenant}/sync/docs/scanEntriesSince", post(scan))
        .route("/{tenant}/sync/docs/hasEntries", post(has))
        .route("/{tenant}/sync/docs/getEntriesBinary", post(get_entries))
        .route("/{tenant}/sync/docs/putEntriesBinary", post(put_entries))
        .layer(DefaultBodyLimit::max(MAX_PUT_BODY))
        .with_state(app);
    let bind = format!("{}:{}", a.get(4).map_or("127.0.0.1", String::as_str), a[3]);
    tokio::runtime::Builder::new_current_thread().enable_io().max_blocking_threads(4).build()?.block_on(async {
        axum::serve(tokio::net::TcpListener::bind(&bind).await?, router).await?;
        Ok(())
    })
}
