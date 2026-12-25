//! Client side of sync-v5 over HTTP: login, scan, pull, push.
use crate::bloom::BloomSummary;
use crate::crypto::{aes_open, b64, challenge_bytes, unb64, Identity};
use crate::entry::{Entry, EntryMeta};
use crate::framing::{put_chunk, put_json, Reader, GET_FORMAT, PUT_FORMAT};
use crate::guest::GuestRefused;
use crate::store::{Cursor, Store};
use crate::tenant::Kind;
use crate::transfer::{self, AccessDenied, Ack, Head, Options, Outcome, Peer, Scan, SignInRefused};
use crate::transport::Transport;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

/// What a guest gets for signing in.
pub(crate) struct SignedIn {
    pub token: String,
    pub remembered_until: Option<i64>,
    /// The end of the admission.
    pub until: Option<i64>,
}

#[derive(Clone)]
pub struct HttpClient {
    http: Transport,
    base: String,
    tenant: String,
    db: String,
    kind: Kind,
    token: String,
    who: Identity,
}

impl HttpClient {
    /// Challenge/response login with the device key.
    pub fn login(server: &str, tenant: &str, db: &str, who: &Identity) -> Result<Self> {
        Self::login_as(server, tenant, db, who, Some(&who.username))
    }
    /// For a delegated administrator, who has no grant and so no name there.
    pub fn login_as_admin(server: &str, tenant: &str, db: &str, who: &Identity) -> Result<Self> {
        Self::login_as(server, tenant, db, who, Some(&crate::login::admin_key_user(&who.signing_public_pem)))
    }
    /// Without a name: the server knows whose key it is.
    pub fn login_with_key(server: &str, tenant: &str, db: &str, who: &Identity) -> Result<Self> {
        Self::login_as(server, tenant, db, who, None)
    }
    fn login_as(server: &str, tenant: &str, db: &str, who: &Identity, username: Option<&str>) -> Result<Self> {
        let base = format!("{}/{tenant}", server.trim_end_matches('/'));
        let (tenant, db, who) = (tenant.into(), db.into(), who.clone());
        let mut c = Self { http: Transport::default(), base, tenant, db, kind: Kind::Docs, token: String::new(), who };
        let r = c.post("auth/challenge", &json!({ "username": username, "signingPublicKey": c.who.signing_public_pem }))?;
        let challenge = r["challenge"].as_str().ok_or_else(|| anyhow!("no challenge"))?;
        let signature = b64(&c.who.sign(&challenge_bytes(challenge)?));
        let r = c.post("auth/authenticate", &json!({ "challenge": challenge, "signature": signature }))?;
        c.token = r["token"].as_str().ok_or_else(|| anyhow!("login failed: {r}"))?.into();
        Ok(c)
    }
    /// Guests have no name there. `more`: what goes with the signature.
    pub(crate) fn sign_in_as_guest(server: &str, tenant: &str, who: &Identity, more: impl FnOnce(&str) -> Value) -> Result<SignedIn> {
        let http = Transport::default();
        let post = |path: &str, body: &Value| {
            let url = format!("{}/{tenant}/auth/{path}", server.trim_end_matches('/'));
            let (status, answer) = http.post(&url, "application/json", None, body.to_string().as_bytes())?;
            let v: Value = serde_json::from_slice(&answer).unwrap_or_default();
            if !(200..300).contains(&status) {
                return Err(anyhow::Error::new(GuestRefused {
                    message: v["error"].as_str().map_or_else(|| format!("sign-in: HTTP {status}"), String::from),
                    locked: v["locked"] == true,
                    attempts_left: v["remainingPinAttempts"].as_u64().map(|n| n as u32),
                }));
            }
            Ok(v)
        };
        let r = post("challenge", &json!({ "signingPublicKey": who.signing_public_pem }))?;
        let challenge = r["challenge"].as_str().ok_or_else(|| anyhow!("no challenge"))?;
        let mut body = more(challenge);
        body["challenge"] = challenge.into();
        body["signature"] = b64(&who.sign(&challenge_bytes(challenge)?)).into();
        let r = post("authenticate", &body)?;
        let token = r["token"].as_str().ok_or_else(|| anyhow!("no token"))?.into();
        Ok(SignedIn { token, remembered_until: r["guestRememberedUntil"].as_i64(), until: r["guestAdmissionExpiresAt"].as_i64() })
    }
    pub(crate) fn with_token(server: &str, tenant: &str, db: &str, who: &Identity, token: &str) -> Self {
        let base = format!("{}/{tenant}", server.trim_end_matches('/'));
        let (tenant, db, who, token) = (tenant.into(), db.into(), who.clone(), token.into());
        Self { http: Transport::default(), base, tenant, db, kind: Kind::Docs, token, who }
    }
    /// The same login for the other store of the database.
    pub fn of(self, kind: Kind) -> Self {
        Self { kind, ..self }
    }

