//! What removed, late and restarted readers of sealed documents can get at. The
//! attacker keeps every key it ever saw and tries them on the stored entries.
mod common;
#[path = "common/crew.rs"]
mod crew;
#[path = "common/readers.rs"]
mod readers;
use common::*;
use crew::*;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::edit::DocumentUpdate;
use mindoodb_core::person::State;
use mindoodb_core::sealed::Reader;
use mindoodb_core::{KeyRing, Tenant};
use readers::*;
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// Keeps the keys of one group.
struct Hoarder<'a> {
    t: &'a Tenant,
    ring: KeyRing,
}
impl<'a> Hoarder<'a> {
    fn new(t: &'a Tenant) -> Self {
        Self { t, ring: KeyRing::default() }
    }
    fn harvest(&mut self, db: &str, group: &str) {
        for m in metas(&self.t.open_db(db).unwrap(), group) {
            self.t.keys_in(&m).unwrap().into_iter().for_each(|k| self.ring.add("k", k));
        }
    }
    /// For each entry of a document whether one of the keys opens it.
    fn opens(&self, db: &str, doc: &str) -> Vec<(String, bool)> {
        let db = self.t.open_db(db).unwrap();
        let ids: Vec<String> = metas(&db, doc).into_iter().map(|m| m.id).collect();
        let entries = db.store().get(&ids).unwrap();
        assert!(!entries.is_empty());
        entries.into_iter().map(|e| (e.meta.id, self.ring.decrypt("k", &e.data).is_ok())).collect()
    }
    fn all(&self, db: &str, doc: &str) -> bool {
        self.opens(db, doc).iter().all(|(_, ok)| *ok)
    }
    fn none(&self, db: &str, doc: &str) -> bool {
        !self.opens(db, doc).iter().any(|(_, ok)| *ok)
    }
}

// ts: SealedForwardSecrecy › group document: messages written after a removal are not decryptable for the removed member
// ts: SealedForwardSecrecy › sealed document: changes written after a removal are not decryptable for the removed reader
// ts: SealedForwardSecrecy › group document: a member added with history none cannot decrypt older messages, whoever re-seals later
#[test]
fn removed_and_late_readers() {
    let (mut f, t) = crew(&["alice", "bob", "carol", "dave"]);
    let [alice, bob, carol, dave] = &t[..] else { unreachable!() };
    let phone = approved(&mut f, carol, carol, "phone");
    for role in ["changed the readers", "learned by sync", "second device", "restarted"] {
        let name = format!("fs-{}", role.replace(' ', "-"));
        let db = name.as_str();
        let a = alice.open_db(db).unwrap();
        let g = sealed(&a, &[bob, carol], json!({ "n": 1 })).id;
        let before = message(&a, &g, "before").unwrap();
        let doc = sealed(&a, &[bob, carol], json!({ "text": "v1" })).id;
        f.sync(db);
        let (mut of_group, mut of_doc) = (Hoarder::new(bob), Hoarder::new(bob));
        of_group.harvest(db, &g);
        of_doc.harvest(db, &doc);
        assert!(of_group.all(db, &before) && of_doc.all(db, &doc));

        remove(&a, &g, &[bob]);
        remove(&a, &doc, &[bob]);
        add(&a, &g, &[dave], &FROM_NOW);
        f.sync(db);
        let known: Vec<String> = of_doc.opens(db, &doc).into_iter().map(|e| e.0).collect();
        let again = restarted(carol, &[db]);
        let writer = match role {
            "changed the readers" => alice,
            "learned by sync" => carol,
            "second device" => &*phone,
            _ => &again,
        };
        let w = writer.open_db(db).unwrap();
        let after = message(&w, &g, "after").unwrap();
        w.change(&mut w.get(&doc).unwrap(), &[("text", json!("secret after removal"))]).unwrap();
        // The writer seals again. That must not give Dave more, nor Bob anything.
        w.repair_readers(&mut w.get(&g).unwrap(), &PLAIN).unwrap();
        let fresh = message(&w, &g, "fresh").unwrap();
        pull(&a, &w);
        f.sync(db);
        of_group.harvest(db, &g);
        of_doc.harvest(db, &doc);
        assert!(of_group.none(db, &after) && of_group.none(db, &fresh), "{role}");
        let written: Vec<_> = of_doc.opens(db, &doc).into_iter().filter(|(id, _)| !known.contains(id)).collect();
        assert!(!written.is_empty() && written.iter().all(|(_, ok)| !ok), "{role}");
        let mut member = Hoarder::new(carol);
        member.harvest(db, &g);
        assert!([&before, &after, &fresh].iter().all(|m| member.all(db, m)));

        let mut late = Hoarder::new(dave);
        late.harvest(db, &g);
        assert!(late.none(db, &before) && late.all(db, &after) && late.all(db, &fresh), "{role}");
        w.reveal_history(&mut w.get(&g).unwrap(), &to(&[dave]), &PLAIN).unwrap();
        pull(&a, &w);
        f.sync(db);
        late.harvest(db, &g);
        assert!(late.all(db, &before), "{role}");
    }
}

