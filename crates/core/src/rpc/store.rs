//! Two devices that sync with each other: one answers for its stores, the other uses them as
//! a `Peer`. What a server checks nobody checks here, so say in `Listening::authorize` who
//! may connect. Entries are encrypted, and whoever gets some judges them like all others.
use super::{line_to, mark_bytes, plain, Call, Endpoint, Line, Locator, Refused, Scope};
use crate::bloom::BloomSummary;
use crate::crypto::{b64, unb64};
use crate::dense;
use crate::entry::{Entry, EntryMeta};
use crate::lock::Mutex;
use crate::store::{Cursor, ScanFilter, Store};
use crate::tenant::Kind;
use crate::transfer::{Ack, Head, Peer, Scan};
use anyhow::{bail, ensure, Context, Result};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;

/// What may be asked of a store. Nothing that deletes.
pub const STORE_METHODS: [&str; 15] = [
    "getIdBloomSummary",
    "getStoreHead",
    "scanEntriesSince",
    "hasEntries",
    "findNewEntries",
    "findNewEntriesForDoc",
    "findEntries",
    "getEntries",
    "getEntryMetadata",
    "getAllIds",
    "putEntries",
    "applyWitnessReceipts",
    "resolveDependencies",
    "planDocumentMaterialization",
    "planDocumentMaterializationBatch",
];
const PAGE: usize = 1000;

fn entry_json(e: &Entry) -> Result<Value> {
    let mut v = serde_json::to_value(&e.meta)?;
    v["encryptedData"] = json!(b64(&e.data));
    mark_bytes(&mut v);
    Ok(v)
}
fn read_entry(mut v: Value) -> Result<Entry> {
    plain(&mut v);
    let data = v.as_object_mut().and_then(|o| o.remove("encryptedData")).context("an entry without content")?;
    Ok(Entry { data: unb64(data.as_str().unwrap_or_default())?, meta: serde_json::from_value(v)? })
}
fn metas_json(metas: &[EntryMeta]) -> Result<Value> {
    let mut v = serde_json::to_value(metas)?;
    v.as_array_mut().into_iter().flatten().for_each(mark_bytes);
    Ok(v)
}
fn read<T: DeserializeOwned>(mut v: Value) -> Result<T> {
    plain(&mut v);
    Ok(serde_json::from_value(v)?)
}