    pub fn db_id(&self) -> &str {
        &self.db
    }
    pub fn kind(&self) -> Kind {
        self.kind
    }

    fn send(&self, path: &str, content_type: &str, body: &[u8]) -> Result<Vec<u8>> {
        let auth = (!self.token.is_empty()).then(|| format!("Bearer {}", self.token));
        let (status, bytes) =
            self.http.post(&format!("{}/{path}", self.base), content_type, auth.as_deref(), body).with_context(|| path.to_string())?;
        check(path, status, &bytes)?;
        Ok(bytes)
    }
    pub(crate) fn post(&self, path: &str, body: &Value) -> Result<Value> {
        Ok(serde_json::from_slice(&self.send(path, "application/json", &serde_json::to_vec(body)?)?)?)
    }
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn open_stream(&self, path: &str, query: &[(&str, String)]) -> Result<ureq::BodyReader<'static>> {
        use std::io::Read;
        let (status, mut body) = self.http.stream(&format!("{}/{path}", self.base), query, &format!("Bearer {}", self.token))?;
        if status != 200 {
            let mut why = vec![];
            body.by_ref().take(4096).read_to_end(&mut why)?;
            check(path, status, &why)?;
            bail!("{path}: HTTP {status}");
        }
        Ok(body)
    }
    /// One operation of the protocol, with its fields.
    pub fn sync(&self, op: &str, mut body: Value) -> Result<Value> {
        body["tenantId"] = json!(self.tenant);
        body["dbId"] = json!(self.db);
        self.post(&format!("sync/{}/{op}", self.kind.name()), &body)
    }

    /// Everything but the entries with these ids.
    pub fn new_entries(&self, known: &[String]) -> Result<Vec<EntryMeta>> {
        Ok(serde_json::from_value(self.sync("findNewEntries", json!({ "haveIds": known }))?["entries"].take())?)
    }
    pub fn entries_of(&self, doc_id: &str, known: &[String]) -> Result<Vec<EntryMeta>> {
        Ok(serde_json::from_value(self.sync("findNewEntriesForDoc", json!({ "docId": doc_id, "haveIds": known }))?["entries"].take())?)
    }
    /// How a server uses the caller's guest tickets: wrong PINs, sign-ins and what was left.
    pub fn ticket_status(&self, ids: &[&str]) -> Result<Vec<Value>> {
        Ok(serde_json::from_value(self.post("guest-tickets/status", &json!({ "ticketIds": ids }))?["statuses"].take())?)
    }

    /// Brings everything new into `store`. Continues where the last pull stopped.
    pub fn pull(&self, store: &Mutex<Store>) -> Result<Outcome> {
        transfer::sync(self, store, store, &Options::default())
    }
    /// Sends what the server does not have, and keeps its receipts.
    pub fn push(&self, store: &Mutex<Store>) -> Result<Outcome> {
        transfer::sync(store, self, store, &Options::default())
    }
}

fn check(path: &str, status: u16, answer: &[u8]) -> Result<()> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    let why = format!("{path}: HTTP {status}: {}", String::from_utf8_lossy(&answer[..answer.len().min(500)]));
    let answer: Value = serde_json::from_slice(answer).unwrap_or_default();
    match answer["type"].as_str() {
        Some("ACCESS_DENIED") => Err(AccessDenied(why).into()),
        Some("USER_REVOKED" | "USER_NOT_FOUND") => Err(SignInRefused(why).into()),
        _ => bail!(why),
    }
}