/// Numbers that are the same in every run.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, n: u64) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) % n) as usize
    }
}
/// What a person should be able to read.
#[derive(Clone, Default)]
struct Expected {
    member: bool,
    known: BTreeSet<u64>,
}

// ts: SealedGroupModel › random add / remove / reveal / write sequences match the model
#[test]
fn random_membership_matches_the_model() {
    let (f, t) = crew(&["alice", "bob", "carol", "dave"]);
    for run in 0..12 {
        let (mut dice, name) = (Dice(run * 7919 + 1), format!("model-{run}"));
        let dbs: Vec<Db> = t.iter().map(|t| t.open_db(&name).unwrap()).collect();
        let g = sealed(&dbs[0], &[&t[1]], json!({ "n": 1 })).id;
        f.sync(&name);
        let mut epoch = 1;
        let mut model = vec![Expected::default(); 4];
        model[..2].iter_mut().for_each(|p| *p = Expected { member: true, known: [1].into() });
        let mut messages: Vec<(String, u64)> = vec![];
        let mut hoarders: Vec<Hoarder> = t.iter().map(|t| Hoarder::new(t)).collect();
        let mut done = vec![];
        for _ in 0..3 + dice.roll(10) {
            let (actor, target, kind) = (dice.roll(4), dice.roll(4), ["write", "add", "add from now", "remove", "reveal"][dice.roll(5)]);
            done.push((actor, kind, target));
            let db = &dbs[actor];
            // Nobody removes themselves here.
            if kind == "remove" && actor == target {
                continue;
            }
            if !model[actor].member {
                assert!(message(db, &g, "x").is_err() && db.get(&g).is_err(), "run {run}: {done:?}");
                continue;
            }
            let handed: Vec<u64> = (1..=epoch).rev().take_while(|e| model[actor].known.contains(e)).collect();
            let mut rotated = false;
            match kind {
                "write" => messages.push((message(db, &g, "x").unwrap(), epoch)),
                "remove" => {
                    remove(db, &g, &[&t[target]]);
                    rotated = std::mem::take(&mut model[target].member);
                }
                "add from now" => {
                    add(db, &g, &[&t[target]], &FROM_NOW);
                    rotated = !std::mem::replace(&mut model[target].member, true);
                }
                _ => {
                    if kind == "add" {
                        add(db, &g, &[&t[target]], &PLAIN);
                    } else {
                        db.reveal_history(&mut db.get(&g).unwrap(), &to(&[&t[target]]), &PLAIN).unwrap();
                    }
                    let p = &mut model[target];
                    if p.member != (kind == "add") {
                        p.member = true;
                        p.known.extend(handed);
                    }
                }
            }
            if rotated {
                epoch += 1;
                model.iter_mut().filter(|p| p.member).for_each(|p| _ = p.known.insert(epoch));
            }

            f.sync(&name);
            for (i, p) in model.iter().enumerate() {
                hoarders[i].harvest(&name, &g);
                let ids = seen(&dbs[i]);
                assert_eq!(ids.contains(&g), p.member, "run {run}, person {i}: {done:?}");
                for (m, e) in &messages {
                    let knows = p.known.contains(e);
                    assert_eq!(hoarders[i].all(&name, m), knows, "run {run}, person {i}, version {e}: {done:?}");
                    assert_eq!(ids.contains(m), p.member && knows, "run {run}, person {i}, version {e}: {done:?}");
                }
            }
        }
    }
}