/// Answers a call for a store of the database `db`. `to` is where entries go that the other
/// side sends, for example `WithoutPurged`; `methods` what it may ask, from `STORE_METHODS`.
pub fn answer_for_store(call: &Call, db: &str, store: &Mutex<Store>, to: &dyn Peer, methods: &[&str]) -> Result<Value> {
    let name = call.method.strip_prefix("store.").unwrap_or(call.method);
    ensure!(STORE_METHODS.contains(&name) && methods.contains(&name), "Iroh store method {} is not allowed", call.method);
    let arg = |i: usize| call.args.get(i).cloned().unwrap_or_default();
    let ids = |i: usize| read::<Option<Vec<String>>>(arg(i)).map(Option::unwrap_or_default);
    let text = |i: usize| call.args.get(i).and_then(Value::as_str).unwrap_or_default();
    // A draft is nobody else's business; `head` refuses it.
    store.head()?;
    let new = |f: ScanFilter, known: Vec<String>| {
        let known: HashSet<String> = known.into_iter().collect();
        let (mut out, mut cursor) = (vec![], None);
        loop {
            let page = store.lock().unwrap().scan_filtered(cursor.as_ref(), PAGE, &f)?;
            out.extend(page.entries.into_iter().filter(|m| !known.contains(&m.id)));
            cursor = page.next;
            if !page.more {
                return metas_json(&out);
            }
        }
    };
    let plan = |id: &str| {
        let p = store.lock().unwrap().plan(id)?;
        Ok::<_, anyhow::Error>(json!({ "docId": id, "snapshotEntryId": p.snapshot, "entryIdsToApply": p.apply }))
    };
    Ok(match name {
        "getIdBloomSummary" => serde_json::to_value(store.bloom()?)?,
        "getStoreHead" => serde_json::to_value(store.head()?)?,
        "scanEntriesSince" => {
            let (cursor, f) = (read::<Option<Cursor>>(arg(0))?, arg(2));
            let filter = ScanFilter {
                doc_id: f["docId"].as_str().map(String::from),
                entry_types: read::<Option<_>>(f["entryTypes"].clone())?.unwrap_or_default(),
                created_from: f["creationDateFrom"].as_i64(),
                created_until: f["creationDateUntil"].as_i64(),
            };
            let limit = arg(1).as_u64().map_or(PAGE, |n| (n as usize).clamp(1, PAGE));
            let s = store.lock().unwrap();
            let p = s.scan_filtered(cursor.as_ref(), limit, &filter)?;
            json!({ "entries": metas_json(&p.entries)?, "nextCursor": p.next, "hasMore": p.more, "epoch": s.epoch })
        }
        "hasEntries" => {
            let asked = ids(0)?;
            let here = store.has(&asked)?;
            json!(asked.into_iter().filter(|id| here.contains(id)).collect::<Vec<_>>())
        }
        "findNewEntries" => new(ScanFilter::default(), ids(0)?)?,
        "findNewEntriesForDoc" => new(ScanFilter { doc_id: Some(text(1).into()), ..Default::default() }, ids(0)?)?,
        "findEntries" => {
            let (from, until) = (arg(1).as_i64(), arg(2).as_i64());
            new(ScanFilter { entry_types: vec![text(0).into()], created_from: from, created_until: until, ..Default::default() }, vec![])?
        }
        "getEntries" => {
            let found = store.by_id(&ids(0)?)?;
            Value::Array(found.iter().map(entry_json).collect::<Result<_>>()?)
        }
        "getEntryMetadata" => match store.lock().unwrap().get_meta(text(0))? {
            Some(m) => metas_json(&[m])?[0].take(),
            None => Value::Null,
        },
        "getAllIds" => json!(store.lock().unwrap().all_ids()?),
        "putEntries" => {
            let Value::Array(all) = arg(0) else { bail!("putEntries needs entries") };
            let ack = to.put(all.into_iter().map(read_entry).collect::<Result<_>>()?)?;
            json!({ "receipts": metas_json(&ack.receipts)?, "rejected": ack.rejected })
        }
        "applyWitnessReceipts" => {
            let mut all: Vec<EntryMeta> = read(arg(0))?;
            // Whether the witness counts is judged when a document is read.
            all.retain(|m| m.verify_witness(db));
            to.receipts(&all)?;
            Value::Null
        }
        "resolveDependencies" => {
            let o = arg(1);
            let depth = o["maxDepth"].as_u64().map(|d| d as usize);
            json!(store.lock().unwrap().resolve(text(0), o["stopAtEntryType"].as_str(), depth)?)
        }
        "planDocumentMaterialization" => plan(text(0))?,
        _ => json!({ "plans": ids(0)?.iter().map(|id| plan(id)).collect::<Result<Vec<_>>>()? }),
    })
}

