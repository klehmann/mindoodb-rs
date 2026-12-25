//! The key of a person under different orders of events: `UserKeyOrderMatrix*.test.ts`.
mod common;
#[path = "common/crew.rs"]
mod crew;
#[path = "common/readers.rs"]
mod readers;
use common::*;
use crew::*;
use mindoodb_core::db::NewDoc;
use mindoodb_core::person::State;
use mindoodb_core::{now_ms, Tenant};
use readers::*;
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug)]
struct Case {
    origin: &'static str,
    cutoff: &'static str,
    extra: &'static str,
    time: &'static str,
}
fn witness(f: &Fixture, at: impl Fn(&mindoodb_core::EntryMeta) -> i64 + Copy) {
    for t in &f.all {
        for db in ["directory", UD] {
            stamp_by(t, db, at);
        }
    }
}
fn step(f: &Fixture, c: Case) {
    f.sync_all();
    // A server stamps right away, with the entry's own time.
    if c.time == "witnessed" {
        witness(f, |m| m.created_at);
    }
}
/// Her document as a client wrote it before versions of the key were signed.
fn old_document(t: &Tenant) {
    let scratch = restarted(t, &[]);
    scratch.note_user_directory_fetched();
    scratch.reconcile_user_keys(true).unwrap();
    let doc = scratch.own_user_key().unwrap().unwrap().doc;
    let mut v = values(doc.to_json().unwrap());
    let Some(Value::Object(g)) = v["userKeys"].get_mut("1") else { unreachable!() };
    g.remove("signingPublicKey").unwrap();
    g.remove("signatures").unwrap();
    for (_, w) in g["deviceWraps"].as_object_mut().unwrap() {
        w.as_object_mut().unwrap().remove("wrappedSelfGrantKey");
    }
    let new = NewDoc { id: Some(&doc.id), assume_unique_id: true, key_id: Some(doc.key_id()), values: v, ..Default::default() };
    t.open_db(UD).unwrap().create_doc(new).unwrap();
}
fn run(c: Case) {
    let mut f = Fixture::new();
    let (alice, bob) = (f.person("alice", "laptop"), f.person("bob", "phone"));
    let admin = &people().admin_key;
    step(&f, c);
    match c.origin {
        "new" => _ = settle(&alice),
        _ => old_document(&alice),
    }
    if c.origin == "legacy-signed" {
        settle(&alice);
    }
    settle(&bob);
    step(&f, c);

    match c.cutoff {
        "policy" => _ = f.host.require_signed_user_keys(admin).unwrap(),
        "self-grant" => {
            let key = alice.device_self_grant_key().unwrap().unwrap();
            f.host.set_device_self_grant(admin, &alice.user().username, Some(&key)).unwrap();
        }
        _ => {}
    }
    step(&f, c);
    settle(&alice);
    step(&f, c);

    let mut second = None;
    let add = |f: &mut Fixture, by: &Tenant, label: &str| {
        let t = f.device(&alice, label);
        step(f, c);
        settle(by);
        settle(&t);
        let waiting = by.pending_user_key_devices().unwrap();
        assert_eq!(waiting.len(), 1, "{c:?}");
        by.approve_device(&waiting[0].fingerprint).unwrap();
        step(f, c);
        assert_eq!(settle(&t), State::Approved, "{c:?}");
        t
    };
    match c.extra {
        "second-device" => second = Some(add(&mut f, &alice, "tablet")),
        "approved-by-revoked" => {
            let tablet = add(&mut f, &alice, "tablet");
            second = Some(add(&mut f, &tablet, "phone"));
            f.revoke(&tablet);
        }
        "rotate" => alice.rotate_user_key().unwrap(),
        _ => {}
    }
    step(&f, c);
    for t in [&alice].into_iter().chain(&second).chain([&bob]) {
        settle(t);
    }
    step(&f, c);
    // A local tenant goes to a server: every old entry is stamped now.
    if c.time == "late-push" {
        let now = now_ms() + 1000;
        witness(&f, |_| now);
    }

    let name = &alice.user().username;
    let expected = alice.local_user_key().unwrap();
    for t in [&f.host, &bob, &alice] {
        let k = t.published_user_key(name).unwrap().unwrap();
        assert!(k.public_key == expected && !k.pending, "{c:?}");
    }
    let hers = || [&alice].into_iter().chain(&second);
    for t in hers() {
        let db = t.open_db("notes").unwrap();
        let doc = sealed(&db, &[], json!({ "title": "x" }));
        assert_eq!(field(&db, &doc.id, "title"), "x");
    }
    let db = bob.open_db("shared").unwrap();
    let new = NewDoc { readers: Some(to(&[&alice])), strict: true, values: values(json!({ "title": "for alice" })), ..Default::default() };
    let doc = db.create_doc(new).unwrap();
    for t in hers() {
        let there = t.open_db("shared").unwrap();
        pull(&there, &db);
        assert_eq!(field(&there, &doc.id, "title"), "for alice", "{c:?}");
    }
}
fn all(origin: &'static str) {
    let mut cases = vec![];
    for cutoff in ["none", "policy", "self-grant"] {
        for extra in ["none", "second-device", "rotate", "approved-by-revoked"] {
            let times: &[&str] = if cutoff == "none" { &["local"] } else { &["local", "witnessed", "late-push"] };
            cases.extend(times.iter().map(|time| Case { origin, cutoff, extra, time }));
        }
    }
    assert_eq!(cases.len(), 28);
    std::thread::scope(|s| {
        for part in cases.chunks(10) {
            s.spawn(|| part.iter().for_each(|c| run(*c)));
        }
    });
}

// ts: UserKeyOrderMatrixNew › cutoff $cutoff, then $extra ($time)
#[test]
fn new_document() {
    all("new");
}
// ts: UserKeyOrderMatrixLegacy › cutoff $cutoff, then $extra ($time)
#[test]
fn legacy_document() {
    all("legacy");
}
// ts: UserKeyOrderMatrixLegacySigned › cutoff $cutoff, then $extra ($time)
#[test]
fn legacy_document_signed_later() {
    all("legacy-signed");
}
