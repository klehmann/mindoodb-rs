//! Trust decisions compared with the TypeScript implementation. The cases come
//! from interop/trust.cjs: a revoked user, a delegated admin whose window ended,
//! and forged entries, with access control on and off.
use mindoodb_core::crypto::{hex, random, unb64};
use mindoodb_core::trust::{Directory, Reason, Trust, HEAD};
use mindoodb_core::{doc::Document, KeyRing, Store};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Works on copies: opening a store writes to it.
fn check(dir: &Path) {
    let tmp = std::env::temp_dir().join(format!("mdbrs-trust-{}", hex(&random::<8>())));
    std::fs::create_dir_all(&tmp).unwrap();
    for f in ["directory.db", "main.db"] {
        std::fs::copy(dir.join(f), tmp.join(f)).unwrap();
    }
    let case: Value = serde_json::from_slice(&std::fs::read(dir.join("case.json")).unwrap()).unwrap();
    let s = |k: &str| case[k].as_str().unwrap();
    let mut keys = KeyRing::default();
    keys.add("default", unb64(s("defaultKey")).unwrap());
    keys.add("$publicinfos", unb64(s("publicInfosKey")).unwrap());
    let directory = Directory::load(&Store::open(tmp.join("directory.db")).unwrap(), None, &keys, s("adminSigningPem")).unwrap();
    assert_eq!(directory.is_enforced(), case["aclActive"] == true);
    // The ended admin's late registration of "dave".
    assert_eq!(directory.refused.len() as u64, case["directoryForged"].as_u64().unwrap());

    let mut compared = 0;
    for v in case["verdicts"].as_array().unwrap() {
        let pem = v["pem"].as_str().unwrap();
        let at = v["at"].as_i64().filter(|t| *t < (1 << 53) - 1).unwrap_or(HEAD);
        for (kind, got) in [
            ("granted", directory.is_granted_at(pem, at)),
            ("admin", directory.is_admin_at(pem, at)),
            ("witness", directory.is_witness_at(pem, at)),
        ] {
            if let Some(want) = v[kind].as_bool() {
                assert_eq!(got, want, "{} {} {kind}", v["key"], v["t"]);
                compared += 1;
            }
        }
    }
    assert!(compared > 100, "only {compared} verdicts");

    let store = Store::open(tmp.join("main.db")).unwrap();
    for (name, want) in case["docs"].as_object().unwrap() {
        let id = want["id"].as_str().unwrap();
        let got = Document::load(&store, &keys, id, Some(Trust { directory: &directory, db_id: "main" }));
        // TypeScript accepts a receipt without a signature and with it a time the
        // sender made up. Rust deliberately refuses that.
        if name.contains("Backdated") {
            assert!(got.is_err(), "{name}");
            continue;
        }
        let title = got.as_ref().map_or(Value::Null, |d| d.to_json().unwrap()["title"].clone());
        assert_eq!(title, want["title"], "{name}");
        if name == "ann" {
            assert_eq!(got.unwrap().refused.iter().map(|r| r.1).collect::<Vec<_>>(), [Reason::UntrustedAuthor]);
        }
    }
    std::fs::remove_dir_all(tmp).unwrap();
}

#[test]
fn decisions_match_typescript() {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/trust");
    for case in ["acl-on", "acl-off"] {
        check(&base.join(case));
    }
    if let Some(dir) = std::env::var_os("MDB_TRUST_DIR") {
        check(&PathBuf::from(dir));
    }
}