/// A store of a database on another device.
pub struct PeerStore {
    line: Arc<Line>,
    name: String,
    scope: Scope,
    kind: Kind,
}
impl PeerStore {
    pub fn new(endpoint: Arc<dyn Endpoint>, ticket: &str, tenant: &str, db: &str, kind: Kind) -> Self {
        Self::over(Arc::new(Line::new(endpoint, ticket)), ticket, tenant, db, kind)
    }
    /// With the endpoint of this program.
    pub fn connect(address: &str, tenant: &str, db: &str, kind: Kind) -> Result<Self> {
        Ok(Self::over(line_to(address)?, address, tenant, db, kind))
    }
    /// Over a connection that several of them share.
    pub fn on(line: &Arc<Line>, tenant: &str, db: &str, kind: Kind) -> Self {
        Self::over(line.clone(), line.address(), tenant, db, kind)
    }
    fn over(line: Arc<Line>, address: &str, tenant: &str, db: &str, kind: Kind) -> Self {
        // A device has many tickets in the course of time, but one key.
        let peer = Locator::id_of(address).unwrap_or_else(|| address.into());
        let scope = Scope { tenant_id: Some(tenant.into()), db_id: Some(db.into()), store_kind: Some(kind.name().into()) };
        Self { line, name: format!("iroh:{peer}:{db}:{}", kind.name()), scope, kind }
    }
    pub fn call(&self, op: &str, args: Value) -> Result<Value> {
        self.line.call(&format!("store.{op}"), args, &self.scope)
    }
    fn fetch(&self, ids: &[String]) -> Result<Vec<Entry>> {
        match self.call("getEntries", json!([ids])) {
            Ok(Value::Array(all)) => all.into_iter().map(read_entry).collect(),
            Ok(_) => bail!("the other device sent no entries"),
            Err(e) if ids.len() > 1 && is_too_large(&e) => {
                let (a, b) = ids.split_at(ids.len() / 2);
                let mut all = self.fetch(a)?;
                all.extend(self.fetch(b)?);
                Ok(all)
            }
            Err(e) => Err(e),
        }
    }
    fn send(&self, entries: &[Entry], ack: &mut Ack) -> Result<()> {
        let all = entries.iter().map(entry_json).collect::<Result<Vec<_>>>()?;
        match self.call("putEntries", json!([all])) {
            Ok(v) => {
                // TypeScript says nothing.
                let a: Option<Ack> = read(v)?;
                let a = a.unwrap_or_default();
                ack.rejected.extend(a.rejected);
                Ok(())
            }
            Err(e) if entries.len() > 1 && is_too_large(&e) => {
                let (a, b) = entries.split_at(entries.len() / 2);
                self.send(a, ack)?;
                self.send(b, ack)
            }
            Err(e) => Err(e),
        }
    }
}
fn is_too_large(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Refused>().is_some_and(|r| r.status == Some(413))
}
impl Peer for PeerStore {
    fn identity(&self) -> Result<String> {
        Ok(self.name.clone())
    }
    fn holds(&self) -> Option<(String, Kind)> {
        Some((self.scope.db_id.clone()?, self.kind))
    }
    fn head(&self) -> Result<Head> {
        read(self.call("getStoreHead", json!([]))?)
    }
    fn scan(&self, cursor: Option<&Cursor>, limit: usize) -> Result<Scan> {
        read(self.call("scanEntriesSince", json!([cursor, limit]))?)
    }
    fn bloom(&self) -> Result<BloomSummary> {
        read(self.call("getIdBloomSummary", json!([]))?)
    }
    fn has(&self, ids: &[String]) -> Result<HashSet<String>> {
        read(self.call("hasEntries", json!([ids]))?)
    }
    fn get(&self, metas: &[EntryMeta]) -> Result<Vec<Entry>> {
        let mut asked: HashSet<&str> = metas.iter().map(|m| m.id.as_str()).collect();
        let found = self.fetch(&metas.iter().map(|m| m.id.clone()).collect::<Vec<_>>())?;
        for e in &found {
            ensure!(asked.remove(e.meta.id.as_str()), "the other device sent an entry nobody asked for: {}", e.meta.id);
        }
        ensure!(asked.is_empty(), "the other device left out {} entries", asked.len());
        Ok(found)
    }
    fn put(&self, entries: Vec<Entry>) -> Result<Ack> {
        let mut ack = Ack::default();
        self.send(&entries, &mut ack)?;
        Ok(ack)
    }
    fn needed(&self) -> Result<Vec<String>> {
        dense::ask(
            |kind| read(self.call("findEntries", json!([kind, null, null]))?),
            |docs| self.call("planDocumentMaterializationBatch", json!([docs])),
        )
    }
    fn by_id(&self, ids: &[String]) -> Result<Vec<Entry>> {
        self.fetch(ids)
    }
    fn receipts(&self, receipts: &[EntryMeta]) -> Result<()> {
        self.call("applyWitnessReceipts", json!([metas_json(receipts)?])).map(|_| ())
    }
}
