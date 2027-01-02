//! Tools for identity files and servers, and a client for tests and measurements.
//!   mdb init --name <server1/acme> --data-dir <directory> [--force] [--skip-admin]
//!   mdb identity info|change-password|export-public <file>
//!   mdb identity create --name <anna/acme> <file>
//!   mdb add-to-network --new-server <url> --servers <url,url> --identity <file>
//!   mdb pull|fetch|push|verify|create|edit|files <fixture.json> <store.db> [arg] ; MDB_SERVER overrides the URL
use anyhow::{bail, ensure, Context, Result};
use mindoodb_core::archive::{Archive, ExportOptions, ImportOptions, ManifestSignature};
use mindoodb_core::copy::OriginStatus;
use mindoodb_core::crypto::{b64, unb64, unlock_key};
use mindoodb_core::edit::{DocumentUpdate, Path};
use mindoodb_core::fetch_key::FetchKey;
use mindoodb_core::keys::{KeyBag, WrappingKey, DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::lock::Mutex;
use mindoodb_core::tenant::Kind;
use mindoodb_core::trust::DIRECTORY_DB;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{attribution::Attribution, doc::Document, doc::Snapshots, HttpClient, Identity, KeyRing, Store, Tenant};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Instant;

mod identity;
mod init;
mod network;

/// `--name value` for the names in `known`, and everything else.
fn arguments(args: &[String], known: &[&str]) -> Result<(BTreeMap<String, String>, Vec<String>)> {
    let (mut named, mut free, mut args) = (BTreeMap::new(), vec![], args.iter());
    while let Some(a) = args.next() {
        match a.strip_prefix("--") {
            Some(name) if known.contains(&name) => {
                named.insert(name.to_string(), args.next().with_context(|| format!("{a} needs a value"))?.clone());
            }
            Some(_) => bail!("unknown option {a}"),
            None => free.push(a.clone()),
        }
    }
    Ok((named, free))
}
/// Gets its arguments and a way to ask for passwords. Returns what to print.
type Tool = fn(&[String], &mut dyn FnMut(&str) -> Result<String>) -> Result<String>;

fn password(question: &str) -> Result<String> {
    Ok(rpassword::prompt_password(question)?)
}

fn peak_rss_mb() -> f64 {
    // SAFETY: it consists of numbers only, for which zero is a value.
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `u` is there for the whole call and has the type that is asked for.
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
    let unit = if cfg!(target_os = "macos") { 1.0 } else { 1024.0 };
    u.ru_maxrss as f64 * unit / 1048576.0
}

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().collect();
    let tool: Option<Tool> = match a.get(1).map(String::as_str) {
        Some("identity") => Some(identity::run),
        Some("init") => Some(init::run),
        Some("add-to-network") => Some(network::run),
        _ => None,
    };
    if let Some(run) = tool {
        println!("{}", run(&a[2..], &mut password)?);
        return Ok(());
    }
    if a.len() < 4 {
        bail!("usage: mdb pull|fetch|push|verify|create|edit|files <fixture.json> <store.db> [arg]");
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
        "pull" => json!(HttpClient::login(&server, &s("tenantId"), &s("dbId"), &who)?.pull(&Mutex::new(store))?),
        "fetch" => {
            // As `pull`, with a key that only reads.
            let key = FetchKey::of(&who, &s("tenantId"), 60_000, None)?;
            json!(HttpClient::connect_to_fetch(&server, &s("dbId"), &key)?.pull(&Mutex::new(store))?)
        }
        "push" => {
            json!(HttpClient::login(&server, &s("tenantId"), &s("dbId"), &who)?.push(&Mutex::new(store))?)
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
        "files" => files(&fix, &a[2], &server, &a[3])?,
        x => bail!("unknown command {x}"),
    };
    out["seconds"] = json!((t.elapsed().as_secs_f64() * 100.0).round() / 100.0);
    out["peakRssMb"] = json!((peak_rss_mb() * 10.0).round() / 10.0);
    println!("{out}");
    Ok(())
}

/// Reads all files, as a member of the tenant who trusts nobody but the directory,
/// continues one and adds one. The content of a file follows from its size. Then the
/// documents with a history like `interop/history.cjs` writes them.
fn files(fix: &Value, fixture: &str, server: &str, path: &str) -> Result<Value> {
    let s = |k: &str| fix[k].as_str().unwrap_or_default();
    let user: PrivateUserId = serde_json::from_value(fix["identity"].clone())?;
    let who = user.unlock(s("password"))?;
    let mut keys = KeyBag::new(WrappingKey::derive(&user.user_encryption_key_pair.private_key, s("password"))?);
    keys.set(s("tenantId"), DEFAULT_KEY, unb64(s("defaultKey"))?, None)?;
    keys.set(s("tenantId"), PUBLIC_INFOS_KEY, unb64(s("publicInfosKey"))?, None)?;
    let tenant = Tenant::open(s("tenantId"), s("adminSigningPem"), &user, s("password"), keys, Some(format!("{path}.tenant").into()))?;
    let login = |db: &str| HttpClient::login(server, s("tenantId"), db, &who);
    login(DIRECTORY_DB)?.pull(&*tenant.store(DIRECTORY_DB, Kind::Docs)?)?;
    let (docs, chunks) = (tenant.store(s("dbId"), Kind::Docs)?, tenant.store(s("dbId"), Kind::Attachments)?);
    login(s("dbId"))?.pull(&docs)?;
    let pulled = login(s("dbId"))?.of(Kind::Attachments).pull(&chunks)?;
    let pattern = |from: u64, to: u64| (from..to).map(|i| (i * 7 % 251) as u8).collect::<Vec<_>>();
    let db = tenant.open_db(s("dbId"))?.with_snapshots(Snapshots { min_changes: 2, cooldown_ms: 0 });
    let agent = Attribution { app: Some("probe".into()), ..Attribution::agent("webmcp") };
    let (mut histories, mut from_snapshots) = (0, 0);
    let (mut read, mut continued) = (0, false);
    for id in db.doc_ids(&[])? {
        let mut doc = db.get(&id)?;
        if doc.get("title")?.is_some_and(|t| t.as_str().is_some_and(|t| t.starts_with("Verlauf"))) {
            let states = db.history(&id)?.map(|r| r.and_then(|r| Ok((r.doc.get("n")?, r.attribution)))).collect::<Result<Vec<_>>>()?;
            let n = |n: i64| Some(json!(n));
            ensure!(
                states == [(n(0), Some(agent.clone())), (n(1), None), (n(2), None), (n(1), None)],
                "the history of {id} differs: {states:?}"
            );
            histories += 1;
            from_snapshots += doc.snapshot.is_some() as usize;
        }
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
    let file_doc = doc.id;
    let mut doc = db.attributed(&agent)?.create(None, &[("title", json!("Verlauf aus Rust")), ("n", json!(0))])?;
    db.change(&mut doc, &[("n", json!(1))])?;
    let good = db.history_page(&doc.id, 1, 1, false)?.events.remove(0).entry.id;
    db.change(&mut doc, &[("n", json!(2))])?;
    db.restore(&doc.id, &good)?;
    // An archive from the other side, and one for it, next to the fixture.
    let (theirs, ours) = (format!("{fixture}.ts.json"), format!("{fixture}.rust.json"));
    let mut archived = 0;
    if std::path::Path::new(&theirs).exists() {
        let packed: BTreeMap<String, String> = serde_json::from_slice(&std::fs::read(&theirs)?)?;
        let archive = Archive::read(packed.into_iter().map(|(k, v)| Ok((k, unb64(&v)?))).collect::<Result<_>>()?)?;
        ensure!(archive.signature == ManifestSignature::Verified, "the archive's signature is wrong");
        let copy = tenant.open_db("archive")?;
        let done = copy.import_archive(&archive, &ImportOptions::default())?;
        ensure!(done.refused == 0 && done.chunks > 0, "{done:?}");
        for d in &archive.documents {
            let (id, imported) = (&d.summary.doc_id, copy.get(&d.summary.doc_id)?);
            for f in imported.attachments()? {
                ensure!(copy.read_attachment(&imported, &f.attachment_id)? == pattern(0, f.size), "an archived file of {id} differs");
            }
            let all = copy.store().doc_metas(id)?;
            ensure!(all.len() == d.entries.len() && all.iter().all(|m| m.origin().is_some_and(|o| o.status == OriginStatus::Verified)));
            archived += 1;
        }
    }
    let packed = db.export_archive(&[&file_doc, &doc.id], &ExportOptions { note: Some("probe"), ..Default::default() })?;
    let packed: BTreeMap<&String, String> = packed.iter().map(|(k, v)| (k, b64(v))).collect();
    std::fs::write(&ours, serde_json::to_vec(&packed)?)?;
    let sent = login(s("dbId"))?.of(Kind::Attachments).push(&chunks)?;
    ensure!(sent.rejected.is_empty() && login(s("dbId"))?.push(&docs)?.rejected.is_empty(), "the server refused something");
    Ok(
        json!({ "filesRead": read, "histories": histories, "fromSnapshots": from_snapshots, "continued": continued, "archivesRead": archived, "chunksPulled": pulled.transferred, "chunksPushed": sent.transferred }),
    )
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
