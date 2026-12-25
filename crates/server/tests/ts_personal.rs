//! Databases of one person or team on a real server. Ported from DocDepositHttp and
//! TeamMailboxHttp.
use mdb_server::mail::Counters;
use mindoodb_core::db::NewDoc;
use mindoodb_core::files::NewFile;
use mindoodb_core::personal::{Access, MailLimits, Mode, PersonalRights};
use mindoodb_core::rights::Rule;
use mindoodb_core::sealed::Reader;
use mindoodb_core::shares::{PublishedKey, PublishedKeys};
use mindoodb_core::transfer::{Class, Options, Peer};
use serde_json::{json, Value};

#[path = "../../core/tests/common/mod.rs"]
mod common;
#[path = "../../core/tests/common/crew.rs"]
mod crew;
#[path = "common/net.rs"]
mod net;
use common::*;
use net::*;

/// Outside the built-in kinds of personal databases.
const BOX: &str = "mailbox_jane";

struct Office {
    net: Net,
    karsten: Member,
    jane: Member,
    gateway: Member,
}
impl Office {
    fn new(gateway: PersonalRights) -> Self {
        let net = Net::new();
        let (karsten, jane, gateway) = (net.join("karsten"), net.join("jane"), net.service("mail-gateway", gateway));
        let new = Self { net, karsten, jane, gateway };
        new.tell();
        new
    }
    fn plain() -> Self {
        Self::new(PersonalRights::default())
    }
    /// The gateway may drop mail, and read what is to be sent.
    fn with_gateway() -> Self {
        Self::new(PersonalRights { deposit: Some(&["mmail_"]), access: Some(&["mmailout_"]), ..Default::default() })
    }
    /// Without the built-in kinds: rules say who reads and who drops.
    fn by_rules() -> Self {
        let o = Self::plain();
        o.net.policy(json!({ "disableAllAccessChecksAndPolicies": false }));
        o.net.host.set_policy(admin(), Some(BOX), &[("denyDocRead", json!(true))]).unwrap();
        o.net.rule("jane_reads_her_mail", "doc_read", BOX, false, &o.jane);
        let r = Rule { id: "gateway_deposits_mail", op: "doc_deposit", db: "mailbox_*", users: &[&o.gateway.name], ..Default::default() };
        o.net.host.set_rule(admin(), &Rule { max_recipients: Some(1), ..r }).unwrap();
        o.tell();
        o
    }
    fn tell(&self) {
        self.net.tell(&[&self.karsten, &self.jane, &self.gateway]);
    }
    fn policy(&self, v: Value) {
        self.net.policy(v);
        self.tell();
    }
    fn janes(&self, prefix: &str) -> String {
        format!("{prefix}{}", self.jane.grant)
    }
}
fn all_say(found: &[&str], text: &str) -> bool {
    !found.is_empty() && found.iter().all(|r| r.contains(text))
}

// ts: DocDepositHttp › the gateway deposits a sealed document with an attachment; Jane reads it, the gateway cannot read back
#[test]
fn delivered_not_read() {
    let o = Office::by_rules();
    let doc = o.gateway.make(BOX, mail(&o.jane.name, "Hello Jane"));
    let out = o.gateway.push(BOX);
    assert!(out.rejected.is_empty() && out.transferred == 1);
    assert_eq!(reasons(&o.gateway.push_files(BOX)), Vec::<&str>::new());

    let remote = o.gateway.at(BOX);
    assert!(denied(remote.scan(None, 10)) && denied(remote.head()) && denied(remote.bloom()));
    let metas = o.gateway.db(BOX).store().doc_metas(&doc).unwrap();
    assert!(denied(remote.get(&metas)) && denied(o.gateway.files_at(BOX).scan(None, 10)));
    assert!(denied(o.gateway.pull(BOX)));

    o.jane.pull_all(BOX);
    let got = o.jane.db(BOX).get(&doc).unwrap();
    assert!(got.is_sealed() && o.jane.read(BOX, &doc)["subject"] == "Hello Jane");
    let file = got.attachments().unwrap().remove(0);
    assert_eq!(file.file_name, "invoice.pdf");
    assert_eq!(o.jane.db(BOX).read_attachment(&got, &file.attachment_id).unwrap(), b"PDF bytes");

    let other = o.net.service("someone", Default::default());
    assert!(why(other.t.open_db(BOX)).contains("does not have read access"));
}

