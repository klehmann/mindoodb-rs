//! Client side of sync-v5 over HTTP: login, scan, pull, push.
use crate::bloom::BloomSummary;
use crate::crypto::{aes_open, b64, challenge_bytes, unb64, Identity};
use crate::entry::{Entry, EntryMeta};
use crate::framing::{put_chunk, put_json, Reader, GET_FORMAT, PUT_FORMAT};
use crate::store::{Cursor, Store};
use crate::tenant::Kind;
use crate::transfer::{self, AccessDenied, Ack, Head, Options, Outcome, Peer, Scan};
use crate::transport::Transport;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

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
        Self::login_as(server, tenant, db, who, &who.username)
    }
    /// For a delegated administrator, who has no grant and so no name there.
    pub fn login_as_admin(server: &str, tenant: &str, db: &str, who: &Identity) -> Result<Self> {
        Self::login_as(server, tenant, db, who, &crate::login::admin_key_user(&who.signing_public_pem))
    }
    fn login_as(server: &str, tenant: &str, db: &str, who: &Identity, username: &str) -> Result<Self> {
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
    /// The same login for the other store of the database.
    pub fn of(self, kind: Kind) -> Self {
        Self { kind, ..self }
    }

    fn send(&self, path: &str, content_type: &str, body: &[u8]) -> Result<Vec<u8>> {
        let auth = (!self.token.is_empty()).then(|| format!("Bearer {}", self.token));
        let (status, bytes) =
            self.http.post(&format!("{}/{path}", self.base), content_type, auth.as_deref(), body).with_context(|| path.to_string())?;
        if !(200..300).contains(&status) {
            let why = format!("{path}: HTTP {status}: {}", String::from_utf8_lossy(&bytes[..bytes.len().min(500)]));
            let is_denied = serde_json::from_slice::<Value>(&bytes).is_ok_and(|v| v["type"] == "ACCESS_DENIED");
            if is_denied {
                return Err(AccessDenied(why).into());
            }
            bail!(why);
        }
        Ok(bytes)
    }
    fn post(&self, path: &str, body: &Value) -> Result<Value> {
        Ok(serde_json::from_slice(&self.send(path, "application/json", &serde_json::to_vec(body)?)?)?)
    }
    fn sync(&self, op: &str, mut body: Value) -> Result<Value> {
        body["tenantId"] = json!(self.tenant);
        body["dbId"] = json!(self.db);
        self.post(&format!("sync/{}/{op}", self.kind.name()), &body)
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
