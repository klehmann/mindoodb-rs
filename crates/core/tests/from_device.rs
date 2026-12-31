//! What a device takes from another device when no server has looked at it: the other one may
//! have been changed to send anything.
mod common;
use common::*;
use mindoodb_core::crypto::Witness;
use mindoodb_core::db::NewDoc;
use mindoodb_core::distribution::Share;
use mindoodb_core::doc::Document;
use mindoodb_core::rights::Rule;
use mindoodb_core::tenant::Kind;
use mindoodb_core::transfer::{Class, Rejected};
use mindoodb_core::{Entry, Identity, Tenant};
use serde_json::json;

const DB: &str = "notes";

fn admin() -> &'static Identity {
    &people().admin_key
}
/// What `t` refuses of these entries. All others must be there afterwards, and none of the refused.
fn offer(t: &Tenant, db: &str, entries: Vec<Entry>) -> Vec<Rejected> {
    let db = t.open_db(db).unwrap();
    let ids: Vec<String> = entries.iter().map(|e| e.meta.id.clone()).collect();
    let known = db.store().all_ids().unwrap();
    let out = db.take_from_device(Kind::Docs, |to| to.put(entries)).unwrap().rejected;
    let there = db.store().all_ids().unwrap();
    for id in ids.iter().filter(|id| !known.contains(id)) {
        assert_eq!(there.contains(id), !out.iter().any(|r| r.id == *id), "{id}: {out:?}");
    }
    out
}
/// Rules of a database count once the tenant has a policy.
fn policy(t: &Tenant, fields: &[(&str, serde_json::Value)]) {
    t.set_policy(admin(), None, &[]).unwrap();
    t.set_policy(admin(), Some(DB), fields).unwrap();
}
fn entries(t: &Tenant, db: &str) -> Vec<Entry> {
    let db = t.open_db(db).unwrap();
    let store = db.store();
    store.get(&store.all_ids().unwrap()).unwrap()
}
/// All of them, for this reason.
fn refused(out: &[Rejected], n: usize, class: Class, why: &str) {
    assert!(out.len() == n && out.iter().all(|r| r.class == class && r.reason.contains(why)), "{class:?} {why}: {out:#?}");
}

#[test]
fn from_a_colleague() {
    let t = tenant();
    let b = second_device(&t);
    let doc = b.open_db(DB).unwrap().create(None, &[("title", json!("hello"))]).unwrap();
    refused(&offer(&t, DB, entries(&b, DB)), 0, Class::Policy, "");
    assert_eq!(t.open_db(DB).unwrap().get(&doc.id).unwrap().get("title").unwrap(), Some(json!("hello")));
}

#[test]
fn from_a_stranger_or_changed_on_the_way() {
    let t = tenant();
    let b = second_device(&t);
    b.open_db(DB).unwrap().create(None, &[("title", json!("good"))]).unwrap();
    let good = entries(&b, DB);
    let stranger = mindoodb_core::user::PrivateUserId::create("CN=stranger", PW).unwrap().unlock(PW).unwrap();
    let (_, foreign) = Document::create_as("foreign", "default", &bag().ring(T), &stranger, &[("title", json!("bad"))]).unwrap();
    // The good ones of the same batch get in.
    let out = offer(&t, DB, good.iter().cloned().chain([foreign.clone()]).collect());
    refused(&out, 1, Class::UntrustedKey, "not signed by a trusted user");
    assert_eq!(out[0].id, foreign.meta.id);

    b.open_db(DB).unwrap().create(None, &[("title", json!("other"))]).unwrap();
    let known = t.open_db(DB).unwrap().store().all_ids().unwrap();
    let mut new = entries(&b, DB);
    new.retain(|e| !known.contains(&e.meta.id));
    let n = new.len();
    let changed = |f: &dyn Fn(&mut Entry)| {
        let mut all = new.clone();
        all.iter_mut().for_each(f);
        offer(&t, DB, all)
    };
    refused(&changed(&|e| e.data[0] ^= 1), n, Class::Signature, "");
    refused(&changed(&|e| e.meta.created_at += 1), n, Class::Signature, "");
    // Somebody else's name on it.
    refused(&changed(&|e| e.meta.created_by_public_key = people().me.user_signing_key_pair.public_key.clone()), n, Class::Signature, "");
    refused(&changed(&|_| {}), 0, Class::Policy, "");
}