// ts: DocDepositHttp › only sealed creates within the recipient bound pass; changes, other keys and too many readers are refused
#[test]
fn only_new_sealed_ones() {
    let o = Office::by_rules();
    let db = o.gateway.db(BOX);
    let mut doc = db.create_doc(mail(&o.jane.name, "Hello Jane")).unwrap();
    db.change(&mut doc, &[("subject", json!("rewritten"))]).unwrap();
    o.gateway.make(BOX, NewDoc { key_id: Some("$publicinfos"), values: values(json!({ "subject": "plain" })), ..Default::default() });
    o.gateway.make(BOX, sealed_for(&[&o.jane.name, &o.karsten.name], "memo", json!({ "subject": "two readers" })));
    let out = o.gateway.push(BOX);
    assert!(out.rejected.len() == 3 && out.rejected.iter().all(|r| r.class == Class::Policy));
    for why in ["not push doc_change", "sealed with their own key", "1 to 1 recipient wraps (has 2)"] {
        assert!(reasons(&out).iter().any(|r| r.contains(why)), "{why}: {out:?}");
    }
    o.jane.pull(BOX).unwrap();
    assert_eq!(o.jane.ids(BOX), std::slice::from_ref(&doc.id));
    assert_eq!(o.jane.read(BOX, &doc.id)["subject"], "Hello Jane");
}

// ts: DocDepositHttp › a second deposit of the same document id is answered as exists
#[test]
fn the_same_id_again() {
    let o = Office::by_rules();
    let id = "memo_gwdeadbeef";
    let new =
        |n: i64| NewDoc { id: Some(id), assume_unique_id: true, id_prefix: None, ..sealed_for(&[&o.jane.name], "memo", json!({ "n": n })) };
    o.gateway.make(BOX, new(1));
    o.gateway.send(BOX);
    let again = o.net.service("mail-gateway-3", Default::default());
    o.net.rule("gateway3_deposits", "doc_deposit", "mailbox_*", false, &again);
    o.net.tell(&[&again]);
    again.make(BOX, new(2));
    assert_eq!(again.push(BOX).rejected.iter().map(|r| r.class).collect::<Vec<_>>(), [Class::Exists]);
    o.jane.pull(BOX).unwrap();
    assert_eq!(o.jane.read(BOX, id)["n"], 1);
}

// ts: DocDepositHttp › without a deposit rule the database stays closed, and readers are unaffected
// ts: DocDepositHttp › a document sealed to someone else lands as inaccessible, without errors
#[test]
fn readers_and_everyone_else() {
    let o = Office::by_rules();
    assert!(why(o.karsten.t.open_db(BOX)).contains("read access"));
    let db = o.jane.db(BOX);
    let mut own =
        db.create_doc(NewDoc { readers: Some(vec![]), values: values(json!({ "subject": "draft" })), ..Default::default() }).unwrap();
    db.change(&mut own, &[("subject", json!("draft, edited"))]).unwrap();
    o.jane.send(BOX);

    let wrong = o.gateway.make(BOX, mail(&o.karsten.name, "Hello"));
    let right = o.gateway.make(BOX, mail(&o.jane.name, "for Jane"));
    o.gateway.send(BOX);
    o.jane.pull(BOX).unwrap();
    let ids = o.jane.ids(BOX);
    assert!(ids.contains(&right) && !ids.contains(&wrong));
    assert!(o.jane.db(BOX).unreadable(&[]).unwrap().iter().any(|u| u.id == wrong));
}

// ts: DocDepositHttp › a deposit rule with docIdPrefixes takes only those ids (a proposal box)
// ts: DocDepositHttp › docIdPrefixes is validated and only allowed on doc_deposit rules
#[test]
fn a_proposal_box() {
    let o = Office::by_rules();
    let host = &o.net.host;
    host.set_policy(admin(), Some("proposals"), &[("denyDocRead", json!(true))]).unwrap();
    let r = Rule { id: "gateway_proposes", op: "doc_deposit", db: "proposals", users: &[&o.gateway.name], ..Default::default() };
    let with = |r: Rule, p: &[&str]| host.set_rule(admin(), &Rule { doc_id_prefixes: Some(p), ..r });
    assert!(why(with(Rule { op: "doc_read", ..r }, &["a_"])).contains("only valid on doc_deposit"));
    assert!(why(with(r, &["bad prefix"])).contains("not a valid document-id prefix"));
    with(r, &["proposal_"]).unwrap();
    o.tell();
    let ok = o.gateway.make("proposals", sealed_for(&[&o.jane.name], "proposal", json!({ "type": "proposal" })));
    o.gateway.make("proposals", sealed_for(&[&o.jane.name], "other", json!({ "type": "other" })));
    let out = o.gateway.push("proposals");
    assert!(all_say(&reasons(&out), "must start with \"proposal_\""));
    assert!(!out.rejected.iter().any(|r| r.id.starts_with(&ok)));
}

