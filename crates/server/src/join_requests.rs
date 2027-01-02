//! Takes requests to join a tenant (reference: `JoinRequestService.ts`).
//!
//! The server sees the public part of an invitation and the envelope of a request. It
//! checks what it can: the invitation is open, the link known and not used by another
//! device, and there are not too many. Then it keeps the request as a document in
//! `joinrequests` that it signs itself, until an administrator decides or it expires.
//! What must outlast the documents is in `join-requests.json`, in the Node server's format.
use crate::config::write_file;
use crate::host::Host;
use crate::http::{blocking, Fail, Meter, Server, R, S};
use anyhow::{Context, Result};
use axum::body::Body;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use mindoodb_core::crypto::fingerprint;
use mindoodb_core::db::NewDoc;
use mindoodb_core::doc::Gone;
use mindoodb_core::invitations::{is_invitation_id, new_request_id, Invitation, LinkKind};
use mindoodb_core::join_inbox::{is_signed, summary_bytes, withdrawal_bytes, PublicInvitation, Submission, REQUEST_FORM};
use mindoodb_core::keys::PUBLIC_INFOS_KEY;
use mindoodb_core::lock::{Mutex, MutexGuard};
use mindoodb_core::log;
use mindoodb_core::login::same_key;
use mindoodb_core::rights::JOIN_REQUESTS_DB;
use mindoodb_core::{now_ms, validate};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

const MINUTE: i64 = 60_000;
const DAY: i64 = 24 * 60 * MINUTE;
const LIFETIME: i64 = 14 * DAY;
const REMEMBER_DECISIONS: i64 = 30 * DAY;
const MAX_SKEW: i64 = 15 * MINUTE;
const MAX_REQUEST: usize = 16 * 1024;
const MAX_KEY: usize = 1024;
const MAX_SIGNATURE: usize = 256;

/// `joinRequests` in config.json.
#[derive(Clone, Copy, Debug)]
pub struct JoinLimits {
    pub per_ip_and_hour: u64,
    /// Requests that wait.
    pub per_tenant: usize,
    pub on_this_server: usize,
}
impl JoinLimits {
    pub fn read(config: &Value) -> Self {
        let n = |k: &str, default| config["joinRequests"][k].as_f64().map_or(default, |n| n as u64);
        Self {
            per_ip_and_hour: n("maxRequestsPerIpPerHour", 5),
            per_tenant: n("maxPendingPerTenant", 500) as usize,
            on_this_server: n("maxPendingServerWide", 10_000) as usize,
        }
    }
}