#[test]
fn without_a_signature_over_everything() {
    let t = tenant();
    let b = second_device(&t);
    b.open_db(DB).unwrap().create(None, &[("title", json!("old"))]).unwrap();
    t.require_signed_metadata(admin()).unwrap();
    let mut old = entries(&b, DB);
    for e in &mut old {
        e.meta.metadata_signature = None;
    }
    let n = old.len();
    refused(&offer(&t, DB, old), n, Class::Signature, "v2 metadata signature");
}

#[test]
fn somebody_whose_access_ended() {
    let t = tenant();
    let b = second_device(&t);
    b.open_db(DB).unwrap().create(None, &[("title", json!("late"))]).unwrap();
    t.revoke_user(admin(), &people().other.username, None).unwrap();
    let late = entries(&b, DB);
    let n = late.len();
    refused(&offer(&t, DB, late), n, Class::UntrustedKey, "not signed by a trusted user");
}

#[test]
fn the_directory_is_the_administrators() {
    let t = tenant();
    let (_, own) = Document::create_as(
        "acl_rule_mine",
        "$publicinfos",
        &bag().ring(T),
        &people().me.unlock(PW).unwrap(),
        &[("form", json!("accesscontrol"))],
    )
    .unwrap();
    refused(&offer(&t, "directory", vec![own]), 1, Class::Policy, "denied");
    let (_, theirs) = Document::create_as("other", "$publicinfos", &bag().ring(T), admin(), &[("form", json!("x"))]).unwrap();
    refused(&offer(&t, "directory", vec![theirs]), 0, Class::Policy, "");
}

/// The rules count as this device knows them, whatever the other one says.
#[test]
fn against_the_rules() {
    let t = tenant();
    let b = second_device(&t);
    let theirs = b.open_db(DB).unwrap();
    let mut doc = theirs.create(None, &[("title", json!("first"))]).unwrap();
    let first = entries(&b, DB);
    theirs.change(&mut doc, &[("title", json!("second"))]).unwrap();
    let (known, all) = (first.iter().map(|e| e.meta.id.clone()).collect::<Vec<_>>(), entries(&b, DB));
    let change: Vec<Entry> = all.into_iter().filter(|e| !known.contains(&e.meta.id)).collect();

    policy(&t, &[("denyDocCreate", json!(true))]);
    refused(&offer(&t, DB, first.clone()), 1, Class::Policy, "denied by the tenant's rules");
    policy(&t, &[("denyDocCreate", json!(false)), ("denyDocChange", json!(true))]);
    refused(&offer(&t, DB, first), 0, Class::Policy, "");
    refused(&offer(&t, DB, change.clone()), 1, Class::Policy, "denied by the tenant's rules");
    // Allowed to authors: the stored first entry says who that is.
    t.set_rule(admin(), &Rule { id: "own", op: "doc_change", db: DB, pseudo: &["$author"], ..Default::default() }).unwrap();
    refused(&offer(&t, DB, change), 0, Class::Policy, "");
    assert_eq!(t.open_db(DB).unwrap().get(&doc.id).unwrap().get("title").unwrap(), Some(json!("second")));
}