// ts: SealedForkedCreate › stays readable and queryable on the writer, after a restart and on another device
#[test]
fn created_twice_at_the_same_time() {
    let (mut f, t) = crew(&["alice"]);
    let alice = &t[0];
    let phone = approved(&mut f, alice, alice, "phone");
    let (a, p) = (alice.open_db("outbox").unwrap(), phone.open_db("outbox").unwrap());
    let new = |id, n: &str| NewDoc {
        id: Some(id),
        assume_unique_id: true,
        readers: Some(vec![]),
        values: values(json!({ "n": n })),
        ..Default::default()
    };
    a.create_doc(new("status", "one")).unwrap();
    p.create_doc(new("status", "two")).unwrap();
    a.create_doc(new("first", "x")).unwrap();
    f.sync("outbox");
    assert_eq!(metas(&a, "status").iter().filter(|m| m.entry_type == "doc_create").count(), 2);
    p.create_doc(new("second", "y")).unwrap();
    f.sync("outbox");
    let cold = restarted(alice, &["outbox"]);
    let c = cold.open_db("outbox").unwrap();
    let n = field(&a, "status", "n");
    for db in [&a, &p, &c] {
        assert_eq!((seen(db), field(db, "status", "n")), (sorted(&["first", "second", "status"]), n.clone()));
    }
    c.change(&mut c.get("status").unwrap(), &[("state", json!("sent"))]).unwrap();
    pull(&p, &c);
    assert_eq!((field(&c, "status", "state"), field(&p, "status", "state")), (json!("sent"), json!("sent")));
}

// ts: SealedKeyIdAcrossDatabases › keeps each database's series apart
// ts: SealedKeyIdAcrossDatabases › lets a delegate read and write the owner's group while she has her own under the same id
#[test]
fn one_id_in_two_databases() {
    let (f, t) = crew(&["ada", "hedy"]);
    let [ada, hedy] = &t[..] else { unreachable!() };
    let (hers, own, there) = (ada.open_db("mbox_ada").unwrap(), hedy.open_db("mbox_hedy").unwrap(), hedy.open_db("mbox_ada").unwrap());
    let group = || NewDoc { id: Some("mgrp"), assume_unique_id: true, readers: Some(vec![]), ..Default::default() };
    hers.create_doc(group()).unwrap();
    let mail = message(&hers, "mgrp", "ada").unwrap();
    f.sync("mbox_ada");
    own.create_doc(group()).unwrap();
    let private = message(&own, "mgrp", "hedy").unwrap();
    assert!(seen(&there).is_empty());
    assert_eq!(text(&own, &private).as_deref(), Some("hedy"));
    message(&hers, "mgrp", "ada 2").unwrap();
    f.sync("mbox_ada");
    assert!(seen(&there).is_empty());
    assert!(why(message(&there, "mgrp", "x")).contains("not a member"));

    add(&hers, "mgrp", &[hedy], &PLAIN);
    f.sync("mbox_ada");
    assert_eq!(text(&there, &mail).as_deref(), Some("ada"));
    let by_her = message(&there, "mgrp", "from hedy").unwrap();
    f.sync("mbox_ada");
    assert_eq!(text(&hers, &by_her).as_deref(), Some("from hedy"));
    let more = message(&own, "mgrp", "own").unwrap();
    assert_eq!(text(&own, &more).as_deref(), Some("own"));
}

