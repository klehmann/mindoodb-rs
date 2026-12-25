//! Client side of sync-v5 over HTTP: login, scan, pull, push.
use crate::crypto::{aes_open, b64, challenge_bytes, unb64, Identity};
use crate::entry::{Entry, EntryMeta};
use crate::framing::{put_chunk, put_json, Reader, GET_FORMAT, PUT_FORMAT};
use crate::store::{Cursor, Store};
use crate::tenant::Kind;
use crate::transport::Transport;
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::collections::HashMap;

const PAGE: usize = 1000;
const BATCH: usize = 250;
/// Attachment chunks are large: a batch ends here even with fewer entries.
const BATCH_BYTES: i64 = 4 * 1024 * 1024;

pub struct HttpClient {
    http: Transport,
    base: String,
    tenant: String,
    db: String,
    kind: Kind,
    token: String,
}

#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct SyncStats {
    pub scanned: usize,
    pub transferred: usize,
    pub payload_bytes: usize,
    pub rejected: usize,
}

impl HttpClient {
    /// Challenge/response login with the device key.
    pub fn login(server: &str, tenant: &str, db: &str, who: &Identity) -> Result<Self> {
        let base = format!("{}/{tenant}", server.trim_end_matches('/'));
        let mut c = Self { http: Transport::default(), base, tenant: tenant.into(), db: db.into(), kind: Kind::Docs, token: String::new() };
        let r = c.post("auth/challenge", &json!({ "username": who.username, "signingPublicKey": who.signing_public_pem }))?;
        let challenge = r["challenge"].as_str().ok_or_else(|| anyhow!("no challenge"))?;
        let signature = b64(&who.sign(&challenge_bytes(challenge)?));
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
            bail!("{path}: HTTP {status}: {}", String::from_utf8_lossy(&bytes[..bytes.len().min(500)]));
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

    pub fn head(&self) -> Result<Value> {
        Ok(self.sync("getStoreHead", json!({}))?["head"].take())
    }

    /// Fetches payloads only and joins them with the metadata from the scan.
    fn fetch(&self, metas: Vec<EntryMeta>, who: &Identity) -> Result<Vec<Entry>> {
        let ids: Vec<&str> = metas.iter().map(|m| m.id.as_str()).collect();
        let body = json!({ "tenantId": self.tenant, "dbId": self.db, "ids": ids, "payloadOnly": true });
        let raw = self.send(&format!("sync/{}/getEntriesBinary", self.kind.name()), "application/json", &serde_json::to_vec(&body)?)?;
        let mut r = Reader(&raw);
        let header: Value = serde_json::from_slice(r.require()?)?;
        if header["format"] != GET_FORMAT {
            bail!("unsupported entry format {}", header["format"]);
        }
        let key = who.rsa_unwrap(&unb64(header["wrappedSessionKey"].as_str().unwrap_or_default())?)?;
        let mut by_id: HashMap<String, EntryMeta> = metas.into_iter().map(|m| (m.id.clone(), m)).collect();
        let mut out = Vec::with_capacity(by_id.len());
        while let Some(meta) = r.next_chunk()? {
            let frame: Value = serde_json::from_slice(meta)?;
            let payload = r.require()?;
            let id = frame["id"].as_str().unwrap_or_default();
            let meta = by_id.remove(id).ok_or_else(|| anyhow!("server sent an entry nobody asked for: {id}"))?;
            let data = aes_open(&key, &unb64(frame["iv"].as_str().unwrap_or_default())?, payload)?;
            out.push(Entry { meta, data });
        }
        Ok(out)
    }

    /// Pulls everything new. The cursor is saved after each stored page, so an
    /// interrupted pull continues where it stopped.
    pub fn pull(&self, store: &mut Store, who: &Identity) -> Result<SyncStats> {
        if store.is_draft() {
            return Err(crate::draft::DraftNotAllowed("Syncing").into());
        }
        let head = self.head()?;
        let epoch = head["epoch"].as_str().unwrap_or_default().to_string();
        let state = format!("pull:{}:{}", self.base, self.db);
        let mut cursor: Option<Cursor> = store
            .meta(&state)?
            .and_then(|s| serde_json::from_str::<(String, Cursor)>(&s).ok())
            .filter(|(e, _)| *e == epoch)
            .map(|(_, c)| c);
        let mut stats = SyncStats::default();
        if cursor.as_ref().is_some_and(|c| Some(c.receipt_order) == head["maxReceiptOrder"].as_i64()) {
            return Ok(stats);
        }
        loop {
            let mut page = self.sync("scanEntriesSince", json!({ "cursor": cursor, "limit": PAGE }))?;
            if page["epoch"].as_str().is_some_and(|e| e != epoch) {
                bail!("server store was replaced during the pull; start again");
            }
            let metas: Vec<EntryMeta> = serde_json::from_value(page["entries"].take())?;
            let next: Option<Cursor> = serde_json::from_value(page["nextCursor"].take())?;
            let more = page["hasMore"] == true && !metas.is_empty();
            drop(page);
            stats.scanned += metas.len();
            let ids: Vec<String> = metas.iter().map(|m| m.id.clone()).collect();
            let have = store.present(&ids)?;
            let mut todo: Vec<EntryMeta> = metas.into_iter().filter(|m| !have.contains(&m.id)).collect();
            while !todo.is_empty() {
                let rest = todo.split_off(batch(&todo));
                let asked = todo.len();
                let entries = self.fetch(std::mem::replace(&mut todo, rest), who)?;
                if entries.len() != asked {
                    bail!("server left out {} entries", asked - entries.len());
                }
                for e in &entries {
                    e.verify()?;
                    stats.payload_bytes += e.data.len();
                }
                stats.transferred += store.put(&entries)?;
            }
            if let Some(c) = &next {
                store.set_meta(&state, &serde_json::to_string(&(&epoch, c))?)?;
            }
            cursor = next;
            if !more {
                return Ok(stats);
            }
        }
    }

    /// Pushes local entries the server does not have, and keeps its receipts.
    pub fn push(&self, store: &mut Store) -> Result<SyncStats> {
        if store.is_draft() {
            return Err(crate::draft::DraftNotAllowed("Syncing").into());
        }
        let mut stats = SyncStats::default();
        // A receipt puts an entry at the end of the scan again. Without this limit
        // the first push would never end.
        let end = store.max_order();
        let mut cursor: Option<Cursor> = None;
        loop {
            let (mut metas, next) = store.scan(cursor.as_ref(), BATCH)?;
            metas.retain(|m| m.receipt_order.is_none_or(|o| o <= end));
            if metas.is_empty() {
                return Ok(stats);
            }
            stats.scanned += metas.len();
            let ids: Vec<&str> = metas.iter().map(|m| m.id.as_str()).collect();
            let r = self.sync("hasEntries", json!({ "ids": ids }))?;
            let have: Vec<&str> = r["ids"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            metas.retain(|m| !have.contains(&m.id.as_str()));
            let mut rest = &metas[..];
            while !rest.is_empty() {
                let (now, later) = rest.split_at(batch(rest));
                rest = later;
                let todo: Vec<String> = now.iter().map(|m| m.id.clone()).collect();
                let mut body = Vec::new();
                put_json(&mut body, &json!({ "format": PUT_FORMAT, "tenantId": self.tenant, "dbId": self.db }))?;
                store.for_each(&todo, |mut e| {
                    e.meta.receipt_order = None;
                    put_json(&mut body, &e.meta)?;
                    put_chunk(&mut body, &e.data);
                    stats.payload_bytes += e.data.len();
                    Ok(())
                })?;
                let path = format!("sync/{}/putEntriesBinary", self.kind.name());
                let mut ack: Value = serde_json::from_slice(&self.send(&path, "application/octet-stream", &body)?)?;
                let rejected = ack["rejected"].as_array().map_or(0, Vec::len);
                stats.rejected += rejected;
                stats.transferred += todo.len() - rejected;
                let receipts: Vec<EntryMeta> = serde_json::from_value(ack["receipts"].take())?;
                // Only for what was sent, and only genuine ones.
                let good = |m: &&EntryMeta| todo.contains(&m.id) && m.verify_witness(&self.db);
                store.apply_receipts(&receipts.iter().filter(good).cloned().collect::<Vec<_>>())?;
            }
            cursor = next;
        }
    }
}

/// How many of the next entries go into one request.
fn batch(metas: &[EntryMeta]) -> usize {
    let mut bytes = 0;
    let fit = metas.iter().take(BATCH).take_while(|m| {
        let first = bytes == 0;
        bytes += m.encrypted_size.max(1);
        first || bytes <= BATCH_BYTES
    });
    fit.count()
}