/// Why a request is refused, with a code for programs.
#[derive(Debug)]
pub struct No(StatusCode, &'static str, String);
fn no<T>(status: u16, code: &'static str, why: &str) -> Result<T, No> {
    Err(No(StatusCode::from_u16(status).expect("a status"), code, why.into()))
}
impl From<anyhow::Error> for No {
    fn from(e: anyhow::Error) -> Self {
        log!(Warn, "join request failed: {e:#}");
        Self(StatusCode::INTERNAL_SERVER_ERROR, "internal", "Internal server error".into())
    }
}
impl IntoResponse for No {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.2, "code": self.1 }))).into_response()
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Waiting {
    device: String,
    invitation_id: String,
    expires_at: i64,
}
#[derive(Clone, Serialize, Deserialize)]
struct Decided {
    status: String,
    at: i64,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Data {
    v: u64,
    /// Which device used a personal link.
    used_nonces: BTreeMap<String, String>,
    /// Which devices asked through an invitation.
    devices: BTreeMap<String, Vec<String>>,
    pending: BTreeMap<String, Waiting>,
    /// So that a device learns what became of its request.
    decisions: BTreeMap<String, Decided>,
}
impl Data {
    fn expire(&mut self, now: i64) {
        let over: Vec<String> = self.pending.iter().filter(|(_, p)| p.expires_at <= now).map(|(id, _)| id.clone()).collect();
        over.iter().for_each(|id| self.decide(id, "expired", now));
        self.decisions.retain(|_, d| d.at >= now - REMEMBER_DECISIONS);
    }
    fn decide(&mut self, id: &str, status: &str, at: i64) {
        self.pending.remove(id);
        self.decisions.insert(id.into(), Decided { status: status.into(), at });
    }
}

/// The requests of one tenant. Whoever holds `data` is the only one to change them.
#[derive(Default)]
pub struct Inbox {
    /// None keeps it in memory.
    file: Option<PathBuf>,
    data: Mutex<Data>,
    /// How many of `everywhere` are here.
    counted: AtomicUsize,
    /// Requests that wait in all open tenants.
    everywhere: Arc<AtomicUsize>,
    last_sweep: Mutex<i64>,
}
impl Inbox {
    pub fn open(file: PathBuf, everywhere: Arc<AtomicUsize>) -> Self {
        // Without the file, used links work once more. An administrator still decides.
        let data = std::fs::read(&file).ok().and_then(|b| {
            let read = serde_json::from_slice(&b);
            read.inspect_err(|e| log!(Warn, "{} is damaged ({e}); join requests start over", file.display())).ok()
        });
        let inbox = Self {
            file: Some(file),
            data: Mutex::new(data.unwrap_or_default()),
            everywhere,
            counted: AtomicUsize::new(0),
            last_sweep: Mutex::new(0),
        };
        inbox.count(&inbox.data());
        inbox
    }
    #[track_caller]
    fn data(&self) -> MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn count(&self, data: &Data) {
        let before = self.counted.swap(data.pending.len(), Ordering::Relaxed);
        self.everywhere.fetch_add(data.pending.len(), Ordering::Relaxed);
        self.everywhere.fetch_sub(before, Ordering::Relaxed);
    }
    fn save(&self, data: &mut Data) -> Result<()> {
        self.count(data);
        data.v = 1;
        let Some(file) = &self.file else { return Ok(()) };
        write_file(file, &serde_json::to_vec(data)?)
    }
    /// Whether the last time is long enough ago; then it counts from now.
    fn is_due(&self, every: i64) -> bool {
        let (mut last, now) = (self.last_sweep.lock().unwrap(), now_ms());
        let due = now - *last > every;
        if due {
            *last = now;
        }
        due
    }
}
impl Drop for Inbox {
    fn drop(&mut self) {
        self.everywhere.fetch_sub(self.counted.load(Ordering::Relaxed), Ordering::Relaxed);
    }
}

fn check_time(at: i64) -> Result<(), No> {
    if now_ms().abs_diff(at) > MAX_SKEW as u64 {
        return no(400, "clock_skew", "Request time is too far from the server clock");
    }
    Ok(())
}
fn whole(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().filter(|n| n.fract() == 0.0 && n.abs() < 9e15).map(|n| n as i64))
}
/// The device that signed a request just now.
fn asked_by<'a>(body: &'a Value, what: &str, bytes: impl FnOnce(i64) -> Vec<u8>) -> Result<&'a str, No> {
    let text = |k: &str, max: usize| body[k].as_str().filter(|s| !s.is_empty() && s.len() <= max);
    let all = (text("deviceSigningPublicKey", MAX_KEY), text("signature", MAX_SIGNATURE), whole(&body["createdAt"]));
    let (Some(key), Some(signature), Some(at)) = all else {
        return no(400, "bad_request", &format!("Invalid {what} request"));
    };
    check_time(at)?;
    if !is_signed(key, &bytes(at), signature) {
        return no(400, "bad_signature", "Invalid device signature");
    }
    Ok(key)
}

fn read_submission(body: &Value, tenant: &str) -> Result<Submission, No> {
    if body.to_string().len() > MAX_REQUEST {
        return no(413, "too_large", &format!("Join request too large (max {MAX_REQUEST} bytes)"));
    }
    let bad = |why: &str| no(400, "bad_request", why);
    if body["v"].as_f64() != Some(1.0) {
        return bad("Unsupported join request version");
    }
    let text = |k: &str, max: usize| match body[k].as_str().filter(|s| !s.is_empty() && s.len() <= max) {
        Some(s) => Ok(s.to_string()),
        None => no(400, "bad_request", &format!("Invalid or missing \"{k}\"")),
    };
    let s = Submission {
        v: 1,
        tenant_id: text("tenantId", 128)?.to_lowercase(),
        invitation_id: text("invitationId", 64)?,
        nonce_hash: body.get("nonceHash").map(|_| text("nonceHash", 128)).transpose()?,
        device_signing_public_key: text("deviceSigningPublicKey", MAX_KEY)?,
        sealed_request: text("sealedRequest", MAX_REQUEST)?,
        signature: text("signature", MAX_SIGNATURE)?,
        created_at: match whole(&body["createdAt"]) {
            Some(at) => at,
            None => return bad("Invalid or missing \"createdAt\""),
        },
    };
    if s.tenant_id != tenant {
        return bad("Tenant id does not match the URL");
    }
    if !is_invitation_id(&s.invitation_id) {
        return bad("Invalid invitation id");
    }
    Ok(s)
}