/// A time is worth something only from a server the tenant trusts. Then it decided already.
#[test]
fn receipts() {
    let t = tenant();
    let b = second_device(&t);
    b.open_db(DB).unwrap().create(None, &[("title", json!("x"))]).unwrap();
    policy(&t, &[("denyDocCreate", json!(true))]);
    let mut all = entries(&b, DB);
    let n = all.len();
    let witness = Witness::from_seed(&[7; 32]).unwrap();
    for e in &mut all {
        witness.stamp(&mut e.meta, DB, mindoodb_core::now_ms());
    }
    refused(&offer(&t, DB, all.clone()), n, Class::Policy, "denied by the tenant's rules");
    t.trust_witness(admin(), &witness.public_pem, None).unwrap();
    // The server was not trusted yet when it gave the receipts.
    refused(&offer(&t, DB, all.clone()), n, Class::Policy, "denied by the tenant's rules");
    stamp(&t, "directory", mindoodb_core::now_ms());
    all.iter_mut().for_each(|e| witness.stamp(&mut e.meta, DB, mindoodb_core::now_ms()));
    // For another database.
    let mut moved = all.clone();
    moved.iter_mut().for_each(|e| witness.stamp(&mut e.meta, "elsewhere", mindoodb_core::now_ms()));
    refused(&offer(&t, DB, moved), n, Class::Policy, "denied by the tenant's rules");
    let mut later = all.clone();
    later.iter_mut().for_each(|e| *e.meta.received_at.as_mut().unwrap() += 1);
    refused(&offer(&t, DB, later), n, Class::Policy, "denied by the tenant's rules");
    refused(&offer(&t, DB, all), 0, Class::Policy, "");
    assert!(entries(&t, DB).iter().all(|e| e.meta.received_at.is_some()));

    // A made-up time does not stay on an entry that gets in for another reason.
    policy(&t, &[("denyDocCreate", json!(false))]);
    b.open_db(DB).unwrap().create(None, &[("title", json!("y"))]).unwrap();
    let known = t.open_db(DB).unwrap().store().all_ids().unwrap();
    let mut new = entries(&b, DB);
    new.retain(|e| !known.contains(&e.meta.id));
    let ids: Vec<String> = new.iter().map(|e| e.meta.id.clone()).collect();
    new.iter_mut().for_each(|e| (e.meta.received_at, e.meta.received_by_public_key) = (Some(5), Some("me".into())));
    refused(&offer(&t, DB, new), 0, Class::Policy, "");
    assert!(entries(&t, DB).iter().filter(|e| ids.contains(&e.meta.id)).all(|e| e.meta.received_at.is_none()));
}

#[test]
fn asking_for_erasing() {
    let t = tenant();
    let b = second_device(&t);
    b.open_db(DB).unwrap().create_doc(NewDoc { id_prefix: Some("purgereq"), ..Default::default() }).unwrap();
    let all = entries(&b, DB);
    let n = all.len();
    refused(&offer(&t, DB, all), n, Class::Policy, "erasing");
}

/// Where people see only their own documents, the first entry has to be from the same person.
#[test]
fn only_their_own_documents() {
    let t = tenant();
    let doc = t.open_db(DB).unwrap().create(None, &[("title", json!("mine"))]).unwrap();
    let b = second_device(&t);
    let theirs = b.open_db(DB).unwrap();
    pull(&theirs, &t.open_db(DB).unwrap());
    theirs.create(None, &[("title", json!("own"))]).unwrap();
    let own = entries(&b, DB);
    theirs.change(&mut theirs.get(&doc.id).unwrap(), &[("title", json!("not yours"))]).unwrap();
    let change: Vec<Entry> = entries(&b, DB).into_iter().filter(|e| !own.iter().any(|o| o.meta.id == e.meta.id)).collect();
    policy(&t, &[("docReadScope", json!("own"))]);
    refused(&offer(&t, DB, own), 0, Class::Policy, "");
    refused(&offer(&t, DB, change), 1, Class::Policy, "belongs to a document of somebody else");
    assert_eq!(t.open_db(DB).unwrap().get(&doc.id).unwrap().get("title").unwrap(), Some(json!("mine")));
}

/// Whoever lost a key may still have it, and can write with it.
#[test]
fn with_a_key_that_was_taken_away() {
    let t = tenant();
    let b = second_device(&t);
    b.keys().create(T, "secret", None).unwrap();
    let versions = b.key_versions("secret");
    let theirs = b.open_db(DB).unwrap();
    theirs.create(None, &[("title", json!("open"))]).unwrap();
    let open = entries(&b, DB);
    theirs.create_doc(NewDoc { key_id: Some("secret"), ..Default::default() }).unwrap();
    let all = entries(&b, DB);
    let pull = vec![people().other.username.clone()];
    t.publish_key(admin(), &Share { key_id: "secret", versions, pull, ..Default::default() }).unwrap();
    refused(&offer(&t, DB, all.clone()), all.len() - open.len(), Class::RevokedKey, "taken away from its author");
}

