//! An administrator's key in parts. The fixture comes from Haven (`adminKeyShares.ts`), with a secret made up for it.
mod common;
#[path = "common/crew.rs"]
mod crew;
use common::*;
use crew::*;
use mindoodb_core::admin_parts::*;
use mindoodb_core::db::NewDoc;
use mindoodb_core::sealed::Reader;
use mindoodb_core::{clock, Tenant};
use serde_json::{json, Value};
use std::rc::Rc;

// ts: AdminKeyParts › the same parts and emergency code as Haven ($secret)
#[test]
fn the_same_parts_as_haven() {
    let all: Vec<Value> = serde_json::from_str(include_str!("admin_parts.json")).unwrap();
    for f in &all {
        let (secret, admin) = (f["secret"].as_str().unwrap(), f["admin"].as_str().unwrap());
        let theirs: Vec<Part> = serde_json::from_value(f["parts"].clone()).unwrap();
        let places: Vec<u8> = theirs.iter().map(|p| p.x).collect();
        assert_eq!(json!(parts(secret, &places).unwrap()), f["parts"]);
        for a in &theirs {
            for b in &theirs {
                match combine(&[a.clone(), b.clone()]) {
                    Ok(s) => assert!(s == secret && a.x != b.x),
                    Err(e) => assert!(a.x == b.x && e.to_string().contains("two different parts")),
                }
            }
        }
        let theirs = f["sheet"].as_str().unwrap();
        assert_eq!(sheet(admin, secret).unwrap(), theirs);
        let printed = format!(" {}\n {}", &theirs[..30], &theirs[30..]);
        assert_eq!(read_sheet(&printed).unwrap(), (admin.to_string(), secret.to_string()));
    }
}

// ts: AdminKeyParts › refuses what does not fit
#[test]
fn parts_that_do_not_fit() {
    let (one, two) = (new_secret(), new_secret());
    assert!(one.len() == 64 && one != two);
    let mixed = [parts(&one, &[1]).unwrap(), parts(&two, &[2]).unwrap()].concat();
    assert!(combine(&mixed).map_or(true, |s| s != one && s != two));
    assert!(combine(&[]).is_err() && combine(&mixed[..1]).is_err());
    assert!(parts("", &[1]).is_err() && parts(&one, &[0]).is_err());
    assert!(serde_json::from_value::<Part>(json!({ "x": 0, "y": "AAAA" })).is_err());
    let code = sheet("cn=admin/o=team", &one).unwrap();
    for bad in ["", "hello", "mdb://admin-key/", &code[..code.len() - 9], "mdb://admin-key/e30"] {
        assert!(read_sheet(bad).is_err(), "{bad}");
    }
}

fn now() -> i64 {
    std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as i64
}
/// Carol's phone, called "device", and tablet, and Dave.
fn carol() -> (Fixture, Rc<Tenant>, Rc<Tenant>, Rc<Tenant>) {
    let (mut f, t) = crew(&["carol", "dave"]);
    let tablet = approved(&mut f, &t[0], &t[0], "tablet");
    (f, t[0].clone(), tablet, t[1].clone())
}
/// The administrator with a secret of its own, on all devices of the person.
fn share(t: &Tenant) -> (Shared, String) {
    let secret = new_secret();
    let admin = people().admin.change_password(PW, &secret).unwrap();
    (t.share_admin(&admin, &secret, &t.devices_with_user_key().unwrap()).unwrap(), secret)
}
fn doc_ids(t: &Tenant) -> Vec<String> {
    t.shared_admins().unwrap().into_iter().map(|s| s.doc_id).collect()
}
fn labels(t: &Tenant, s: &Shared) -> Vec<String> {
    let mut all: Vec<String> = t.admin_part_holders(s).unwrap().into_iter().map(|h| h.label).collect();
    all.sort();
    all
}