impl Host {
    fn find_invitation(&self, id: &str) -> Result<Invitation, No> {
        // A tenant whose directory the server cannot read has none.
        if self.tenant.keys().get(self.tenant.id(), PUBLIC_INFOS_KEY).is_none() {
            return no(503, "no_directory", "This server cannot read the tenant directory (no $publicinfos key or server identity)");
        }
        let found = if is_invitation_id(id) { self.tenant.invitation(id)? } else { None };
        found.map_or_else(|| no(404, "invitation_not_found", "Invitation not found"), Ok)
    }
    /// `nonce_hash`: of a personal link, for what is in the invitation about this person.
    fn show_invitation(&self, id: &str, nonce_hash: Option<&str>) -> Result<PublicInvitation, No> {
        let i = self.find_invitation(id)?;
        let mine = nonce_hash.filter(|h| i.kind == LinkKind::Personal && i.nonce_hashes.iter().any(|n| n == h));
        Ok(PublicInvitation {
            tenant_id: self.tenant.id().into(),
            kind: if i.kind == LinkKind::Personal { "personal" } else { "open" }.into(),
            prefill: mine.and_then(|h| i.prefills.as_ref()?.get(h).cloned()),
            invitation_id: i.id,
            public_key: i.public_key,
            key_fingerprint: i.key_fingerprint,
            expires_at: i.expires_at,
            ended: i.ended,
            max_uses: i.max_uses,
            invitee: None,
        })
    }