fn internal_mail_off(o: &Office) {
    o.policy(json!({ "disableAllAccessChecksAndPolicies": true, "internalMail": "off" }));
}

// ts: DocDepositHttp › the owner reads, a flagged gateway deposits, everyone else is out
#[test]
fn a_mailbox_without_any_policy() {
    let o = Office::with_gateway();
    internal_mail_off(&o);
    let db = o.janes("mmail_");
    let doc = o.gateway.make(&db, mail(&o.jane.name, "Hello Jane"));
    o.gateway.send(&db);
    assert!(denied(o.gateway.pull(&db)));
    o.jane.pull_all(&db);
    assert_eq!(o.jane.read(&db, &doc)["subject"], "Hello Jane");
    assert_eq!(o.jane.db(&db).get(&doc).unwrap().attachments().unwrap().len(), 1);

    assert!(why(o.karsten.t.open_db(&db)).contains("another person") && o.karsten.shut_out(&db));
    let own = format!("mmail_{}", o.karsten.grant);
    o.karsten.make(&own, NewDoc { readers: Some(vec![]), ..Default::default() });
    o.karsten.send(&own);
}

// ts: DocDepositHttp › deposits into a mailbox must be messages (memo_ ids); the grant can change that
#[test]
fn only_messages() {
    let o = Office::with_gateway();
    let db = o.janes("mmail_");
    o.gateway.make(&db, sealed_for(&[&o.jane.name], "event", json!({ "type": "event" })));
    assert!(all_say(&reasons(&o.gateway.push(&db)), "must start with \"memo_\""));
    let r = PersonalRights { deposit_ids: &[("mmail_", &["note_"])], ..Default::default() };
    o.net.host.set_personal_rights(admin(), &o.gateway.name, &r).unwrap();
    o.net.push_directory();
    let note = o.gateway.make(&db, sealed_for(&[&o.jane.name], "note", json!({})));
    let out = o.gateway.push(&db);
    assert!(out.rejected.iter().all(|r| r.id.starts_with("event_")));
    o.jane.pull(&db).unwrap();
    assert_eq!(o.jane.ids(&db), [note]);
}

// ts: DocDepositHttp › a service granted one mailbox (depositDatabases) deposits there with its own ids, nowhere else
#[test]
fn a_single_mailbox() {
    let o = Office::plain();
    internal_mail_off(&o);
    let (db, set) = (o.janes("mmail_"), |dbs: &[(&str, &[&str])]| {
        o.net.host.set_personal_rights(admin(), &o.gateway.name, &PersonalRights { deposit_dbs: dbs, ..Default::default() })
    });
    set(&[(&db, &["evdraft_"])]).unwrap();
    o.tell();
    let draft = o.gateway.make(&db, sealed_for(&[&o.jane.name], "evdraft", json!({ "subject": "Bitte bestätigen" })));
    let message = o.gateway.make(&db, mail(&o.jane.name, "x"));
    let out = o.gateway.push(&db);
    assert!(all_say(&reasons(&out), "must start with \"evdraft_\"") && out.rejected.iter().all(|r| r.id.starts_with(&message)));
    assert!(denied(o.gateway.pull(&db)));
    o.jane.pull(&db).unwrap();
    assert_eq!(o.jane.read(&db, &draft)["subject"], "Bitte bestätigen");
    assert!(o.gateway.t.open_db(&format!("mmail_{}", o.karsten.grant)).is_err());
    set(&[(&db, &[])]).unwrap();
    o.net.push_directory();
    assert!(denied(o.gateway.at(&db).has(&["x".into()])));
    assert!(why(set(&[("notpersonal", &["a_"])])).contains("not a personal database"));
}

// ts: DocDepositHttp › without depositPrefixes on its grant the gateway may not deposit
// ts: DocDepositHttp › a refused request leaves no store behind on the server
#[test]
fn refused_requests() {
    let o = Office::plain();
    internal_mail_off(&o);
    let db = o.janes("mmail_");
    assert!(o.gateway.t.open_db(&db).is_err() && denied(o.gateway.at(&db).has(&["x".into()])));
    assert!(o.karsten.shut_out(&db) && denied(o.karsten.files_at(&db).scan(None, 10)));
    let stores = o.net.dir.0.join(T).join("stores").join(&db);
    assert!(!stores.exists());
    o.jane.make(&db, NewDoc { readers: Some(vec![]), ..Default::default() });
    o.jane.send(&db);
    assert!(stores.exists());
}