impl Peer for HttpClient {
    fn identity(&self) -> Result<String> {
        Ok(format!("{}/{}/{}", self.base, self.db, self.kind.name()))
    }
    fn holds(&self) -> Option<(String, Kind)> {
        Some((self.db.clone(), self.kind))
    }
    fn head(&self) -> Result<Head> {
        Ok(serde_json::from_value(self.sync("getStoreHead", json!({}))?["head"].take())?)
    }
    fn scan(&self, cursor: Option<&Cursor>, limit: usize) -> Result<Scan> {
        Ok(serde_json::from_value(self.sync("scanEntriesSince", json!({ "cursor": cursor, "limit": limit }))?)?)
    }
    fn bloom(&self) -> Result<BloomSummary> {
        Ok(serde_json::from_value(self.sync("getIdBloomSummary", json!({}))?["summary"].take())?)
    }
    fn has(&self, ids: &[String]) -> Result<HashSet<String>> {
        Ok(serde_json::from_value(self.sync("hasEntries", json!({ "ids": ids }))?["ids"].take())?)
    }

    /// Fetches payloads only and joins them with the metadata from the scan.
    fn get(&self, metas: &[EntryMeta]) -> Result<Vec<Entry>> {
        let mut by_id: HashMap<&str, &EntryMeta> = metas.iter().map(|m| (m.id.as_str(), m)).collect();
        let ids: Vec<&str> = metas.iter().map(|m| m.id.as_str()).collect();
        let body = json!({ "tenantId": self.tenant, "dbId": self.db, "ids": ids, "payloadOnly": true });
        let raw = self.send(&format!("sync/{}/getEntriesBinary", self.kind.name()), "application/json", &serde_json::to_vec(&body)?)?;
        let mut r = Reader(&raw);
        let header: Value = serde_json::from_slice(r.require()?)?;
        if header["format"] != GET_FORMAT {
            bail!("unsupported entry format {}", header["format"]);
        }
        let key = self.who.rsa_unwrap(&unb64(header["wrappedSessionKey"].as_str().unwrap_or_default())?)?;
        let mut out = Vec::with_capacity(metas.len());
        while let Some(meta) = r.next_chunk()? {
            let frame: Value = serde_json::from_slice(meta)?;
            let payload = r.require()?;
            let id = frame["id"].as_str().unwrap_or_default();
            let meta = by_id.remove(id).ok_or_else(|| anyhow!("server sent an entry nobody asked for: {id}"))?;
            let data = aes_open(&key, &unb64(frame["iv"].as_str().unwrap_or_default())?, payload)?;
            out.push(Entry { meta: meta.clone(), data });
        }
        if !by_id.is_empty() {
            bail!("server left out {} entries", by_id.len());
        }
        Ok(out)
    }

    fn put(&self, entries: Vec<Entry>) -> Result<Ack> {
        let sent: HashSet<String> = entries.iter().map(|e| e.meta.id.clone()).collect();
        let mut body = Vec::with_capacity(entries.iter().map(|e| e.data.len() + 1024).sum());
        put_json(&mut body, &json!({ "format": PUT_FORMAT, "tenantId": self.tenant, "dbId": self.db }))?;
        for mut e in entries {
            e.meta.receipt_order = None;
            put_json(&mut body, &e.meta)?;
            put_chunk(&mut body, &e.data);
        }
        let path = format!("sync/{}/putEntriesBinary", self.kind.name());
        let mut ack: Ack = serde_json::from_slice(&self.send(&path, "application/octet-stream", &body)?)?;
        // Only for what was sent, and only genuine ones.
        ack.receipts.retain(|m| sent.contains(&m.id) && m.verify_witness(&self.db));
        ack.rejected.retain(|r| sent.contains(&r.id));
        Ok(ack)
    }
}