// ts: AdminKeyParts › two devices open it together, and one of them can say no
#[test]
fn two_devices_open_it_together() {
    let (f, phone, tablet, _) = carol();
    let (shared, secret) = share(&phone);
    assert_eq!(labels(&phone, &shared), ["device", "tablet"]);
    assert!(shared.admin.unlock(&secret).is_ok() && shared.admin.unlock(PW).is_err());
    f.sync(UD);
    let there = tablet.shared_admins().unwrap().remove(0);
    assert_eq!((&there.doc_id, &there.admin.username), (&shared.doc_id, &people().admin.username));
    let parts = [&phone, &tablet].map(|t| t.my_admin_part(&shared).unwrap().unwrap());
    assert_ne!(parts[0].x, parts[1].x);

    let asked = tablet.ask_for_admin_part(&there, "Let Ben in").unwrap();
    assert!(tablet.admin_part_requests().unwrap().is_empty() && tablet.admin_answer(&asked).unwrap().is_none());
    f.sync(UD);
    let r = phone.admin_part_requests().unwrap().remove(0);
    assert_eq!((&r.id, r.device.as_str(), r.reason.as_str()), (&asked.request, "tablet", "Let Ben in"));
    phone.answer_admin_request(&r.id, false).unwrap();
    assert!(why(phone.answer_admin_request(&r.id, true)).contains("not waiting any more"));
    f.sync(UD);
    assert!(matches!(tablet.admin_answer(&asked).unwrap(), Some(Answer::Refused)));

    let again = tablet.ask_for_admin_part(&there, "Please").unwrap();
    f.sync(UD);
    phone.answer_admin_request(&again.request, true).unwrap();
    f.sync(UD);
    let Some(Answer::Part(part)) = tablet.admin_answer(&again).unwrap() else { panic!("not allowed") };
    let mine = || tablet.my_admin_part(&there).unwrap().unwrap();
    assert_eq!(combine(&[mine(), part.clone()]).unwrap(), secret);
    // A part of something else gives nothing that opens it.
    let mut wrong = json!(mine());
    wrong["x"] = json!(part.x);
    let wrong = combine(&[mine(), serde_json::from_value(wrong).unwrap()]);
    assert!(wrong.is_err() || there.admin.unlock(&wrong.unwrap()).is_err());
    tablet.forget_admin_request(&again).unwrap();
    tablet.forget_admin_request(&asked).unwrap();
    f.sync(UD);
    assert!(phone.admin_part_requests().unwrap().is_empty());
    // The sheet stands in for the other device.
    assert_eq!(read_sheet(&sheet(&there.admin.username, &secret).unwrap()).unwrap().1, secret);
}

// ts: AdminKeyParts › a request nobody answers expires
#[test]
fn a_request_expires() {
    let (f, phone, tablet, _) = carol();
    let (shared, _) = share(&phone);
    f.sync(UD);
    let asked = tablet.ask_for_admin_part(&shared, "").unwrap();
    f.sync(UD);
    assert_eq!(phone.admin_part_requests().unwrap().len(), 1);
    clock::fix(Some(now() + PATIENCE_MS + 1000));
    assert!(why(tablet.admin_answer(&asked)).contains("no other device has answered"));
    assert!(phone.admin_part_requests().unwrap().is_empty());
    clock::fix(None);
    // Sharing anew answers nothing asked before.
    share(&phone);
    f.sync(UD);
    assert!(why(tablet.admin_answer(&asked)).contains("no other device has answered"));
}

// ts: AdminKeyParts › nobody else sees or answers anything
#[test]
fn nobody_else_sees_it() {
    let (f, phone, _, dave) = carol();
    let (shared, _) = share(&phone);
    f.sync(UD);
    assert!(dave.shared_admins().unwrap().is_empty() && dave.my_admin_part(&shared).unwrap().is_none());
    // Dave seals documents to Carol: she can read them, but they are not hers.
    let carol = phone.user().username.clone();
    let db = dave.open_db(UD).unwrap();
    let make = |fields: Value| {
        let mut values = fields.as_object().unwrap().clone();
        values.extend(json!({ "form": UD, "schemaVersion": 1, "createdAt": now() + 1000 }).as_object().unwrap().clone());
        let new = NewDoc { id_prefix: Some("wks"), readers: Some(vec![Reader::User(carol.clone())]), values, ..Default::default() };
        db.create_docs(&[new]).unwrap().remove(0).id
    };
    let forged = make(json!({ "type": "adminkey", "admin": shared.admin, "adminUsername": shared.admin.username }));
    make(json!({ "type": "adminrequest", "key": shared.doc_id, "reason": "me", "answerTo": dave.user().user_encryption_public_key }));
    f.sync(UD);
    assert_eq!(phone.open_db(UD).unwrap().get(&forged).unwrap().to_json().unwrap()["type"], "adminkey");
    assert_eq!(doc_ids(&phone), [shared.doc_id]);
    assert!(phone.admin_part_requests().unwrap().is_empty());
}

