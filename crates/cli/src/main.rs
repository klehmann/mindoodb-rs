//! Test and benchmark client of the spike.
//!   mdb pull|push|verify|create|edit <fixture.json> <store.db> [arg] ; MDB_SERVER overrides the URL
use anyhow::{bail, ensure, Context, Result};
use mindoodb_core::crypto::{unb64, unlock_private_key};
use mindoodb_core::{doc::Document, HttpClient, Identity, KeyRing, Store};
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
        bail!("usage: mdb pull|push|verify|create|edit <fixture.json> <store.db> [arg]");
    }
    let fix: Value = serde_json::from_slice(&std::fs::read(&a[2]).context("fixture")?)?;
    let s = |k: &str| fix[k].as_str().unwrap_or_default().to_string();
    // The signing key goes through the password path of real identity files.
    let signing = unlock_private_key(&serde_json::from_value(fix["encryptedSigningKey"].clone())?, &s("password"), "signing")?;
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
            json!(HttpClient::login(&server, &s("tenantId"), &s("dbId"), &who)?.push(&store)?)
        }
        "create" => {
            let mut ids = vec![];
            for i in 0..n() {
                let (mut d, first) = Document::create(&keys, &who, &[("title", json!(format!("Aus Rust {i}"))), ("n", json!(i))])?;
                let second = d.change(&keys, &who, &[("title", json!(format!("Aus Rust {i} – geändert ✓"))), ("done", json!(true))])?;
                store.put(&[first, second])?;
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
        x => bail!("unknown command {x}"),
    };
    out["seconds"] = json!((t.elapsed().as_secs_f64() * 100.0).round() / 100.0);
    out["peakRssMb"] = json!((peak_rss_mb() * 10.0).round() / 10.0);
    println!("{out}");
    Ok(())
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