// ts: DocDepositHttp › a configured policy can tighten the rule but not loosen it
// ts: DocDepositHttp › a policy prefix (personalDatabasePrefixes) is personal for purge requests too
#[test]
fn what_a_policy_can_do() {
    let o = Office::with_gateway();
    let db = o.janes("mmail_");
    o.net.policy(json!({ "disableAllAccessChecksAndPolicies": false, "personalDatabasePrefixes": ["notes_"] }));
    o.net.rule("karsten_reads_jane", "doc_read", &db, false, &o.karsten);
    o.net.rule("gateway_stop", "doc_deposit", "mmail_*", true, &o.gateway);
    o.tell();
    assert!(o.karsten.shut_out(&db) && denied(o.gateway.at(&db).has(&["x".into()])));
    let notes = o.janes("notes_");
    assert!(why(o.karsten.t.open_db(&notes)).contains("another person"));
    let doc = o.jane.make(&notes, NewDoc { readers: Some(vec![]), ..Default::default() });
    o.jane.send(&notes);

    let mine = o.jane.db(&notes);
    assert!(why(mine.request_purge(&[&doc])).contains("not deleted"));
    mine.delete(&doc).unwrap();
    mine.request_purge(&[&doc]).unwrap();
    o.jane.send(&notes);
    assert_eq!(o.jane.on_server(&notes, &doc), 0);
    o.jane.pull(&notes).unwrap();
    assert_eq!(o.jane.entries(&notes, &doc), 0);

    let shared = o.jane.make("sharednotes", NewDoc::default());
    o.jane.db("sharednotes").delete(&shared).unwrap();
    assert!(why(o.jane.db("sharednotes").request_purge(&[&shared])).contains("only for personal databases"));
}

fn outgoing(to: &str, v: Value) -> NewDoc<'static> {
    NewDoc { readers: Some(vec![to.into()]), strict: true, values: values(v), ..Default::default() }
}

// ts: DocDepositHttp › an outbox (mmailout_): the owner writes, a service with accessPrefixes reads and answers, others are out
#[test]
fn an_outbox() {
    let o = Office::with_gateway();
    let db = o.janes("mmailout_");
    let sent = o.jane.make(&db, outgoing(&o.gateway.name, json!({ "subject": "to the world" })));
    o.jane.send(&db);
    o.gateway.pull(&db).unwrap();
    assert_eq!(o.gateway.read(&db, &sent)["subject"], "to the world");
    let theirs = o.gateway.db(&db);
    let mut status = theirs.create_doc(outgoing(&o.jane.name, json!({ "of": sent, "state": "sending" }))).unwrap();
    theirs.change(&mut status, &[("state", json!("sent"))]).unwrap();
    o.gateway.send(&db);
    o.jane.pull(&db).unwrap();
    assert_eq!(o.jane.read(&db, &status.id)["state"], "sent");
    assert!(o.karsten.t.open_db(&db).is_err() && o.gateway.shut_out(&o.janes("mmail_")));
}

// ---- internal mail

/// The reasons why the documents and the attachments were refused.
fn karsten_writes(o: &Office, prefix: &'static str, bytes: usize) -> (String, Vec<String>, Vec<String>) {
    let (db, data) = (o.janes("mmail_"), vec![0; bytes]);
    let attachments = vec![NewFile { name: "a.bin", mime_type: "application/octet-stream", data: &data }];
    let id = o.karsten.make(&db, NewDoc { attachments, ..sealed_for(&[&o.jane.name], prefix, json!({ "subject": "Hi Jane" })) });
    let texts = |out: &_| reasons(out).into_iter().map(String::from).collect::<Vec<_>>();
    (id, texts(&o.karsten.push(&db)), texts(&o.karsten.push_files(&db)))
}

// ts: DocDepositHttp › by default every member delivers messages into another member's mailbox, and reads nothing there
#[test]
fn mail_between_members() {
    let o = Office::plain();
    let db = o.janes("mmail_");
    let (id, docs, files) = karsten_writes(&o, "memo", 9);
    assert!(docs.is_empty() && files.is_empty());
    o.jane.pull_all(&db);
    assert_eq!(o.jane.read(&db, &id)["subject"], "Hi Jane");
    assert!(o.karsten.shut_out(&db));
    let refused = karsten_writes(&o, "event", 9).1;
    assert!(refused.join(" ").contains("must start with \"memo_\""));
}