/// The other direction: who gets something from a device.
#[test]
fn who_gets_a_database() {
    let t = tenant();
    let b = &people().other.user_signing_key_pair.public_key;
    second_device(&t);
    let secret = NewDoc { key_id: Some("secret"), ..Default::default() };
    t.keys().create(T, "secret", None).unwrap();
    t.open_db(DB).unwrap().create_doc(secret).unwrap();
    let why = |db: &str| t.open_db(db).unwrap().refuses_device(b).unwrap();
    let no = |db: &str, part: &str| assert!(why(db).is_some_and(|w| w.contains(part)), "{db} {part}: {:?}", why(db));
    assert_eq!((why(DB), why("directory")), (None, None));

    let share = |pull: &[&str]| Share {
        key_id: "secret",
        versions: t.key_versions("secret"),
        pull: pull.iter().map(|p| p.to_string()).collect(),
        ..Default::default()
    };
    t.publish_key(admin(), &share(&[&people().other.username])).unwrap();
    let seen = || t.visible_to(b, DB, Kind::Docs).unwrap();
    // It gets the rest: what is left out is decided for each entry.
    assert!(why(DB).is_none() && seen().has_revoked() && !seen().is_limited_to_own());
    t.publish_key(admin(), &share(&[])).unwrap();
    assert!(why(DB).is_none() && seen().is_all());

    policy(&t, &[("docReadScope", json!("own"))]);
    assert!(why(DB).is_none() && seen().is_limited_to_own() && !seen().has_revoked());
    let me = [people().me.username.as_str()];
    t.set_rule(admin(), &Rule { id: "me", op: "doc_read", db: DB, users: &me, ..Default::default() }).unwrap();
    policy(&t, &[("docReadScope", json!("all")), ("denyDocRead", json!(true))]);
    no(DB, "read access");
}

/// Automerge takes some changes for sound and panics later. Only their document may suffer from it.
#[test]
fn content_that_breaks_automerge() {
    let t = tenant();
    let b = second_device(&t);
    let theirs = b.open_db(DB).unwrap();
    for title in ["one", "two"] {
        theirs.create(None, &[("title", json!(title))]).unwrap();
    }
    let mut bad = entries(&b, DB)[0].clone();
    let broken = mindoodb_core::crypto::unb64("hW9Kg2jgikUBHQAQO2aXtC1a/L5yGN/wn5iA9DY5rr4BAQAAAAoB").unwrap();
    bad.data = t.encrypt(&broken, "default").unwrap();
    bad.meta.content_hash = mindoodb_core::crypto::sha256_hex(&bad.data);
    (bad.meta.doc_id, bad.meta.id) = ("bad".into(), "bad_d_0_00".into());
    bad.sign(&people().other.unlock(PW).unwrap()).unwrap();
    refused(&offer(&t, DB, entries(&b, DB).into_iter().chain([bad]).collect()), 0, Class::Policy, "");

    let db = t.open_db(DB).unwrap();
    let e = db.get("bad").err().unwrap();
    assert!(format!("{e:#}").contains("Automerge cannot handle"), "{e:#}");
    let titles = |db: &mindoodb_core::db::Db| {
        let docs = db.query(&mindoodb_core::query::Query::default()).unwrap().rows;
        let mut all: Vec<String> = docs.iter().map(|r| r.fields["title"].as_str().unwrap().to_string()).collect();
        all.sort();
        all
    };
    assert_eq!(titles(&db), ["one", "two"]);
    let doc = db.create(None, &[("title", json!("three"))]).unwrap();
    assert_eq!(titles(&db), ["one", "three", "two"]);
    assert_eq!(db.get(&doc.id).unwrap().get("title").unwrap(), Some(json!("three")));
    db.delete("bad").unwrap_err();
    db.purge("bad").unwrap();
    assert!(db.find("bad").unwrap().is_none());
}
