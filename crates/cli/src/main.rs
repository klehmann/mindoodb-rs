//! Test and benchmark client of the spike.
//!   mdb pull|push|verify|create|edit|files <fixture.json> <store.db> [arg] ; MDB_SERVER overrides the URL
use anyhow::{bail, ensure, Context, Result};
use mindoodb_core::crypto::{unb64, unlock_key};
use mindoodb_core::edit::{DocumentUpdate, Path};
use mindoodb_core::keys::{KeyBag, WrappingKey, DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::tenant::Kind;
use mindoodb_core::trust::DIRECTORY_DB;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{doc::Document, HttpClient, Identity, KeyRing, Store, Tenant};
use serde_json::{json, Value};
use std::time::Instant;

fn peak_rss_mb() -> f64 {
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
    let unit = if cfg!(target_os = "macos") { 1.0 } else { 1024.0 };
    u.ru_maxrss as f64 * unit / 1048576.0
}

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 {
        bail!("usage: mdb pull|push|verify|create|edit|files <fixture.json> <store.db> [arg]");
    }
    let fix: Value = serde_json::from_slice(&std::fs::read(&a[2]).context("fixture")?)?;
    let s = |k: &str| fix[k].as_str().unwrap_or_default().to_string();
    // The signing key goes through the password path of real identity files.
    let signing = unlock_key(&serde_json::from_value(fix["encryptedSigningKey"].clone())?, &s("password"), "signing")?;
    ensure!(signing == unb64(&s("signingPrivateKeyPkcs8"))?, "PBKDF2 unlock differs from TypeScript");
    let who = Identity::from_pkcs8(&s("username"), &s("signingPublicKeyPem"), &signing, &unb64(&s("encryptionPrivateKeyPkcs8"))?)?;
    let mut keys = KeyRing::default();
    keys.add("default", unb64(&s("defaultKey"))?);
    let mut store = Store::open(&a[3])?;
    let server = std::env::var("MDB_SERVER").unwrap_or_else(|_| s("serverUrl"));
    let n = || a.get(4).and_then(|v| v.parse::<usize>().ok()).unwrap_or(1);
    let t = Instant::now();
    let mut out = match a[1].as_str() {
        "pull" => json!(HttpClient::login(&server, &s("tenantId"), &s("dbId"), &who)?.pull(&mut store, &who)?),
        "push" => {
            json!(HttpClient::login(&server, &s("tenantId"), &s("dbId"), &who)?.push(&mut store)?)
        }
        "create" => {
            let mut ids = vec![];
            for i in 0..n() {
                let (mut d, first) = Document::create(&keys, &who, &[("title", json!(format!("Aus Rust {i}"))), ("n", json!(i))])?;
                let second = d.change(&keys, &who, &[("title", json!(format!("Aus Rust {i} – geändert ✓"))), ("done", json!(true))])?;
                store.put(&[first, second])?;
                if i == 0 {
                    // Every kind of value, as the TypeScript client writes them.
                    let update: DocumentUpdate = serde_json::from_str(include_str!("../../../interop/kinds.json"))?;
                    store.put(&[d.update(&keys, &who, update)?])?;
                }
                ids.push(d.id);
            }
            json!({ "ids": ids })
        }
        "edit" => {
            let id = &a[4];
            let mut d = Document::load(&store, &keys, id, None)?;
            store.put(&[d.change(&keys, &who, &[("editedBy", json!("rust"))])?])?;
            json!({ "id": id })
        }
        "verify" => {
            for want in fix["samples"].as_array().into_iter().flatten() {
                let id = want["id"].as_str().unwrap_or_default();
                let got = Document::load(&store, &keys, id, None)?.to_json()?;
                ensure!(sorted(&got) == sorted(&want["data"]), "document {id} differs:\n{got}\n{}", want["data"]);
            }
            if let Some(id) = fix["kinds"]["id"].as_str() {
                let (d, want) = (Document::load(&store, &keys, id, None)?, &fix["kinds"]);
                for (field, v) in want["data"].as_object().into_iter().flatten() {
                    let got = d.get(field.as_str())?.unwrap_or_default();
                    ensure!(sorted(&got) == sorted(v), "{field} differs: {got} {v}");
                }
                for (field, v) in want["types"].as_object().into_iter().flatten() {
                    let path: Vec<Value> = field.split('.').map(|s| s.parse::<usize>().map_or_else(|_| json!(s), |i| json!(i))).collect();
                    let got = json!(d.field_type(serde_json::from_value::<Path>(json!(path))?)?);
                    ensure!(got == *v, "the type of {field} differs: {got} {v}");
                }
                let got = json!(d.spans("kRich")?);
                ensure!(got == want["spans"], "rich text differs:\n{got}\n{}", want["spans"]);
            }
            let (mut docs, mut after) = (0, String::new());
            loop {
                let ids = store.doc_ids(&after, 500)?;
                let Some(last) = ids.last() else { break };
                after.clone_from(last);
                for id in &ids {
                    let d = Document::load(&store, &keys, id, None)?;
                    ensure!(d.to_json()?["title"].is_string(), "document {id} has no title");
                    docs += 1;
                }
            }
            let (mut witnessed, mut cursor) = (0, None);
            loop {
                let (page, next) = store.scan(cursor.as_ref(), 1000)?;
                if page.is_empty() {
                    break;
                }
                for m in &page {
                    witnessed += m.verify_witness(&s("dbId")) as usize;
                }
                cursor = next;
            }
            json!({ "samplesEqual": fix["samples"].as_array().map(Vec::len), "docs": docs, "entries": store.count()?, "validWitnessReceipts": witnessed })
        }
        "files" => files(&fix, &server, &a[3])?,
        x => bail!("unknown command {x}"),
    };
    out["seconds"] = json!((t.elapsed().as_secs_f64() * 100.0).round() / 100.0);
    out["peakRssMb"] = json!((peak_rss_mb() * 10.0).round() / 10.0);
    println!("{out}");
    Ok(())
}