// ts: DocDepositHttp › "off" closes it, a deny rule takes it from one member, "rules" opens it per rule
#[test]
fn internal_mail_settings() {
    let o = Office::plain();
    let db = o.janes("mmail_");
    let closed = || o.karsten.t.open_db(&db).is_err() && denied(o.karsten.at(&db).has(&["x".into()]));
    internal_mail_off(&o);
    assert!(closed());
    o.policy(json!({ "disableAllAccessChecksAndPolicies": false, "internalMail": "rules" }));
    assert!(closed());
    o.net.rule("karsten_mails", "doc_deposit", "mmail_*", false, &o.karsten);
    o.tell();
    assert_eq!(karsten_writes(&o, "memo", 9).1, Vec::<String>::new());
    o.net.policy(json!({ "internalMail": "members" }));
    o.net.rule("karsten_no_mail", "doc_deposit", "mmail_*", true, &o.karsten);
    o.tell();
    assert!(closed());
}

const LIMITS: &str =
    r#"{ "disableAllAccessChecksAndPolicies": true, "internalMailLimits": { "maxMailsPerHour": 2, "maxBytesPerMail": 4096 } }"#;

// ts: DocDepositHttp › the gateway (depositPrefixes) is not subject to the internal mail limits
// ts: DocDepositHttp › size and rate limits per sender and mailbox
#[test]
fn how_much_mail() {
    let o = Office::with_gateway();
    let db = o.janes("mmail_");
    o.policy(serde_json::from_str(LIMITS).unwrap());
    for i in 0..5 {
        o.gateway.make(&db, mail(&o.jane.name, &format!("external {i}")));
    }
    let big = vec![0; 64 << 10];
    let attachments = vec![NewFile { name: "big.bin", mime_type: "application/octet-stream", data: &big }];
    o.gateway.make(&db, NewDoc { attachments, ..mail(&o.jane.name, "big") });
    o.gateway.send(&db);
    o.jane.pull(&db).unwrap();
    assert_eq!(o.jane.ids(&db).len(), 6);

    for _ in 0..2 {
        assert_eq!(karsten_writes(&o, "memo", 9).1, Vec::<String>::new());
    }
    assert!(karsten_writes(&o, "memo", 9).1.join(" ").contains("2 mails per hour"));
    assert!(karsten_writes(&o, "memo", 64 << 10).2.join(" ").contains("4096 bytes per mail"));
}

// ---- when people are busy

fn jane_publishes(o: &Office, id: &str) {
    let (name, db) = (o.janes("mbusy_"), o.jane.db(&o.janes("mbusy_")));
    let mut doc = db.create_doc(NewDoc { id: Some(id), ..Default::default() }).unwrap();
    db.change(&mut doc, &[("type", json!("freebusy")), ("week", json!(id)), ("busy", json!([{ "status": "busy" }]))]).unwrap();
    o.jane.send(&name);
}
const READ_ONLY: &str = "but not write it";

// ts: DocDepositHttp › by default the owner writes and purges, other members only read
#[test]
fn colleagues_see_when_she_is_busy() {
    let o = Office::plain();
    let (db, week) = (o.janes("mbusy_"), "fb_2026w46");
    jane_publishes(&o, week);
    o.karsten.pull(&db).unwrap();
    let his = o.karsten.db(&db);
    let mut seen = his.get(week).unwrap();
    assert_eq!(seen.to_json().unwrap()["week"], week);
    his.change(&mut seen, &[("busy", json!([]))]).unwrap();
    o.karsten.make(&db, NewDoc::default());
    let out = o.karsten.push(&db);
    assert!(out.rejected.len() == 2 && all_say(&reasons(&out), READ_ONLY), "{out:?}");
    o.jane.pull(&db).unwrap();
    assert_eq!(o.jane.read(&db, week)["busy"].as_array().unwrap().len(), 1);

    let hers = o.jane.db(&db);
    hers.delete(week).unwrap();
    hers.request_purge(&[week]).unwrap();
    o.jane.send(&db);
    assert_eq!(o.jane.on_server(&db, week), 0);
    o.karsten.pull(&db).unwrap();
    assert_eq!(o.karsten.entries(&db, week), 0);
    o.karsten.make(&db, purge_request(&["x"]));
    assert!(!o.karsten.push(&db).rejected.is_empty());
}