// ts: SealedRemovalReload › stays hidden when the removal or a later change first arrives in a fresh session
// ts: SealedRichTextReload › stays readable after two rich-text updates in separate sessions
// ts: SealedRichTextReload › stays readable when the next session first sees the rich-text entry in its open-time delta
#[test]
fn after_a_restart() {
    let (f, t) = crew(&["alice", "bob"]);
    let [alice, bob] = &t[..] else { unreachable!() };
    let a = alice.open_db("removal").unwrap();
    let doc = sealed(&a, &[bob], json!({ "v": 1 })).id;
    let is_shown = || {
        f.sync("removal");
        let again = restarted(bob, &["removal"]);
        let db = again.open_db("removal").unwrap();
        let shown = seen(&db).contains(&doc);
        assert_eq!(db.get(&doc).is_ok(), shown);
        shown
    };
    assert!(is_shown());
    remove(&a, &doc, &[bob]);
    a.change(&mut a.get(&doc).unwrap(), &[("v", json!(2))]).unwrap();
    assert!(!is_shown());
    a.change(&mut a.get(&doc).unwrap(), &[("v", json!(3))]).unwrap();
    assert!(!is_shown());

    let id = {
        let db = alice.open_db("probe").unwrap();
        let mut doc = sealed(&db, &[], json!({ "type": "probe", "n": 1 }));
        db.change(&mut doc, &[("n", json!(2))]).unwrap();
        doc.id
    };
    let mut last = restarted(alice, &["probe"]);
    for n in [3, 3, 4] {
        {
            let db = last.open_db("probe").unwrap();
            let mut doc = db.get(&id).unwrap();
            let update: DocumentUpdate = serde_json::from_value(json!({
                "set": { "n": n },
                "richText": [{ "path": ["body"], "baseHeads": doc.heads(), "spans": [
                    { "type": "block", "value": { "type": "paragraph", "attrs": {}, "parents": [] } },
                    { "type": "text", "value": "x" },
                ] }],
            }))
            .unwrap();
            db.update(&mut doc, update).unwrap();
        }
        last = restarted(&last, &["probe"]);
        let doc = last.open_db("probe").unwrap().get(&id).unwrap();
        assert_eq!(doc.get("n").unwrap(), Some(json!(n)));
        assert!(!doc.spans("body").unwrap().is_empty());
    }
}

// ts: SealedRecipientSameDevice › two addRecipients on the same document, started together, both land
// ts: SealedRecipientSameDevice › a recipient change and a field change, started together, both land
// ts: SealedRecipientSameDevice › both land
#[test]
fn changes_started_together() {
    let (f, t) = crew(&["alice", "bob", "carol"]);
    let [alice, bob, carol] = &t[..] else { unreachable!() };
    let (alice, others) = (&**alice, [to(&[bob]), to(&[carol])]);
    let a = alice.open_db("same").unwrap();
    for i in 0..5 {
        let id = sealed(&a, &[], json!({ "title": "team", "a": "", "b": "" })).id;
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|s| {
            for who in &others {
                s.spawn(|| {
                    let db = alice.open_db("same").unwrap();
                    let mut doc = db.get(&id).unwrap();
                    start.wait();
                    db.add_readers(&mut doc, who, &PLAIN).unwrap();
                });
            }
            for field in ["a", "b"] {
                let (id, start) = (&id, &start);
                s.spawn(move || {
                    let db = alice.open_db("same").unwrap();
                    let mut doc = db.get(id).unwrap();
                    start.wait();
                    db.change(&mut doc, &[(field, json!("done"))]).unwrap();
                });
            }
        });
        f.sync("same");
        for t in [bob, carol] {
            let db = t.open_db("same").unwrap();
            assert_eq!([field(&db, &id, "a"), field(&db, &id, "b")], ["done", "done"], "round {i}");
        }
        assert_eq!(prints(&newest(&a, &id)), keys_of(&[alice, bob, carol]));
    }
}

fn personal(db: &Db, kind: &str) -> String {
    let v = values(json!({ "form": "userdata", "type": kind, "schemaVersion": 1 }));
    db.create_doc(NewDoc { id_prefix: Some("wks"), readers: Some(vec![]), values: v, ..Default::default() }).unwrap().id
}

// ts: PersonalUserdirectoryDocuments › roams from one device of a person to another and stays unreadable for everyone else
// ts: PersonalUserdirectoryDocuments › lets the owner delete their own document, unlike a userkey document
// ts: SealedVisibilityAfterUserKey › shows the person's sealed documents once the device can open them
// ts: SealedRecheckWarmOpen › opens userdirectory from a cache that counts unreadable sealed documents
#[test]
fn documents_of_a_person() {
    let (mut f, t) = crew(&["alice", "bob"]);
    let [alice, bob] = &t[..] else { unreachable!() };
    let [a, b] = [alice, bob].map(|t| t.open_db(UD).unwrap());
    let (hers, his) = (personal(&a, "workspace"), personal(&b, "workspace"));
    f.sync(UD);
    let hidden = |t: &Tenant| {
        let again = restarted(t, &[]);
        let db = again.open_db(UD).unwrap();
        let hidden: BTreeSet<String> = db.unreadable(&["wks"]).unwrap().into_iter().map(|d| d.id).collect();
        hidden
    };
    assert_eq!(hidden(bob), [hers.clone()].into());

    // A new device sees them once it has the person's key.
    let phone = f.device(alice, "phone");
    f.sync_all();
    assert_ne!(settle(&phone), State::Approved);
    let p = phone.open_db(UD).unwrap();
    assert!(p.doc_ids(&["wks"]).unwrap().is_empty() && hidden(&phone).len() == 2);
    settle(alice);
    let row = alice.pending_user_key_devices().unwrap().remove(0);
    alice.approve_device(&row.fingerprint).unwrap();
    f.sync(UD);
    settle(&phone);
    assert_eq!(p.doc_ids(&["wks"]).unwrap(), [hers.as_str()]);
    assert_eq!(hidden(&phone), [his].into());

    p.change(&mut p.get(&hers).unwrap(), &[("tabs", json!({ "tab1": { "name": "Workspace 1" } }))]).unwrap();
    f.sync(UD);
    assert_eq!(field(&a, &hers, "tabs")["tab1"]["name"], "Workspace 1");
    is_hidden(&b, &hers);
    assert!(b.delete(&hers).is_err());
    a.delete(&hers).unwrap();
    f.sync(UD);
    assert!(p.doc_ids(&["wks"]).unwrap().is_empty());
}

