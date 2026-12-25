//! What people let their colleagues do in their databases, on a real server. Ported from
//! PersonalDelegationHttp and PersonalDelegationMatrix.
use mindoodb_core::db::NewDoc;
use mindoodb_core::personal::PersonalRights;
use mindoodb_core::sealed::{Reader, ReaderOptions};
use mindoodb_core::shares::{Delegate, PublishedKey, PublishedKeys, Right};
use mindoodb_core::transfer::{Outcome, Peer};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[path = "../../core/tests/common/mod.rs"]
mod common;
#[path = "../../core/tests/common/crew.rs"]
mod crew;
#[path = "common/net.rs"]
mod net;
use common::*;
use net::*;

fn may(who: &Member, rights: &[(&str, Right)]) -> Delegate {
    Delegate { grant: who.grant.clone(), rights: rights.iter().map(|(p, r)| (p.to_string(), *r)).collect() }
}
fn for_group(group: &str, v: Value) -> NewDoc<'_> {
    NewDoc { group: Some(group), values: values(v), ..Default::default() }
}
fn for_readers(readers: &[&str], v: Value) -> NewDoc<'static> {
    NewDoc { readers: Some(readers.iter().map(|r| Reader::from(*r)).collect()), values: values(v), ..Default::default() }
}
fn for_key(pem: &str, prefix: &'static str, v: Value) -> NewDoc<'static> {
    let readers = Some(vec![Reader::Key { pem: pem.into(), label: "deposit".into() }]);
    NewDoc { readers, without_me: true, id_prefix: Some(prefix), values: values(v), ..Default::default() }
}
fn all_say(o: &Outcome, text: &str) -> bool {
    !o.rejected.is_empty() && o.rejected.iter().all(|r| r.reason.contains(text))
}

struct Pair {
    net: Net,
    jane: Member,
    karsten: Member,
}
impl Pair {
    fn new() -> Self {
        let net = Net::new();
        let (jane, karsten) = (net.join("jane"), net.join("karsten"));
        net.tell(&[&jane, &karsten]);
        Self { net, jane, karsten }
    }
    fn janes(&self, prefix: &str) -> String {
        format!("{prefix}{}", self.jane.grant)
    }
    fn share(&self, rights: &[(&str, Right)]) {
        self.jane.t.share(None, Some(vec![may(&self.karsten, rights)])).unwrap();
        self.known();
    }
    fn known(&self) {
        self.jane.push(UD);
        self.karsten.pull(UD).unwrap();
    }
}

// ts: PersonalDelegationHttp › read, edit and removal: the server follows Jane's record
#[test]
fn read_edit_removed() {
    let p = Pair::new();
    let db = p.janes("mmail_");
    let mine = p.jane.make(&db, for_readers(&[], json!({ "subject": "Jane's own" })));
    p.jane.send(&db);
    assert!(p.karsten.shut_out(&db));

    p.share(&[("mmail_", Right::Read)]);
    let given = p.karsten.t.shares_for(&p.karsten.grant).unwrap();
    assert_eq!(given.iter().map(|s| &s.grant).collect::<Vec<_>>(), [&p.jane.grant]);
    p.karsten.pull(&db).unwrap();
    // Keys come from the group, not from the record.
    assert!(!p.karsten.ids(&db).contains(&mine) && p.karsten.entries(&db, &mine) == 1);
    p.karsten.make(&db, for_readers(&[&p.jane.name], json!({ "subject": "from the delegate" })));
    assert!(all_say(&p.karsten.push(&db), "but not write it"));

    p.share(&[("mmail_", Right::Edit)]);
    p.karsten.send(&db);
    assert!(p.karsten.shut_out(&p.janes("mcal_")));

    p.jane.t.share(None, Some(vec![])).unwrap();
    p.known();
    assert!(p.karsten.shut_out(&db));
}

// ts: PersonalDelegationHttp › edit delegates cannot change account groups or deposit keys; the owner can
#[test]
fn keys_are_the_owners() {
    let p = Pair::new();
    let db = p.janes("mmail_");
    let hers = p.jane.db(&db);
    let named = |id: &'static str, new: NewDoc<'static>| NewDoc { id: Some(id), assume_unique_id: true, ..new };
    let group = p.jane.make(&db, named("mgrp_0123456789abcdef", for_readers(&[&p.karsten.name], json!({ "form": "mailboxgroup" }))));
    let key = hers.create_deposit_key(&group).unwrap();
    let old = p.jane.make(&db, named("mgrp_old", for_readers(&[], json!({ "form": "mailboxgroup" }))));
    hers.delete(&old).unwrap();
    p.jane.send(&db);
    p.share(&[("mmail_", Right::Edit)]);

    p.karsten.pull(&db).unwrap();
    let his = p.karsten.db(&db);
    his.change(&mut his.get(&group).unwrap(), &[("rights", json!({ "cn=stranger": "edit" }))]).unwrap();
    his.create_deposit_key(&group).unwrap();
    p.karsten.make(&db, named("cgrp_planted", for_readers(&[], json!({}))));
    his.delete(&key.doc_id).unwrap();
    let memo = p.karsten.make(&db, for_readers(&[&p.jane.name], json!({ "subject": "by the delegate" })));
    let out = p.karsten.push(&db);
    assert!(out.rejected.len() == 4 && all_say(&out, "may not write mgrp_, cgrp_, kgrp_, dkey_ documents"), "{out:?}");
    p.karsten.make(&db, purge_request(&[&old]));
    assert!(reasons(&p.karsten.push(&db)).iter().any(|r| r.contains("a delegate cannot purge mgrp_old")));

    p.jane.pull(&db).unwrap();
    let mut seen = hers.get(&group).unwrap();
    assert!(seen.to_json().unwrap()["rights"].is_null() && p.jane.read(&db, &memo)["subject"] == "by the delegate");
    assert_eq!(hers.deposit_keys(Some(&group)).unwrap().iter().map(|k| &k.doc_id).collect::<Vec<_>>(), [&key.doc_id]);
    assert!(!p.jane.ids(&db).contains(&"cgrp_planted".to_string()));
    hers.change(&mut seen, &[("rights", json!({ "karsten": "edit" }))]).unwrap();
    hers.create_deposit_key(&group).unwrap();
    hers.request_purge(&[&old]).unwrap();
    p.jane.send(&db);
}

// ts: PersonalDelegationHttp › a record that someone else publishes for Jane counts for nothing
#[test]
fn forged_shares() {
    let p = Pair::new();
    let v = json!({ "form": "personalshares", "grant": p.jane.grant, "revision": 99, "depositKeys": {}, "writtenAt": 1,
        "delegates": [{ "grant": p.karsten.grant, "rights": { "mmail_": "edit" } }] });
    p.karsten.make(UD, NewDoc { id_prefix: Some("pbox"), key_id: Some("$publicinfos"), values: values(v), ..Default::default() });
    p.karsten.push(UD);
    p.net.push_directory();
    assert!(p.net.host.personal_shares(&p.jane.grant).unwrap().is_none());
    assert!(p.karsten.shut_out(&p.janes("mmail_")));
}

// ts: PersonalDelegationHttp › send on behalf: only sending jobs in the outbox, nothing else
#[test]
fn sending_for_her() {
    let p = Pair::new();
    p.share(&[("mmailout_", Right::Send)]);
    let db = p.janes("mmailout_");
    p.karsten.pull(&db).unwrap();
    let new = |prefix| NewDoc { id_prefix: Some(prefix), ..for_readers(&[&p.jane.name], json!({ "type": prefix })) };
    p.karsten.make(&db, new("mout"));
    p.karsten.send(&db);
    p.karsten.make(&db, new("mauto"));
    assert!(all_say(&p.karsten.push(&db), "may only write mout_ documents"));
    assert!(p.karsten.shut_out(&p.janes("mmail_")));
}

// ts: PersonalDelegationHttp › mailDelegation "off" ignores the records
// ts: PersonalDelegationHttp › mailDelegation "rules": only delegates a doc_read allow rule matches
#[test]
fn what_the_tenant_allows() {
    let p = Pair::new();
    let db = p.janes("mmail_");
    p.share(&[("mmail_", Right::Read)]);
    assert!(!p.karsten.shut_out(&db));
    p.net.policy(json!({ "disableAllAccessChecksAndPolicies": true, "mailDelegation": "off" }));
    p.net.push_directory();
    assert!(p.karsten.shut_out(&db));
    // With access control off no rule matches.
    p.net.policy(json!({ "disableAllAccessChecksAndPolicies": false, "mailDelegation": "rules" }));
    p.net.push_directory();
    assert!(p.karsten.shut_out(&db));
    p.net.rule("delegates_read_mail", "doc_read", "mmail_*", false, &p.karsten);
    p.net.push_directory();
    assert!(!p.karsten.shut_out(&db));
}

// ts: PersonalDelegationHttp › calendar (mcal_) takes invitation requests, contacts (mcon_) no deposits
#[test]
fn invitations() {
    let p = Pair::new();
    let gateway = p.net.service("mail-gateway", PersonalRights { deposit: Some(&["mmail_", "mcal_", "mcon_"]), ..Default::default() });
    p.net.tell(&[&p.jane, &p.karsten]);
    let db = p.janes("mcal_");
    let invitation = gateway.make(&db, sealed_for(&[&p.jane.name], "cinv", json!({ "type": "invitation" })));
    gateway.make(&db, sealed_for(&[&p.jane.name], "event", json!({ "type": "event" })));
    let out = gateway.push(&db);
    assert!(all_say(&out, "must start with \"cinv_\"") && out.rejected.iter().all(|r| r.id.starts_with("event_")));
    p.jane.pull(&db).unwrap();
    assert_eq!(p.jane.ids(&db), [invitation]);
    p.karsten.make(&db, sealed_for(&[&p.jane.name], "cinv", json!({ "type": "invitation" })));
    p.karsten.send(&db);
    assert!(why(p.karsten.t.open_db(&p.janes("mcon_"))).contains("another person"));
}

// ts: PersonalDelegationHttp › deposit keys: the gateway seals to Jane's published key, her delegate reads the delivery
#[test]
fn delivered_for_two() {
    let p = Pair::new();
    let gateway = p.net.service("mail-gateway", PersonalRights { deposit: Some(&["mmail_"]), ..Default::default() });
    p.net.tell(&[&p.jane, &p.karsten]);
    let db = p.janes("mmail_");
    let group = p.jane.make(&db, for_readers(&[&p.karsten.name], json!({ "name": "Mailbox" })));
    let key = p.jane.db(&db).create_deposit_key(&group).unwrap();
    p.jane.send(&db);
    let published = PublishedKey { public_key: key.public_key, fingerprint: key.fingerprint.clone() };
    let keys = PublishedKeys::from([("mmail_".into(), published)]);
    p.jane.t.share(Some(keys), Some(vec![may(&p.karsten, &[("mmail_", Right::Read)])])).unwrap();
    p.known();
    gateway.pull(UD).unwrap();
    let found = gateway.t.personal_shares(&p.jane.grant).unwrap().unwrap().deposit_keys.remove("mmail_").unwrap();
    assert_eq!(found.fingerprint, key.fingerprint);
    let memo = gateway.make(&db, for_key(&found.public_key, "memo", json!({ "subject": "for the mailbox" })));
    gateway.send(&db);
    for m in [&p.jane, &p.karsten] {
        m.pull(&db).unwrap();
        assert_eq!(m.read(&db, &memo)["subject"], "for the mailbox");
    }
    assert!(!p.net.has_text("for the mailbox"));
}

// ---- PersonalDelegationMatrix.test.ts: what everyone sees after each step

const KINDS: [&str; 2] = ["mmail_", "mcal_"];
const MAIL: usize = 0;
const CALENDAR: usize = 1;
const JANE: usize = 0;
const BOB: usize = 1;
const CAROL: usize = 2;
const GATEWAY: usize = 4;

struct Written {
    marker: String,
    author: usize,
    kind: usize,
    step: usize,
    /// When the key it was sealed for was made.
    key_step: Option<usize>,
    accepted: bool,
}
#[derive(Clone, Copy, Default)]
struct Membership {
    right: Option<Right>,
    member: bool,
    joined: usize,
    without_history: bool,
}
#[derive(Clone)]
struct Key {
    public: PublishedKey,
    step: usize,
}
struct World {
    net: Net,
    /// Jane, Bob, Carol, Eve and the gateway.
    all: Vec<Member>,
    step: usize,
    count: usize,
    written: Vec<Written>,
    members: BTreeMap<(usize, usize), Membership>,
    groups: Vec<String>,
    keys: Vec<Key>,
}
impl World {
    fn new() -> Self {
        let net = Net::new();
        let mut all: Vec<Member> = ["jane", "bob", "carol", "eve"].iter().map(|n| net.join(n)).collect();
        all.push(net.service("mail-gateway", PersonalRights { deposit: Some(&KINDS), ..Default::default() }));
        net.tell(&all.iter().collect::<Vec<_>>());
        let members = [BOB, CAROL].into_iter().flat_map(|w| [MAIL, CALENDAR].map(|k| ((w, k), Membership::default()))).collect();
        let mut w = Self { net, all, step: 0, count: 0, written: vec![], members, groups: vec![], keys: vec![] };
        for kind in [MAIL, CALENDAR] {
            let group = w.all[JANE].make(&w.db(kind), for_readers(&[], json!({ "name": "group" })));
            w.groups.push(group);
            let key = w.make_key(kind);
            w.keys.push(key);
            w.all[JANE].send(&w.db(kind));
        }
        w.publish();
        w
    }
    fn db(&self, kind: usize) -> String {
        format!("{}{}", KINDS[kind], self.all[JANE].grant)
    }
    fn make_key(&self, kind: usize) -> Key {
        let k = self.all[JANE].db(&self.db(kind)).create_deposit_key(&self.groups[kind]).unwrap();
        Key { public: PublishedKey { public_key: k.public_key, fingerprint: k.fingerprint }, step: self.step }
    }
    fn publish(&self) {
        let of = |who: usize| {
            let rights: Vec<_> = [MAIL, CALENDAR].iter().filter_map(|k| Some((KINDS[*k], self.members[&(who, *k)].right?))).collect();
            may(&self.all[who], &rights)
        };
        let delegates = [BOB, CAROL].map(of).into_iter().filter(|d| !d.rights.is_empty()).collect();
        let keys = [MAIL, CALENDAR].map(|k| (KINDS[k].to_string(), self.keys[k].public.clone()));
        self.all[JANE].t.share(Some(keys.into()), Some(delegates)).unwrap();
        self.all[JANE].push(UD);
        self.all[1..].iter().for_each(|m| _ = m.pull(UD).unwrap());
    }
    fn grant_from(&mut self, who: usize, kind: usize, right: Right, without_history: bool) {
        let db = self.db(kind);
        if !self.members[&(who, kind)].member {
            {
                let hers = self.all[JANE].db(&db);
                let o = ReaderOptions { without_history, ..Default::default() };
                hers.add_readers(&mut hers.get(&self.groups[kind]).unwrap(), &[Reader::from(&self.all[who].name)], &o).unwrap();
            }
            self.members.insert((who, kind), Membership { right: None, member: true, joined: self.step, without_history });
            if without_history {
                self.keys[kind] = self.make_key(kind);
            }
        }
        self.members.get_mut(&(who, kind)).unwrap().right = Some(right);
        self.all[JANE].send(&db);
        self.publish();
    }
    fn grant(&mut self, who: usize, kind: usize, right: Right) {
        self.grant_from(who, kind, right, false)
    }
    fn revoke(&mut self, who: usize, kind: usize) {
        let db = self.db(kind);
        {
            let hers = self.all[JANE].db(&db);
            let gone = [Reader::from(&self.all[who].name)];
            let out = hers.remove_readers(&mut hers.get(&self.groups[kind]).unwrap(), &gone, &Default::default()).unwrap();
            assert!(out.rotated);
        }
        self.keys[kind] = self.make_key(kind);
        self.members.insert((who, kind), Membership::default());
        self.all[JANE].send(&db);
        self.publish();
    }
    fn marker(&mut self, author: usize, kind: usize, key_step: Option<usize>) -> String {
        self.count += 1;
        let marker = format!("MKR-{}-{author}-{kind}-{}", self.step, self.count);
        self.written.push(Written { marker: marker.clone(), author, kind, step: self.step, key_step, accepted: false });
        marker
    }
    fn write_offline(&mut self, who: usize, kind: usize) -> anyhow::Result<()> {
        let db = self.db(kind);
        if who != JANE {
            _ = self.all[who].pull(&db);
        }
        let marker = self.marker(who, kind, None);
        let made = self.all[who].t.open_db(&db).and_then(|d| d.create_doc(for_group(&self.groups[kind], json!({ "marker": marker }))));
        if made.is_err() {
            self.written.pop();
        }
        made.map(drop)
    }
    /// Sends the last document of somebody.
    fn go_online(&mut self, who: usize, kind: usize) {
        let out = self.all[who].push(&self.db(kind));
        self.written.iter_mut().rfind(|w| w.author == who).unwrap().accepted = out.rejected.is_empty();
    }
    fn write(&mut self, who: usize, kind: usize) {
        self.write_offline(who, kind).unwrap();
        self.go_online(who, kind);
    }
    fn deliver_with(&mut self, kind: usize, key: &Key) {
        let marker = self.marker(GATEWAY, kind, Some(key.step));
        let prefix = ["memo", "cinv"][kind];
        self.all[GATEWAY].make(&self.db(kind), for_key(&key.public.public_key, prefix, json!({ "marker": marker })));
        self.go_online(GATEWAY, kind);
        assert!(self.written.last().unwrap().accepted);
    }
    fn deliver(&mut self, kind: usize) {
        let shares = self.all[GATEWAY].t.personal_shares(&self.all[JANE].grant).unwrap().unwrap();
        let key = self.keys[kind].clone();
        assert_eq!(shares.deposit_keys[KINDS[kind]], key.public);
        self.deliver_with(kind, &key);
    }
    fn expected(&self, who: usize, kind: usize) -> Vec<String> {
        let m = self.members.get(&(who, kind)).copied().unwrap_or_default();
        let sees = |w: &&Written| match who {
            JANE => w.accepted,
            _ if m.right.is_none() || !m.member => false,
            // What the server refused stays with them as long as they can read the group.
            _ if !w.accepted => w.author == who,
            _ => !m.without_history || w.key_step.unwrap_or(w.step) >= m.joined,
        };
        let mut all: Vec<String> = self.written.iter().filter(|w| w.kind == kind).filter(sees).map(|w| w.marker.clone()).collect();
        all.sort();
        all
    }
    fn check(&mut self) {
        for (who, m) in self.all.iter().enumerate() {
            for kind in [MAIL, CALENDAR] {
                _ = m.pull(&self.db(kind));
                assert_eq!(markers(m, &self.db(kind)), self.expected(who, kind), "step {}: {} {}", self.step, m.name, KINDS[kind]);
            }
        }
        self.step += 1;
    }
    fn done(&self) {
        assert!(!self.net.has_text("MKR-"));
    }
    /// One more device that somebody added on their own.
    fn certified(&self, who: usize) -> Member {
        let owner = &self.all[who];
        self.net.host.set_device_self_grant(admin(), &owner.name, owner.t.device_self_grant_key().unwrap().as_deref()).unwrap();
        self.net.tell(&[owner]);
        let id = self.net.device_id(owner.name.clone());
        let keys = id.to_public();
        owner.t.certify_device(&keys.user_signing_public_key, &keys.user_encryption_public_key, Some("Tablet")).unwrap();
        assert!(owner.push(UD).rejected.is_empty());
        self.net.member_of(&id, false)
    }
}
fn markers(m: &Member, db: &str) -> Vec<String> {
    let Ok(db) = m.t.open_db(db) else { return vec![] };
    let read = |id: &String| db.get(id).ok()?.to_json().ok()?["marker"].as_str().map(String::from);
    let mut all: Vec<String> = db.doc_ids(&[]).unwrap().iter().filter_map(read).collect();
    all.sort();
    all
}
/// Also when the database cannot be opened any more.
fn is_empty(m: &Member, db: &str) -> bool {
    m.t.store(db, mindoodb_core::tenant::Kind::Docs).unwrap().lock().unwrap().count().unwrap() == 0
}

// ts: PersonalDelegationMatrix › read: the delegate reads Jane's and delivered documents, cannot write
#[test]
fn matrix_read() {
    let mut w = World::new();
    w.write(JANE, MAIL);
    w.deliver(MAIL);
    w.check();
    w.grant(BOB, MAIL, Right::Read);
    w.check();
    w.deliver(MAIL);
    w.write(BOB, MAIL);
    assert!(!w.written.last().unwrap().accepted);
    w.check();
    w.done();
}

// ts: PersonalDelegationMatrix › history none: only what comes after joining, also for deliveries
#[test]
fn matrix_without_history() {
    let mut w = World::new();
    w.write(JANE, MAIL);
    w.deliver(MAIL);
    w.check();
    w.grant_from(BOB, MAIL, Right::Read, true);
    w.check();
    w.write(JANE, MAIL);
    w.deliver(MAIL);
    assert_eq!(w.expected(BOB, MAIL).len(), 2);
    w.check();
    w.done();
}

// ts: PersonalDelegationMatrix › edit, then back to read: writes are accepted only while editing
#[test]
fn matrix_edit() {
    let mut w = World::new();
    w.grant(BOB, MAIL, Right::Edit);
    w.check();
    w.write(BOB, MAIL);
    assert!(w.written.last().unwrap().accepted);
    w.check();
    w.members.get_mut(&(BOB, MAIL)).unwrap().right = Some(Right::Read);
    w.publish();
    w.check();
    w.write(BOB, MAIL);
    assert!(!w.written.last().unwrap().accepted);
    w.check();
    w.done();
}

// ts: PersonalDelegationMatrix › removal: everything disappears for the delegate, also deliveries to the old key
#[test]
fn matrix_removed() {
    let mut w = World::new();
    w.grant(BOB, MAIL, Right::Read);
    w.write(JANE, MAIL);
    w.deliver(MAIL);
    w.check();
    let old = w.keys[MAIL].clone();
    w.revoke(BOB, MAIL);
    // A gateway that has not seen the new record yet.
    w.deliver_with(MAIL, &old);
    w.deliver(MAIL);
    w.write(JANE, MAIL);
    w.check();
    assert!(is_empty(&w.all[BOB], &w.db(MAIL)));
    w.check();
    w.done();
}

// ts: PersonalDelegationMatrix › removed and added again with the history: everything readable again
#[test]
fn matrix_added_again() {
    let mut w = World::new();
    w.grant(BOB, MAIL, Right::Read);
    w.write(JANE, MAIL);
    w.check();
    w.revoke(BOB, MAIL);
    w.write(JANE, MAIL);
    w.deliver(MAIL);
    w.check();
    w.grant(BOB, MAIL, Right::Read);
    assert_eq!(w.expected(BOB, MAIL).len(), 3);
    w.check();
    w.done();
}

// ts: PersonalDelegationMatrix › an offline write pushed after the right was taken away is refused
#[test]
fn matrix_offline() {
    let mut w = World::new();
    w.grant(BOB, MAIL, Right::Edit);
    w.check();
    w.write_offline(BOB, MAIL).unwrap();
    w.check();
    w.revoke(BOB, MAIL);
    w.go_online(BOB, MAIL);
    assert!(!w.written.last().unwrap().accepted);
    w.check();
    w.done();
}

// ts: PersonalDelegationMatrix › calendar only: the delegate sees requests and appointments, not the mailbox
#[test]
fn matrix_calendar() {
    let mut w = World::new();
    w.grant(CAROL, CALENDAR, Right::Edit);
    w.write(JANE, MAIL);
    w.deliver(MAIL);
    w.deliver(CALENDAR);
    w.check();
    w.write(CAROL, CALENDAR);
    assert!(w.write_offline(CAROL, MAIL).is_err());
    w.check();
    w.revoke(CAROL, CALENDAR);
    w.check();
    w.done();
}

// ts: PersonalDelegationMatrix › a device the delegate certified themselves gets the same rights, and loses them with the delegation
#[test]
fn matrix_certified() {
    let mut w = World::new();
    w.grant(BOB, MAIL, Right::Edit);
    w.write(JANE, MAIL);
    w.deliver(MAIL);
    w.check();
    let (tablet, db) = (w.certified(BOB), w.db(MAIL));
    tablet.pull(&db).unwrap();
    assert_eq!(markers(&tablet, &db), w.expected(BOB, MAIL));
    let marker = w.marker(BOB, MAIL, None);
    tablet.make(&db, for_group(&w.groups[MAIL], json!({ "marker": marker })));
    tablet.send(&db);
    w.written.last_mut().unwrap().accepted = true;
    w.revoke(BOB, MAIL);
    tablet.pull(UD).unwrap();
    assert!(denied(tablet.pull(&db)));
    assert!(is_empty(&tablet, &db));
    // What it wrote while it was allowed is readable, once Jane knows of the device.
    w.net.tell(&[&w.all[JANE]]);
    w.check();
    w.done();
}

// ts: PersonalDelegationMatrix › a withdrawn device certificate ends the device's access while the delegation stays
#[test]
fn matrix_certificate_withdrawn() {
    let mut w = World::new();
    w.grant(BOB, MAIL, Right::Edit);
    w.deliver(MAIL);
    w.check();
    let (tablet, db) = (w.certified(BOB), w.db(MAIL));
    tablet.pull(&db).unwrap();
    assert!(!is_empty(&tablet, &db));
    let print = mindoodb_core::crypto::fingerprint(&tablet.key.signing_public_pem);
    assert_eq!(w.all[BOB].t.withdraw_certificate(&print).unwrap(), 1);
    assert!(w.all[BOB].push(UD).rejected.is_empty());
    // No device of Bob's any more: it cannot even sign in, for any database.
    assert!(tablet.pull(UD).is_err() && tablet.pull(&db).is_err());
    let login = mindoodb_core::HttpClient::login(&w.net.url, T, &db, &tablet.key);
    assert!(login.and_then(|h| h.has(&["x".into()])).is_err());
    w.check();
    w.done();
}

// ts: PersonalDelegationMatrix › two delegates, one removed: the other keeps reading
#[test]
fn matrix_two() {
    let mut w = World::new();
    w.grant(BOB, MAIL, Right::Read);
    w.grant(CAROL, MAIL, Right::Edit);
    w.deliver(MAIL);
    w.check();
    w.revoke(BOB, MAIL);
    w.deliver(MAIL);
    w.write(CAROL, MAIL);
    assert!(w.written.last().unwrap().accepted);
    w.check();
    w.done();
}