// ts: DocDepositHttp › the tenant admin reads every mbusy_ but writes none, unlike its other personal databases
#[test]
fn the_administrator_only_looks() {
    let o = Office::plain();
    let (db, week) = (o.janes("mbusy_"), "fb_2026w46");
    jane_publishes(&o, week);
    let (his, as_admin) = (o.karsten.db(&db), o.net.at(admin(), &db));
    his.pull_from(&as_admin, &Default::default()).unwrap();
    let mut seen = his.get(week).unwrap();
    his.change(&mut seen, &[("busy", json!([]))]).unwrap();
    o.karsten.make(&db, NewDoc::default());
    his.delete(week).unwrap();
    o.karsten.make(&db, purge_request(&[week]));
    let out = his.push_to(&as_admin, &Default::default()).unwrap();
    assert!(out.rejected.len() == 4 && all_say(&reasons(&out), READ_ONLY), "{out:?}");
    o.jane.pull(&db).unwrap();
    assert_eq!(o.jane.read(&db, week)["busy"].as_array().unwrap().len(), 1);

    o.net.policy(json!({ "freeBusy": "off" }));
    let of = |db: &str| o.net.host.db_access(admin_pem(), db).unwrap();
    let looks = Access { mode: Mode::WriteOnly(vec![]), reason: "tenant admin (free/busy, read-only)".into() };
    assert_eq!((of(&db), of("mbusy_notagrant")), (looks.clone(), looks));
    let reads = Access { mode: Mode::Read, reason: "tenant admin".into() };
    assert_eq!((of(&o.janes("mmail_")), of(&o.janes("mmailout_"))), (reads.clone(), reads));
}

// ts: DocDepositHttp › "off" closes it for others, "rules" opens it per doc_read rule, a deny rule always wins
#[test]
fn free_busy_settings() {
    let o = Office::plain();
    let db = o.janes("mbusy_");
    let closed = || o.karsten.t.open_db(&db).is_err() && o.karsten.shut_out(&db);
    jane_publishes(&o, "fb_2026w46");
    o.policy(json!({ "disableAllAccessChecksAndPolicies": true, "freeBusy": "off" }));
    assert!(closed());
    jane_publishes(&o, "fb_2026w47");
    o.policy(json!({ "disableAllAccessChecksAndPolicies": false, "freeBusy": "rules" }));
    assert!(closed());
    o.net.rule("staff_free_busy", "doc_read", "mbusy_*", false, &o.karsten);
    o.tell();
    o.karsten.pull(&db).unwrap();
    assert_eq!(o.karsten.ids(&db), ["fb_2026w46", "fb_2026w47"]);
    o.net.policy(json!({ "freeBusy": "members" }));
    o.net.rule("karsten_no_free_busy", "doc_read", "mbusy_*", true, &o.karsten);
    o.tell();
    assert!(closed());
}

// ts: DocDepositHttp › freeBusy and freeBusyWeeksAhead are validated and projected
// ts: DocDepositHttp › calendarShareMax and calendarShareDefault are validated and projected
#[test]
fn settings_of_calendars() {
    let t = tenant();
    let set = |v: Value| {
        let v = values(v);
        t.set_policy(admin(), None, &v.iter().map(|(k, v)| (k.as_str(), v.clone())).collect::<Vec<_>>())
    };
    assert!(t.free_busy_weeks().unwrap() == 12 && t.calendar_shares().unwrap() == ("busy", "all"));
    for (k, v) in [
        ("freeBusy", json!("everyone")),
        ("freeBusyWeeksAhead", json!(53)),
        ("calendarShareMax", json!("none")),
        ("calendarShareDefault", json!("everything")),
    ] {
        assert!(why(set(json!({ k: v }))).contains(k));
    }
    set(json!({ "freeBusy": "rules", "freeBusyWeeksAhead": 8, "calendarShareMax": "business", "calendarShareDefault": "all" })).unwrap();
    assert!(t.free_busy_weeks().unwrap() == 8 && t.calendar_shares().unwrap() == ("business", "business"));
    set(json!({ "calendarShareMax": "busy", "calendarShareDefault": "none" })).unwrap();
    assert_eq!(t.calendar_shares().unwrap(), ("none", "busy"));
    // As written by someone who does not check.
    for (weeks, used) in [(99, 52), (0, 1)] {
        let t = tenant();
        let fields = [("form", json!("accesscontrol")), ("type", json!("defaultpolicy")), ("freeBusyWeeksAhead", json!(weeks))];
        write_as_admin(&t, "acl_defaultpolicy", &fields);
        assert_eq!(t.free_busy_weeks().unwrap(), used);
    }
}

// ---- erasing for good