// ts: AdminKeyParts › one more device gets a part, and a lost one is shut out by sharing anew
#[test]
fn another_device_and_a_lost_one() {
    let (mut f, phone, tablet, _) = carol();
    let witness = mindoodb_core::crypto::Witness::from_seed(&[7; 32]).unwrap();
    f.host.trust_witness(&people().admin_key, &witness.public_pem, None).unwrap();
    f.sync("directory");
    let stamp_all = |f: &Fixture, db| f.all.iter().for_each(|t| stamp(t, db, now() - 1000));
    stamp_all(&f, "directory");
    let (shared, secret) = share(&phone);
    f.sync(UD);
    let laptop = approved(&mut f, &phone, &phone, "laptop");
    assert!(laptop.my_admin_part(&shared).unwrap().is_none());
    let device = phone.devices_with_user_key().unwrap().into_iter().find(|d| d.label.as_deref() == Some("laptop")).unwrap();
    assert!(why(phone.give_admin_part(&shared, "wrong", &device)).contains("does not open"));
    // Twice gives one part.
    phone.give_admin_part(&shared, &secret, &device).unwrap();
    phone.give_admin_part(&shared, &secret, &device).unwrap();
    f.sync(UD);
    assert_eq!(labels(&laptop, &shared), ["device", "laptop", "tablet"]);
    let of_tablet = tablet.my_admin_part(&shared).unwrap().unwrap();
    assert_eq!(combine(&[laptop.my_admin_part(&shared).unwrap().unwrap(), of_tablet.clone()]).unwrap(), secret);

    // The tablet, which had shared one before, is lost: that counts, what it asks now does not.
    let (by_tablet, _) = share(&tablet);
    let asked = tablet.ask_for_admin_part(&by_tablet, "stolen").unwrap();
    f.sync(UD);
    // A server confirmed all this before the device was lost.
    stamp_all(&f, UD);
    f.revoke(&tablet);
    f.sync(UD);
    assert_eq!(doc_ids(&phone), [by_tablet.doc_id.as_str()]);
    assert!(phone.admin_part_requests().unwrap().is_empty());
    assert!(why(phone.answer_admin_request(&asked.request, true)).contains("not waiting any more"));

    let (next, new_one) = share(&phone);
    f.sync(UD);
    assert_eq!(labels(&laptop, &next), ["device", "laptop"]);
    assert_eq!(doc_ids(&laptop), [next.doc_id.as_str()]);
    let mixed = combine(&[phone.my_admin_part(&next).unwrap().unwrap(), of_tablet]);
    assert!(mixed.is_err() || mixed.unwrap() != new_one);
    assert!(why(phone.share_admin(&next.admin, &secret, &[])).contains("does not open"));
}

/// Alice's laptop here and her phone in TypeScript open the key for each other: interop/admin-key.cjs.
#[test]
#[ignore]
fn with_a_device_in_typescript() {
    let (mut f, t) = crew(&["alice"]);
    let laptop = t[0].clone();
    let phone = approved(&mut f, &laptop, &laptop, "phone");
    let dir = std::env::temp_dir().join(format!("mdb-admin-key-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let id = laptop.private_user(PW).unwrap();
    let stores = Box::new(mindoodb_core::store::SqliteStores::plain(&dir));
    let disk = Tenant::open(T, admin_pem(), &id, PW, bag(), Some(dir.clone())).unwrap().with_stores(stores);
    let exchange = |out: bool| {
        for db in ["directory", UD] {
            let (disk, here) = (disk.open_db(db).unwrap(), laptop.open_db(db).unwrap());
            if out {
                pull(&disk, &here)
            } else {
                pull(&here, &disk)
            }
        }
    };
    let done = |name: &str, v: Value| {
        std::fs::write(dir.join("new"), v.to_string()).unwrap();
        std::fs::rename(dir.join("new"), dir.join(name)).unwrap();
    };
    let part = |r: anyhow::Result<Option<Answer>>| match r.unwrap() {
        Some(Answer::Part(p)) => p,
        _ => panic!("not allowed"),
    };

    let secret = new_secret();
    let admin = people().admin.change_password(PW, &secret).unwrap();
    let shared = laptop.share_admin(&admin, &secret, &laptop.devices_with_user_key().unwrap()).unwrap();
    let asked = laptop.ask_for_admin_part(&shared, "Let Ben in").unwrap();
    exchange(true);
    done(
        "info.json",
        json!({ "tenantId": T, "password": PW, "admin": people().admin, "phone": phone.private_user(PW).unwrap(),
        "shared": shared.doc_id, "secret": secret, "sheet": sheet(&admin.username, &secret).unwrap(), "request": asked.request }),
    );
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../interop/admin-key.cjs");
    let mut node = std::process::Command::new("node").arg(script).arg(&dir).spawn().unwrap();
    let mut wait = |name: &str| -> Value {
        while !dir.join(name).exists() {
            assert!(node.try_wait().unwrap().is_none(), "the phone gave up before {name}");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        serde_json::from_slice(&std::fs::read(dir.join(name)).unwrap()).unwrap()
    };

    // The phone answers.
    wait("answered.json");
    exchange(false);
    let mine = laptop.my_admin_part(&shared).unwrap().unwrap();
    assert_eq!(combine(&[mine, part(laptop.admin_answer(&asked))]).unwrap(), secret);
    done("read.json", json!({}));

    // The phone shares the key anew, and asks.
    let v = wait("asked.json");
    exchange(false);
    let all = laptop.shared_admins().unwrap();
    assert!(all.len() == 1 && all[0].doc_id == v["shared"]);
    let next = v["secret"].as_str().unwrap();
    all[0].admin.unlock(next).unwrap();
    assert_eq!(read_sheet(v["sheet"].as_str().unwrap()).unwrap().1, next);
    let requests = laptop.admin_part_requests().unwrap();
    assert_eq!(requests.iter().map(|r| (r.device.as_str(), r.reason.as_str())).collect::<Vec<_>>(), [("phone", "Remove Ben")]);
    laptop.answer_admin_request(&requests[0].id, true).unwrap();
    exchange(true);
    done("allowed.json", json!({}));
    assert!(node.wait().unwrap().success());
    std::fs::remove_dir_all(&dir).unwrap();
}