    fn take_request(&self, s: Submission, limits: &JoinLimits) -> Result<Value, No> {
        let mut data = self.inbox.data();
        let now = now_ms();
        check_time(s.created_at)?;
        if !s.is_signed() {
            return no(400, "bad_signature", "Invalid device signature");
        }
        let i = self.find_invitation(&s.invitation_id)?;
        if i.ended {
            return no(410, "invitation_ended", "This invitation has been ended");
        }
        if i.expires_at <= now {
            return no(410, "invitation_expired", "This invitation has expired");
        }
        if i.server_signing_key.as_deref().is_some_and(|k| !same_key(k, self.signing_key())) {
            return no(409, "wrong_server", "This invitation belongs to another server");
        }
        data.expire(now);
        let device = fingerprint(&s.device_signing_public_key);
        match (&s.nonce_hash, i.kind) {
            (Some(h), LinkKind::Personal) if i.nonce_hashes.contains(h) => {
                if data.used_nonces.get(h).is_some_and(|by| *by != device) {
                    return no(409, "nonce_used", "This invitation link was already used");
                }
            }
            (_, LinkKind::Personal) => return no(403, "unknown_nonce", "This invitation link is not valid"),
            (Some(_), LinkKind::Open) => return no(400, "unexpected_nonce", "A shared invitation link carries no nonce"),
            (None, LinkKind::Open) => {}
        }
        let asked = data.devices.get(&i.id).map_or(&[][..], Vec::as_slice);
        if !asked.contains(&device) && i.max_uses.is_some_and(|max| asked.len() as u64 >= max) {
            return no(409, "invitation_used_up", "This invitation has been used up");
        }
        // A new request of a device takes the place of the one before.
        let same = data.pending.iter().filter(|(_, p)| p.device == device && p.invitation_id == i.id);
        let replaced: Vec<String> = same.map(|(id, _)| id.clone()).collect();
        if data.pending.len() - replaced.len() >= limits.per_tenant {
            return no(429, "tenant_quota", "Too many open join requests for this tenant");
        }
        if self.inbox.everywhere.load(Ordering::Relaxed).saturating_sub(replaced.len()) >= limits.on_this_server {
            return no(429, "server_quota", "Too many open join requests on this server");
        }

        let (id, expires_at) = (new_request_id(), now + LIFETIME);
        let mut values = json!({
            "form": REQUEST_FORM, "invitationId": i.id, "status": "pending", "receivedAt": now, "expiresAt": expires_at,
            "deviceKeyFingerprint": device, "deviceSigningPublicKey": s.device_signing_public_key, "createdAt": s.created_at,
            "sealedRequest": s.sealed_request, "signature": s.signature,
        });
        if let Some(h) = &s.nonce_hash {
            values["nonceHash"] = json!(h);
        }
        let values = values.as_object().cloned().unwrap_or_default();
        let new = NewDoc { id: Some(&id), assume_unique_id: true, key_id: Some(PUBLIC_INFOS_KEY), values, ..Default::default() };
        // The server is nobody in the tenant, so its rules cannot allow this.
        self.tenant.open_db(JOIN_REQUESTS_DB)?.without_precheck().create_doc(new)?;
        self.erase_requests(&replaced)?;
        replaced.iter().for_each(|old| data.decide(old, "replaced", now));
        if let Some(h) = s.nonce_hash {
            data.used_nonces.insert(h, device.clone());
        }
        let asked = data.devices.entry(i.id.clone()).or_default();
        if !asked.contains(&device) {
            asked.push(device.clone());
        }
        data.pending.insert(id.clone(), Waiting { device, invitation_id: i.id, expires_at });
        self.inbox.save(&mut data)?;
        Ok(json!({ "id": id, "expiresAt": expires_at, "replaced": replaced }))
    }
    /// For good: no device can bring them back.
    fn erase_requests(&self, ids: &[String]) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        self.keep_out(JOIN_REQUESTS_DB, ids)?;
        ids.iter().try_for_each(|id| self.erase(JOIN_REQUESTS_DB, id))
    }

    /// Whoever knows the id may ask. It is random, and the answer says nothing else.
    fn request_state(&self, id: &str) -> Result<Value, No> {
        // Decisions show once the server has looked at the documents.
        self.sweep_requests_if_due(30_000);
        let data = self.inbox.data();
        Ok(match data.pending.get(id) {
            Some(p) => json!({ "id": id, "status": "pending", "expiresAt": p.expires_at }),
            None => json!({ "id": id, "status": data.decisions.get(id).map_or("unknown", |d| &d.status) }),
        })
    }
    fn withdraw_request(&self, id: &str, body: &Value) -> Result<Value, No> {
        let device = asked_by(body, "withdraw", |at| withdrawal_bytes(self.tenant.id(), id, at))?;
        let mut data = self.inbox.data();
        let Some(p) = data.pending.get(id) else { return no(404, "not_found", "No open request with this id") };
        if p.device != fingerprint(device) {
            return no(403, "wrong_device", "This request belongs to another device");
        }
        self.erase_requests(&[id.to_string()])?;
        data.decide(id, "withdrawn", now_ms());
        self.inbox.save(&mut data)?;
        Ok(json!({ "id": id, "status": "withdrawn" }))
    }
    /// How many wait. Members may know that.
    fn count_requests(&self, body: &Value) -> Result<Value, No> {
        let device = asked_by(body, "summary", |at| summary_bytes(self.tenant.id(), at))?;
        if !self.tenant.is_trusted(device)? {
            return no(403, "not_member", "Not a member of this tenant");
        }
        let mut data = self.inbox.data();
        data.expire(now_ms());
        Ok(json!({ "pending": data.pending.len() }))
    }

    /// Erases what was decided, expired or deleted. Returns which ones.
    pub fn sweep_requests(&self) -> Result<Vec<String>> {
        if !self.tenant.directory()?.is_join_server(self.signing_key()) {
            return Ok(vec![]);
        }
        let mut data = self.inbox.data();
        let (db, now) = (self.tenant.open_db(JOIN_REQUESTS_DB)?, now_ms());
        let ids = db.store().doc_ids("", usize::MAX >> 1)?;
        let (mut out, mut decided) = (vec![], vec![]);
        for id in ids {
            let v = match db.get(&id).and_then(|d| d.to_json()) {
                Ok(v) => v,
                Err(e) => match e.downcast_ref() {
                    Some(Gone::Deleted(_)) => {
                        data.pending.remove(&id);
                        out.push(id);
                        continue;
                    }
                    Some(Gone::NotFound(_)) => Value::Null,
                    None => return Err(e.context(id)),
                },
            };
            let status = v["status"].as_str().unwrap_or(if v.is_null() { "" } else { "pending" });
            let expired = v["expiresAt"].as_f64().is_some_and(|t| t as i64 <= now);
            if status == "pending" && !expired {
                continue;
            }
            let outcome = match status {
                "accepted" | "rejected" | "withdrawn" => status,
                _ if expired => "expired",
                _ => "unknown",
            };
            decided.push((id.clone(), outcome.to_string()));
            out.push(id);
        }
        self.erase_requests(&out)?;
        decided.iter().for_each(|(id, outcome)| data.decide(id, outcome, now));
        data.expire(now);
        self.inbox.save(&mut data)?;
        Ok(out)
    }
    /// A failure must not hold up what the caller is there for.
    pub fn sweep_requests_now(&self) {
        if let Err(e) = self.sweep_requests() {
            log!(Warn, "join requests of {}: {e:#}", self.tenant.id());
        }
    }
    pub fn sweep_requests_if_due(&self, every_ms: i64) {
        if self.inbox.is_due(every_ms) {
            self.sweep_requests_now();
        }
    }
}