// ts: DocDepositHttp › the owner purges a sent mail and its status; server and replicas drop them and refuse them back
#[test]
fn erased_everywhere() {
    let o = Office::with_gateway();
    let db = o.janes("mmailout_");
    let (hers, theirs) = (o.jane.db(&db), o.gateway.db(&db));
    let sent = o.jane.make(&db, outgoing(&o.gateway.name, json!({ "subject": "to the world" })));
    o.jane.send(&db);
    o.gateway.pull(&db).unwrap();
    let status = o.gateway.make(&db, outgoing(&o.jane.name, json!({ "of": sent })));
    o.gateway.send(&db);
    assert!(why(hers.request_purge(&[&sent])).contains("not deleted"));

    hers.delete(&sent).unwrap();
    o.jane.send(&db);
    theirs.delete(&status).unwrap();
    o.gateway.send(&db);
    o.jane.pull(&db).unwrap();
    let request = hers.request_purge(&[&sent, &status]).unwrap();
    assert!(request.starts_with("purgereq_"));
    o.jane.send(&db);
    let gone = |m: &Member| m.on_server(&db, &sent) + m.on_server(&db, &status) == 0;
    assert!(gone(&o.jane));

    // The gateway still has the history, and offers it again.
    assert!(o.gateway.entries(&db, &status) > 0);
    let metas = theirs.store().doc_entries(&status).unwrap();
    let ack = o.gateway.at(&db).put(metas).unwrap();
    assert!(ack.rejected.iter().all(|r| r.class == Class::Purged) && !ack.rejected.is_empty());
    theirs.push_to(&o.gateway.at(&db), &Options { everything: true, ..Default::default() }).unwrap();
    assert!(gone(&o.gateway));

    for m in [&o.gateway, &o.jane] {
        m.pull(&db).unwrap();
        assert_eq!((m.entries(&db, &sent), m.entries(&db, &status)), (0, 0));
    }
    // It keeps the history out.
    assert!(o.jane.ids(&db).contains(&request));
}

// ts: DocDepositHttp › delete and purge request in one push, one entry per batch: the request is accepted
#[test]
fn deleted_and_erased_at_once() {
    let o = Office::with_gateway();
    let (db, hers) = (o.janes("mmailout_"), o.jane.db(&o.janes("mmailout_")));
    let docs: Vec<String> = (0..4).map(|i| o.jane.make(&db, outgoing(&o.gateway.name, json!({ "i": i })))).collect();
    o.jane.send(&db);
    docs.iter().for_each(|d| hers.delete(d).unwrap());
    hers.request_purge(&docs.iter().map(String::as_str).collect::<Vec<_>>()).unwrap();
    let out = hers.push_to(&o.jane.at(&db), &Options { batch: 1, ..Default::default() }).unwrap();
    assert_eq!(out.rejected, []);
    assert!(docs.iter().all(|d| o.jane.on_server(&db, d) == 0));
}

// ts: DocDepositHttp › the service with accessPrefixes may purge; requests for live documents, changes and depositors are refused
#[test]
fn who_may_erase() {
    let o = Office::with_gateway();
    let db = o.janes("mmailout_");
    let [live, old] = [1, 2].map(|i| o.jane.make(&db, outgoing(&o.gateway.name, json!({ "i": i }))));
    o.jane.db(&db).delete(&old).unwrap();
    o.jane.send(&db);
    o.gateway.pull(&db).unwrap();
    o.gateway.db(&db).request_purge(&[&old]).unwrap();
    o.gateway.send(&db);
    assert_eq!(o.jane.on_server(&db, &old), 0);

    o.gateway.make(&db, purge_request(&[&live]));
    assert!(all_say(&reasons(&o.gateway.push(&db)), "is not deleted"));
    assert!(o.jane.on_server(&db, &live) > 0);
    let mailbox = o.janes("mmail_");
    o.gateway.make(&mailbox, purge_request(&["x"]));
    assert!(!o.gateway.push(&mailbox).rejected.is_empty());
}

// ---- teams