/// Reads all files, as a member of the tenant who trusts nobody but the directory,
/// continues one and adds one. The content of a file follows from its size.
fn files(fix: &Value, server: &str, path: &str) -> Result<Value> {
    let s = |k: &str| fix[k].as_str().unwrap_or_default();
    let user: PrivateUserId = serde_json::from_value(fix["identity"].clone())?;
    let who = user.unlock(s("password"))?;
    let mut keys = KeyBag::new(WrappingKey::derive(&user.user_encryption_key_pair.private_key, s("password"))?);
    keys.set(s("tenantId"), DEFAULT_KEY, unb64(s("defaultKey"))?, None)?;
    keys.set(s("tenantId"), PUBLIC_INFOS_KEY, unb64(s("publicInfosKey"))?, None)?;
    let tenant = Tenant::open(s("tenantId"), s("adminSigningPem"), &user, s("password"), keys, Some(format!("{path}.tenant").into()))?;
    let login = |db: &str| HttpClient::login(server, s("tenantId"), db, &who);
    login(DIRECTORY_DB)?.pull(&mut tenant.store(DIRECTORY_DB, Kind::Docs)?.lock().unwrap(), &who)?;
    let (docs, chunks) = (tenant.store(s("dbId"), Kind::Docs)?, tenant.store(s("dbId"), Kind::Attachments)?);
    login(s("dbId"))?.pull(&mut docs.lock().unwrap(), &who)?;
    let pulled = login(s("dbId"))?.of(Kind::Attachments).pull(&mut chunks.lock().unwrap(), &who)?;
    let pattern = |from: u64, to: u64| (from..to).map(|i| (i * 7 % 251) as u8).collect::<Vec<_>>();
    let db = tenant.open_db(s("dbId"))?;
    let (mut read, mut continued) = (0, false);
    for id in db.doc_ids(&[])? {
        let mut doc = db.get(&id)?;
        for f in doc.attachments()? {
            ensure!(db.read_attachment(&doc, &f.attachment_id)? == pattern(0, f.size), "a file of {id} differs");
            ensure!(db.read_attachment_range(&doc, &f.attachment_id, f.size - 1000, f.size - 1)? == pattern(f.size - 1000, f.size - 1));
            read += 1;
            if !continued && doc.get("title")? == Some(json!("Datei aus TypeScript")) {
                db.edit(&mut doc, |d| d.append_to_attachment(&f.attachment_id, &pattern(f.size, f.size + 300_000)[..]))?;
                continued = true;
            }
        }
    }
    let mut doc = db.create(None, &[("title", json!("Datei aus Rust"))])?;
    db.edit(&mut doc, |d| d.add_attachment("probe.bin", "application/octet-stream", &pattern(0, 600_000)[..]).map(|_| ()))?;
    let sent = login(s("dbId"))?.of(Kind::Attachments).push(&mut chunks.lock().unwrap())?;
    ensure!(sent.rejected == 0 && login(s("dbId"))?.push(&mut docs.lock().unwrap())?.rejected == 0, "the server refused something");
    Ok(json!({ "filesRead": read, "continued": continued, "chunksPulled": pulled.transferred, "chunksPushed": sent.transferred }))
}

/// Key order does not matter for the comparison.
fn sorted(v: &Value) -> Value {
    match v {
        Value::Object(m) => {
            let mut k: Vec<_> = m.iter().collect();
            k.sort_by_key(|(k, _)| k.as_str());
            Value::Object(k.into_iter().map(|(k, v)| (k.clone(), sorted(v))).collect())
        }
        Value::Array(a) => a.iter().map(sorted).collect(),
        v => v.clone(),
    }
}
