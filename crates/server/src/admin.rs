//! `/system/*`: tenants, trusted servers and the configuration of a running server
//! (reference: `SystemAdminAuth.ts`, `MindooDBServerCore.ts`). Missing: cluster.
use crate::config::{backup_time, tenant_in, Config};
use crate::http::{at_most_chars, blocking, login_field, Fail, Meter, Server, R, S};
use crate::hub::{Registered, ServerInfo, TenantConfig, TrustedServer};
use crate::peer_url;
use axum::body::Body;
use axum::extract::{Extension, Path, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use mindoodb_core::crypto::unb64;
use mindoodb_core::login::{signed_by, Challenges, Secret};
use mindoodb_core::{now_ms, validate};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::Arc;

const MAX_KEY: usize = 8192;
const CHALLENGE_MS: i64 = 5 * 60_000;
const TOKEN_SECONDS: i64 = 60 * 60;

#[derive(Default)]
pub struct Admins {
    /// Name and key of who asked.
    challenges: Challenges<(String, String)>,
    secret: Secret,
}
/// Who is logged in. What they may do is looked up for each request.
#[derive(Clone, Serialize, Deserialize)]
struct Token {
    sub: String,
    #[serde(rename = "publicsignkey")]
    key: String,
    iat: i64,
    exp: i64,
}

pub fn router(server: &Arc<Server>) -> Router<Arc<Server>> {
    let guarded = Router::new()
        .route("/system/tenants", get(tenants))
        .route("/system/tenants/{id}", post(register).put(update).delete(remove))
        .route("/system/trusted-servers", get(servers).post(trust))
        .route("/system/trusted-servers/{name}", delete(distrust))
        .route("/system/config", get(config).put(configure))
        .route("/system/config/backups", get(backups))
        .route("/system/config/backups/{file}", get(backup))
        .route_layer(middleware::from_fn_with_state(server.clone(), authorize));
    Router::new()
        .route("/system/auth/challenge", post(challenge))
        .route("/system/auth/authenticate", post(authenticate))
        .merge(guarded)
        .route_layer(middleware::from_fn_with_state(server.clone(), gate))
}

/// Before anything else: may this address administer, and not too often.
async fn gate(State(app): S, Extension(meter): Extension<Meter>, req: Request, next: Next) -> Response {
    if !app.admin_ips.allows(meter.ip) {
        return Fail(StatusCode::FORBIDDEN, None, "Forbidden: system admin IP not allowed".into()).into_response();
    }
    match meter.spend(&app.limits.system, &meter.key(), "Too many system requests, please try again later") {
        Ok(()) => next.run(req).await,
        Err(f) => f.into_response(),
    }
}

async fn authorize(State(app): S, mut req: Request, next: Next) -> Response {
    let (method, path) = (req.method().to_string(), req.uri().path().to_string());
    let token = req.headers().get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    let who = token.map(|t| app.admins.secret.read::<Token>(t).filter(|t| t.exp > now_ms() / 1000));
    let who = match who {
        None => return unauthorized("Missing or invalid Authorization header"),
        Some(None) => return unauthorized("Invalid or expired token"),
        Some(Some(t)) => t,
    };
    let mut allowed = app.config.read().unwrap().allows(&method, &path, &who.sub, &who.key);
    if !allowed && method == "DELETE" {
        // Whoever administers a tenant may delete it.
        if let Some(id) = tenant_in(&path).map(str::to_lowercase) {
            let (app, key) = (app.clone(), who.key.clone());
            allowed = blocking(move || Ok(app.hub.is_admin_of(&id, &key))).await.unwrap_or(false);
        }
    }
    if !allowed {
        return Fail(StatusCode::FORBIDDEN, None, "Forbidden: insufficient capabilities".into()).into_response();
    }
    req.extensions_mut().insert(who);
    next.run(req).await
}
fn unauthorized(why: &str) -> Response {
    Fail(StatusCode::UNAUTHORIZED, None, why.into()).into_response()
}

async fn challenge(State(app): S, Extension(meter): Extension<Meter>, body: Body) -> R<Json<Value>> {
    let body = app.json(body).await?;
    let name = |n: &str| body[n].as_str();
    meter.challenge(&app, "system", name("username"), name("publicsignkey"))?;
    let user = required(&body, "username")?;
    let key = required(&body, "publicsignkey")?;
    check_user(&user)?;
    at_most_chars(&key, MAX_KEY, "publicsignkey")?;
    blocking(move || {
        let hub = &app.hub;
        let known = app.config.read().unwrap().knows(&user, &key);
        // The administrator of a tenant may come to delete it.
        if !known && !hub.tenants()?.iter().any(|t| hub.is_admin_of(t, &key)) {
            return Err(Fail::not_found("System admin principal not found"));
        }
        Ok(Json(json!({ "challenge": app.admins.challenges.issue((user, key), CHALLENGE_MS) })))
    })
    .await
}

async fn authenticate(State(app): S, Extension(meter): Extension<Meter>, body: Body) -> R<Response> {
    meter.authenticate(&app, "system")?;
    let body = app.json(body).await?;
    blocking(move || {
        let text = |name| login_field(&body, name).map(|f| f.filter(|s| !s.is_empty()));
        let (Some(c), Some(signature)) = (text("challenge")?, text("signature")?) else {
            return Err(Fail::invalid("challenge and signature are required"));
        };
        let signature = unb64(signature).map_err(|_| Fail::invalid("signature must be base64"))?;
        let no = |why: String| (StatusCode::UNAUTHORIZED, Json(json!({ "success": false, "error": why }))).into_response();
        let (sub, key) = match app.admins.challenges.take(c) {
            Ok(who) => who,
            Err(e) => return Ok(no(e.to_string())),
        };
        if !signed_by(&key, c, &signature, &app.hub.legacy, "system-admin") {
            return Ok(no("Invalid signature".into()));
        }
        let iat = now_ms() / 1000;
        let token = app.admins.secret.sign(&Token { sub, key, iat, exp: iat + TOKEN_SECONDS })?;
        Ok(Json(json!({ "success": true, "token": token })).into_response())
    })
    .await
}

/// A text field that must be there.
fn required(body: &Value, name: &str) -> R<String> {
    optional(body, name)?.filter(|s| !s.is_empty()).ok_or_else(|| Fail::invalid(format!("{name} is required")))
}
fn optional(body: &Value, name: &str) -> R<Option<String>> {
    match &body[name] {
        Value::Null => Ok(None),
        Value::String(s) => Ok(Some(s.clone())),
        _ => Err(Fail::invalid(format!("{name} must be a string"))),
    }
}
fn check_user(name: &str) -> R<()> {
    at_most_chars(name, 256, "username")?;
    if name.is_empty() || name.contains(|c: char| c.is_ascii_control()) {
        return Err(Fail::invalid("username must not be empty or contain control characters"));
    }
    Ok(())
}
fn tenant_id(id: &str) -> R<String> {
    let id = id.to_lowercase();
    validate::tenant_id(&id).map_err(|e| Fail::invalid(e.to_string()))?;
    Ok(id)
}
fn existing(app: &Server, id: &str) -> R<String> {
    let id = tenant_id(id)?;
    if !app.hub.has(&id) {
        return Err(Fail::not_found("Tenant not found"));
    }
    Ok(id)
}
/// This server always uses SQLite, but keeps the setting for the Node server.
fn store_type(body: &Value) -> R<Option<String>> {
    let kind = optional(body, "defaultStoreType")?;
    if kind.as_deref().is_some_and(|k| !["inmemory", "file", "sqlite"].contains(&k)) {
        return Err(Fail::invalid("defaultStoreType must be inmemory, file or sqlite"));
    }
    Ok(kind)
}
fn done(message: String) -> Json<Value> {
    Json(json!({ "success": true, "message": message }))
}

async fn tenants(State(app): S) -> R<Json<Value>> {
    blocking(move || Ok(Json(json!({ "tenants": app.hub.tenants()? })))).await
}

async fn register(State(app): S, Path(id): Path<String>, body: Body) -> R<Response> {
    let body = app.json(body).await?;
    blocking(move || {
        let id = tenant_id(&id)?;
        let key = |name| {
            let key = required(&body, name)?;
            at_most_chars(&key, MAX_KEY, name).map(|_| key)
        };
        let config = TenantConfig {
            admin_signing_public_key: key("adminSigningPublicKey")?,
            admin_encryption_public_key: key("adminEncryptionPublicKey")?,
            admin_username: optional(&body, "adminUsername")?,
            default_store_type: Some(store_type(&body)?.unwrap_or_else(|| "sqlite".into())),
            users: Some(vec![]),
            other: Map::new(),
        };
        if let Some(name) = &config.admin_username {
            check_user(name)?;
        }
        let text = |name| {
            let v = optional(&body, name)?.filter(|s| !s.is_empty());
            v.as_deref().map_or(Ok(()), |v| at_most_chars(v, MAX_KEY, name)).map(|_| v)
        };
        let raw = |name: &str, v: &str| unb64(v).map_err(|_| Fail::invalid(format!("{name} must be base64")));
        let key = match (text("encryptedPublicInfosKey")?, text("publicInfosKey")?) {
            (Some(sealed), _) => app
                .hub
                .open_key(&raw("encryptedPublicInfosKey", &sealed)?)
                .map_err(|_| Fail::invalid("encryptedPublicInfosKey was not encrypted for this server"))?,
            (_, Some(plain)) => raw("publicInfosKey", &plain)?,
            _ => return Err(Fail::invalid("encryptedPublicInfosKey or publicInfosKey is required")),
        };
        if key.len() != 32 {
            return Err(Fail::invalid("the $publicinfos key must have 32 bytes"));
        }
        let (status, created, message) = match app.hub.register(&id, &config, key)? {
            Registered::New => (StatusCode::CREATED, true, format!("Tenant {id} registered successfully")),
            Registered::Known => (StatusCode::OK, false, format!("Tenant {id} already exists with matching $publicinfos key")),
            Registered::Taken => {
                return Err(Fail(StatusCode::CONFLICT, None, format!("Tenant {id} already exists with different $publicinfos key")))
            }
        };
        Ok((status, Json(json!({ "success": true, "tenantId": id, "created": created, "message": message }))).into_response())
    })
    .await
}

async fn update(State(app): S, Path(id): Path<String>, body: Body) -> R<Json<Value>> {
    let body = app.json(body).await?;
    blocking(move || {
        let id = existing(&app, &id)?;
        if let Some(kind) = store_type(&body)? {
            app.hub.set_store_type(&id, &kind)?;
        }
        Ok(done(format!("Tenant {id} updated")))
    })
    .await
}

async fn remove(State(app): S, Path(id): Path<String>) -> R<Json<Value>> {
    blocking(move || {
        let id = existing(&app, &id)?;
        app.hub.remove(&id)?;
        Ok(done(format!("Tenant {id} removed")))
    })
    .await
}

async fn servers(State(app): S) -> Json<Value> {
    Json(json!({ "servers": app.hub.trusted_servers() }))
}

async fn trust(State(app): S, body: Body) -> R<Response> {
    let body = app.json(body).await?;
    blocking(move || {
        let field = |name, max| {
            let v = optional(&body, name)?.filter(|s| !s.is_empty());
            let v = v.ok_or_else(|| Fail::invalid("name, signingPublicKey, and encryptionPublicKey are required"))?;
            at_most_chars(&v, max, name).map(|_| v)
        };
        let info = ServerInfo {
            name: field("name", 256)?,
            signing_public_key: field("signingPublicKey", MAX_KEY)?,
            encryption_public_key: field("encryptionPublicKey", MAX_KEY)?,
        };
        let mut settings = Map::new();
        if let Some(url) = optional(&body, "url")? {
            at_most_chars(&url, 2048, "url")?;
            peer_url::check(&url, app.insecure_peers).map_err(|e| Fail::invalid(e.to_string()))?;
            settings.insert("url".into(), json!(url));
        }
        for (name, allowed) in [
            ("direction", &["bidirectional", "push", "pull", "disabled"][..]),
            ("role", &["peer", "hub", "spoke"]),
            ("attachments", &["eager", "lazy", "never"]),
        ] {
            match &body[name] {
                Value::Null => {}
                Value::String(v) if allowed.contains(&v.as_str()) => drop(settings.insert(name.into(), json!(v))),
                v => return Err(Fail::invalid(format!("Invalid {name}: {}", v.as_str().map_or(v.to_string(), String::from)))),
            }
        }
        let name = info.name.clone();
        if !app.hub.trust(TrustedServer { info, settings })? {
            return Err(Fail(StatusCode::CONFLICT, None, format!("Trusted server \"{name}\" already exists")));
        }
        Ok((StatusCode::CREATED, done(format!("Trusted server \"{name}\" added"))).into_response())
    })
    .await
}

async fn distrust(State(app): S, Path(name): Path<String>) -> R<Json<Value>> {
    blocking(move || {
        at_most_chars(&name, 256, "serverName")?;
        if !app.hub.distrust(&name)? {
            return Err(Fail::not_found("Trusted server not found"));
        }
        Ok(done(format!("Trusted server \"{name}\" removed")))
    })
    .await
}

async fn config(State(app): S) -> Json<Value> {
    Json(app.config.read().unwrap().json().clone())
}

/// Takes effect at once, except for limits: those hold until the next start.
async fn configure(State(app): S, Extension(who): Extension<Token>, body: Body) -> R<Json<Value>> {
    let body = app.json(body).await?;
    blocking(move || {
        let new = Config::parse(&body, "config.json").map_err(|e| Fail::invalid(e.to_string()))?;
        if !new.allows("PUT", "/system/config", &who.sub, &who.key) {
            return Err(Fail::invalid("This change would remove your own access to PUT /system/config"));
        }
        let mut config = app.config.write().unwrap();
        let backup = app.config_file.replace(&new)?;
        *config = new;
        eprintln!("configuration changed by {}", who.sub);
        let mut out = json!({ "success": true });
        if let Some(b) = backup {
            out["backupFile"] = json!(b);
        }
        Ok(Json(out))
    })
    .await
}

async fn backups(State(app): S) -> R<Json<Value>> {
    blocking(move || {
        let all = app.config_file.backups()?;
        let all: Vec<Value> = all.into_iter().map(|(file, at)| json!({ "file": file, "createdAt": at })).collect();
        Ok(Json(json!({ "backups": all })))
    })
    .await
}

async fn backup(State(app): S, Path(file): Path<String>) -> R<Json<Value>> {
    blocking(move || {
        if backup_time(&file).is_none() {
            return Err(Fail::invalid("Invalid config backup filename"));
        }
        let found = app.config_file.backup(&file)?.ok_or_else(|| Fail::not_found("Config backup not found"))?;
        Ok(Json(json!({ "file": file, "config": found.json() })))
    })
    .await
}