// ts: TeamMailboxHttp › members sync, others deposit, removal from the group ends access at once
#[test]
fn a_team_mailbox() {
    let o = Office::new(PersonalRights { deposit: Some(&["tmail_", "tcal_"]), ..Default::default() });
    let (bob, carol, host) = (o.net.join("bob"), &o.karsten, &o.net.host);
    let (mailbox, db, calendar) = ("support0001", "tmail_support0001", "tcal_support0001");
    host.add_to_group(admin(), "support", &[&o.jane.name, &bob.name]).unwrap();
    host.set_team_mailbox(admin(), "support", Some(mailbox)).unwrap();
    o.tell();
    o.net.tell(&[&bob]);
    let texts = |m: &Member| {
        let ids = m.ids(db);
        let mut all: Vec<String> = ids.iter().filter_map(|id| m.read(db, id)["text"].as_str().map(String::from)).collect();
        all.sort();
        all
    };

    let team = NewDoc { readers: Some(vec![Reader::from(&bob.name)]), values: values(json!({ "name": "support" })), ..Default::default() };
    let group = o.jane.make(db, team);
    let in_group = |text: &str| NewDoc { group: Some(&group), values: values(json!({ "text": text })), ..Default::default() };
    let key = o.jane.db(db).create_deposit_key(&group).unwrap();
    o.jane.make(db, in_group("welcome"));
    o.jane.send(db);
    bob.pull(db).unwrap();
    assert_eq!(texts(&bob), ["welcome"]);
    bob.make(db, in_group("bob writes"));
    bob.send(db);
    assert!(denied(carol.pull(db)));

    let published = |public_key: &str, fingerprint: &str| {
        PublishedKeys::from([("tmail_".into(), PublishedKey { public_key: public_key.into(), fingerprint: fingerprint.into() })])
    };
    carol.t.share_team_keys(mailbox, published("forged", "ff:ff")).unwrap();
    carol.push(UD);
    o.jane.t.share_team_keys(mailbox, published(&key.public_key, &key.fingerprint)).unwrap();
    o.jane.push(UD);
    o.gateway.pull(UD).unwrap();
    let found = o.gateway.t.team_shares(mailbox).unwrap().unwrap().deposit_keys.remove("tmail_").unwrap();
    assert_eq!(found.fingerprint, key.fingerprint);

    let to_key = |text: &str| {
        let readers = Some(vec![Reader::Key { pem: found.public_key.clone(), label: "deposit".into() }]);
        NewDoc { readers, without_me: true, id_prefix: Some("memo"), values: values(json!({ "text": text })), ..Default::default() }
    };
    o.gateway.make(db, to_key("from outside"));
    o.gateway.send(db);
    assert!(denied(o.gateway.pull(db)));
    carol.make(db, to_key("from carol"));
    carol.send(db);
    carol.make(db, NewDoc { id: Some("event_sneaky"), assume_unique_id: true, id_prefix: None, ..to_key("sneaky") });
    assert!(!carol.push(db).rejected.is_empty());
    for m in [&bob, &o.jane] {
        m.pull(db).unwrap();
        assert_eq!(texts(m), ["bob writes", "from carol", "from outside", "welcome"]);
    }

    host.remove_from_group(admin(), "support", &[&bob.name]).unwrap();
    o.net.tell(&[&bob]);
    assert!(denied(bob.pull(db)));
    assert_eq!(texts(&bob), Vec::<String>::new());
    assert!(denied(bob.pull(calendar)) && o.jane.pull(calendar).is_ok());
    assert!(!o.net.has_text("from outside"));
}

// ---- InternalMailCounters.test.ts

const HOUR: i64 = 60 * 60 * 1000;
const MIN: i64 = 60 * 1000;
fn count(c: &mut Counters, doc: &str, sender: &str, now: i64) -> Option<String> {
    c.count(MailLimits { bytes: 4096, per_hour: 2 }, doc, sender, 10, true, now)
}
const NOON: i64 = 1_794_052_800_000;

// ts: InternalMailCounters › the rate limit holds within the hour and frees up after it
#[test]
fn mails_per_hour() {
    let mut c = Counters::default();
    assert!(count(&mut c, "memo_1", "karsten", NOON).is_none() && count(&mut c, "memo_2", "karsten", NOON).is_none());
    assert!(count(&mut c, "memo_3", "karsten", NOON).unwrap().contains("2 mails per hour"));
    assert!(count(&mut c, "memo_4", "karsten", NOON + 61 * MIN).is_none());
}

// ts: InternalMailCounters › counters of mails and senders older than an hour are dropped
// ts: InternalMailCounters › pruning runs at most once a minute
#[test]
fn counters_do_not_pile_up() {
    let mut c = Counters::default();
    for i in 0..50 {
        assert!(count(&mut c, &format!("memo_a{i}"), &format!("sender{i}"), NOON).is_none());
    }
    assert_eq!(c.sizes(), (50, 50));
    count(&mut c, "memo_b", "other", NOON + 30 * MIN);
    assert_eq!(c.sizes(), (51, 51));
    assert!(count(&mut c, "memo_c", "other", NOON + 61 * MIN).is_none());
    assert_eq!(c.sizes(), (2, 1));

    let mut c = Counters::default();
    count(&mut c, "memo_1", "a", NOON);
    count(&mut c, "memo_2", "b", NOON + HOUR + 1);
    assert_eq!(c.sizes(), (1, 1));
}