// ---- HTTP

/// The tenant, for people who are not in it yet.
async fn at<T: Serialize + Send + 'static>(
    app: Arc<Server>,
    tenant: String,
    f: impl FnOnce(&Host) -> Result<T, No> + Send + 'static,
) -> Result<Json<T>, No> {
    let done = blocking(move || -> R<Result<T, No>> {
        let id = tenant.to_lowercase();
        if validate::tenant_id(&id).is_err() || !app.hub.has(&id) {
            return Ok(no(404, "tenant_not_found", "Tenant not found on server"));
        }
        Ok(f(&*app.hub.host(&id).context("join requests")?))
    });
    done.await.unwrap_or_else(|f| Err(f.into())).map(Json)
}
impl From<Fail> for No {
    fn from(f: Fail) -> Self {
        let code = match f.0 {
            StatusCode::TOO_MANY_REQUESTS => "rate_limited",
            s if s.is_server_error() => "internal",
            _ => "bad_request",
        };
        Self(f.0, code, f.2)
    }
}

async fn invitation(
    State(app): S,
    Path((tenant, id)): Path<(String, String)>,
    Query(mut query): Query<HashMap<String, String>>,
) -> Result<Json<PublicInvitation>, No> {
    let hash = query.remove("nonceHash");
    at(app, tenant, move |h| h.show_invitation(&id, hash.as_deref())).await
}
async fn submit(State(app): S, Path(tenant): Path<String>, Extension(meter): Extension<Meter>, body: Body) -> Result<Response, No> {
    let s = read_submission(&app.open_json(body).await?, &tenant.to_lowercase())?;
    meter.spend(&app.limits.join, &meter.key(), "Too many join requests, please try again later")?;
    let limits = app.join_limits;
    let taken = at(app, tenant, move |h| h.take_request(s, &limits)).await?;
    Ok((StatusCode::CREATED, taken).into_response())
}
async fn state(State(app): S, Path((tenant, id)): Path<(String, String)>) -> Result<Json<Value>, No> {
    let random = id.strip_prefix("jr_").unwrap_or_default();
    let ok = (16..=64).contains(&random.len()) && random.bytes().all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b));
    if !ok {
        return no(400, "bad_request", "Invalid request id");
    }
    at(app, tenant, move |h| h.request_state(&id)).await
}
async fn withdraw(State(app): S, Path((tenant, id)): Path<(String, String)>, body: Body) -> Result<Json<Value>, No> {
    let body = app.open_json(body).await?;
    at(app, tenant, move |h| h.withdraw_request(&id, &body)).await
}
async fn summary(State(app): S, Path(tenant): Path<String>, body: Body) -> Result<Json<Value>, No> {
    let body = app.open_json(body).await?;
    at(app, tenant, move |h| h.count_requests(&body)).await
}

pub fn router() -> Router<Arc<Server>> {
    Router::new()
        .route("/{tenant}/invitations/{id}", get(invitation))
        .route("/{tenant}/join-requests", post(submit))
        .route("/{tenant}/join-requests/summary", post(summary))
        .route("/{tenant}/join-requests/{id}", get(state))
        .route("/{tenant}/join-requests/{id}/withdraw", post(withdraw))
}