// ts: UserKeyScanSkipsSealed › skips sealed documents and documents without a create entry
// ts: SealedUnwrapKeysCache › opens every document with one key lookup
// ts: SealedUnwrapKeysCache › looks the keys up again when the user directory changed
#[test]
fn keys_are_looked_up_once() {
    let (mut f, t) = crew(&["alice", "bob"]);
    let [alice, bob] = &t[..] else { unreachable!() };
    personal(&alice.open_db(UD).unwrap(), "x");
    let dave = f.person("dave", "laptop");
    f.sync_all();
    let fresh = restarted(bob, &[]);
    assert!(fresh.user_key_doc(&dave.user().username).unwrap().is_none());
    assert_eq!(fresh.sealed_work(), (0, 0));

    let a = alice.open_db("mail").unwrap();
    for n in 0..20 {
        sealed(&a, &[bob], json!({ "n": n }));
    }
    f.sync("mail");
    let fresh = restarted(bob, &["mail"]);
    let db = fresh.open_db("mail").unwrap();
    let ids = seen(&db);
    assert_eq!(ids.len(), 20);
    ids.iter().for_each(|id| assert!(field(&db, id, "n").is_number()));
    assert_eq!(fresh.sealed_work(), (1, 20));
    // Creating it opens its own block.
    personal(&fresh.open_db(UD).unwrap(), "y");
    assert_eq!((seen(&db).len(), fresh.sealed_work()), (20, (2, 21)));
}

// ts: SealedRecipientNetworkSync › writes a recipient block wrapping only the author
// ts: SealedRecipientNetworkSync › the local entry verifies before any network hop
#[test]
fn values_and_signatures() {
    let (_f, t) = crew(&["karsten", "jane", "gateway"]);
    let [karsten, jane, gateway] = &t[..] else { unreachable!() };
    let db = karsten.open_db("teamedit").unwrap();
    let doc = sealed(&db, &[], json!({ "title": "self-sealed" }));
    assert_eq!(prints(&newest(&db, &doc.id)), keys_of(&[karsten]));
    let id = metas(&db, &doc.id)[0].id.clone();
    db.store().get(&[id]).unwrap()[0].verify().unwrap();

    let sealed = karsten.seal_value(b"secret", &to(&[gateway]), &PLAIN).unwrap();
    assert_eq!(sealed["to"].as_array().unwrap().len(), 2);
    assert!(!sealed.to_string().contains("gateway") && !sealed.to_string().contains("karsten"));
    for t in [karsten, gateway] {
        assert_eq!(t.open_value(&sealed).unwrap().unwrap(), b"secret");
    }
    assert_eq!(jane.open_value(&sealed).unwrap(), None);
    assert_eq!(karsten.open_value(&json!({ "v": 1, "ciphertext": "x" })).unwrap(), None);
    let mut damaged = sealed.clone();
    damaged["ciphertext"] = Value::from("AAAA");
    assert_eq!(karsten.open_value(&damaged).unwrap(), None);
    let strict = mindoodb_core::sealed::ReaderOptions { strict: true, ..PLAIN };
    assert!(why(karsten.seal_value(b"x", &[Reader::from("cn=nobody/o=testtenant")], &strict)).contains("could not be resolved"));
}
