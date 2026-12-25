//! Databases of one person or team: who they belong to and what others may do there.
//! Ported from TeamMailboxAccess, PersonalShelfPrefix, PersonalJobPrefix, DocDepositRules.
use mindoodb_core::access::{Content, Rules, Who};
use mindoodb_core::personal::{Access, Deposit, Mode, Owner, PersonalRights};
use mindoodb_core::policy::check_rule;
use mindoodb_core::rights::Rule;
use mindoodb_core::shares::{Delegate, PersonalShares, PublishedKey, Right};
use serde_json::{json, Value};

mod common;
use common::*;
#[path = "common/crew.rs"]
mod crew;

fn owner(db: &str) -> Option<(String, String)> {
    Owner::of(db, &[]).map(|o| (o.prefix, o.id))
}

// ts: PersonalShelfPrefix › is a built-in personal database prefix
// ts: PersonalShelfPrefix › does not swallow other ids
// ts: PersonalJobPrefix › is a built-in personal database prefix
// ts: PersonalJobPrefix › does not swallow other ids
// ts: TeamMailboxAccess › parses team database ids
#[test]
fn whose_it_is() {
    for prefix in ["mshelf_", "majob_", "tmail_", "tcal_"] {
        assert_eq!(owner(&format!("{prefix}abc12345")), Some((prefix.into(), "abc12345".into())));
    }
    for db in ["mshelf_", "mshelfx_abc", "shelf_abc", "majob_", "majobs_abc", "job_abc", "notes_abc"] {
        assert_eq!(owner(db), None, "{db}");
    }
    assert!(Owner::of("tmail_abc12345", &[]).unwrap().is_team() && !Owner::of("mmail_abc12345", &[]).unwrap().is_team());
    assert_eq!(Owner::of("notes_abc", &["notes_".into()]).unwrap().id, "abc");
}

fn drops(a: &Access) -> Option<Vec<&str>> {
    a.deposit().map(|d| d.doc_ids.iter().map(String::as_str).collect())
}

// ts: TeamMailboxAccess › members read and write, others deposit, nested groups count, removal takes effect
#[test]
fn a_team() {
    let (f, all) = crew::crew(&["alice", "bob", "carol", "dave"]);
    let [alice, bob, carol, dave] = [0, 1, 2, 3].map(|i| all[i].user());
    let (t, admin, id) = (&f.host, &people().admin_key, "sup0rt1234");
    t.add_to_group(admin, "support", &[&alice.username, "support-nested"]).unwrap();
    t.add_to_group(admin, "support-nested", &[&bob.username]).unwrap();
    let (mail, calendar) = (format!("tmail_{id}"), format!("tcal_{id}"));
    let access = |pem: &str, db: &str| t.db_access(pem, db).unwrap();
    let a = access(&alice.user_signing_public_key, &mail);
    assert_eq!((a.mode, a.reason.as_str()), (Mode::None, "team database without a group"));

    t.set_team_mailbox(admin, "support", Some(id)).unwrap();
    assert_eq!(t.team_mailboxes().unwrap(), [("support".to_string(), id.to_string())]);
    for (db, kind) in [(&mail, "memo_"), (&calendar, "cinv_")] {
        assert!(access(&alice.user_signing_public_key, db).reads() && access(&bob.user_signing_public_key, db).reads());
        assert_eq!(drops(&access(&carol.user_signing_public_key, db)), Some(vec![kind]));
    }
    assert!(access(admin_pem(), &mail).reads());

    t.add_to_group(admin, "sales", &[&dave.username]).unwrap();
    let set = |group: &str, id: &str| why(t.set_team_mailbox(admin, group, Some(id)));
    assert!(set("sales", id).contains("already belongs to group \"support\""));
    assert!(set("sales", "NOPE").contains("not a team mailbox id"));
    assert!(set("nobody", "0123456789").contains("does not exist"));

    t.remove_from_group(admin, "support-nested", &[&bob.username]).unwrap();
    assert!(access(&bob.user_signing_public_key, &mail).deposit().is_some());
    t.set_team_mailbox(admin, "Support", None).unwrap();
    assert_eq!(access(&alice.user_signing_public_key, &mail).mode, Mode::None);
}

// ts: DocDepositRules › dbid may be exact, * or a prefix pattern, but only on doc_deposit and doc_read
// ts: DocDepositRules › withfields and out-of-range maxRecipients are refused
#[test]
fn how_a_rule_may_look() {
    let check = |op: &str, more: Value| {
        let mut r = json!({ "ruleId": "r", "type": op, "action": "allow", "users_hashes": ["h1"], "dbid": "*" });
        r.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        check_rule(&r)
    };
    for db in ["mmail_*", "*", "mmail_abc"] {
        check("doc_deposit", json!({ "dbid": db })).unwrap();
    }
    check("doc_read", json!({ "dbid": "mbusy_*" })).unwrap();
    assert!(why(check("doc_create", json!({ "dbid": "mmail_*" }))).contains("only doc_deposit and doc_read"));
    let fields = json!({ "withfields": [{ "key": "a", "op": "exists", "value": true }] });
    assert!(why(check("doc_deposit", fields)).contains("withfields"));
    for n in [json!(0), json!(101), json!(1.5)] {
        assert!(why(check("doc_deposit", json!({ "maxRecipients": n }))).contains("maxRecipients"));
    }
    check("doc_deposit", json!({ "maxRecipients": 5 })).unwrap();
    assert!(why(check("doc_create", json!({ "maxRecipients": 5 }))).contains("only valid on doc_deposit"));
}

// ts: DocDepositRules › prefix matching
// ts: DocDepositRules › deposit is denied unless an allow rule grants it, and a deny wins
#[test]
fn who_may_drop() {
    let who = Who { username: String::new(), usernames: [].into(), groups: [].into(), hashes: ["gw".to_string()].into() };
    let ask = |rules: &[(&str, &str)], db: &str| {
        let rule = |(i, (action, of)): (usize, &(&str, &str))| json!({ "ruleId": i.to_string(), "type": "doc_deposit", "dbid": of, "users_hashes": ["gw"], "action": action });
        let rules = rules.iter().enumerate().map(rule).collect();
        let r = Rules { default: Some(json!({ "disableAllAccessChecksAndPolicies": false })), rules, ..Default::default() };
        r.decide("doc_deposit", db, &who, Content::Unknown).allowed
    };
    assert!(!ask(&[], "mmail_x"));
    for (of, db, yes) in [
        ("mmail_*", "mmail_6aee", true),
        ("mmail_*", "mmail", false),
        ("mmail_*", "other", false),
        ("*", "anything", true),
        ("exact", "exact", true),
        ("exact", "exactly", false),
    ] {
        assert_eq!(ask(&[("allow", of)], db), yes, "{of} {db}");
    }
    assert!(!ask(&[("allow", "mmail_*"), ("deny", "mmail_x")], "mmail_x"));
}

// ts: DocDepositRules › maxRecipients survives the directory projection, only for doc_deposit
#[test]
fn what_a_rule_allows() {
    let (t, admin) = (tenant(), &people().admin_key);
    let me = people().me.to_public();
    t.set_policy(admin, None, &[("disableAllAccessChecksAndPolicies", json!(false)), ("denyDocRead", json!(true))]).unwrap();
    let mode = || t.db_access(&me.user_signing_public_key, "box").unwrap().mode;
    assert_eq!(mode(), Mode::None);
    let r = Rule { id: "r", op: "doc_deposit", db: "bo*", users: &[&me.username], ..Default::default() };
    t.set_rule(admin, &r).unwrap();
    let one = Deposit { max_recipients: 1, doc_ids: vec![], limits: None };
    assert_eq!(mode(), Mode::Deposit(one.clone()));
    t.set_rule(admin, &Rule { max_recipients: Some(3), doc_id_prefixes: Some(&["a_"]), ..r }).unwrap();
    assert_eq!(mode(), Mode::Deposit(Deposit { max_recipients: 3, doc_ids: vec!["a_".into()], ..one }));
}

/// No title in the TypeScript tests asks for these.
#[test]
fn rights_and_shares_are_checked() {
    let (t, admin, me) = (tenant(), &people().admin_key, &people().me.username);
    let set = |r: PersonalRights| why(t.set_personal_rights(admin, me, &r));
    assert!(set(PersonalRights { deposit: Some(&["mmail"]), ..Default::default() }).contains("not a personal-database prefix"));
    assert!(set(PersonalRights { access: Some(&["*"]), ..Default::default() }).contains("not a personal-database prefix"));
    assert!(
        set(PersonalRights { deposit_ids: &[("mmail_", &["bad prefix"])], ..Default::default() }).contains("depositDocIdPrefixes.mmail_")
    );
    assert!(set(PersonalRights { deposit_dbs: &[("mmail_", &["a_"])], ..Default::default() }).contains("not a personal database"));
    assert!(why(t.set_personal_rights(admin, "CN=nobody/O=x", &Default::default())).contains("No grant for"));

    let own = t.own_grant().unwrap().unwrap();
    let give = |grant: &str, prefix: &str, right| Delegate { grant: grant.into(), rights: [(prefix.to_string(), right)].into() };
    for (delegates, text) in [
        (vec![give("", "mmail_", Right::Read)], "delegate grant is required"),
        (vec![give(&own, "mmail_", Right::Read)], "their own delegate"),
        (vec![give("x", "mmail_", Right::Read), give("x", "mcal_", Right::Read)], "listed twice"),
        (vec![give("x", "mbusy_", Right::Read)], "cannot be delegated"),
        (vec![give("x", "mmailout_", Right::Read)], "\"read\" is not a right for"),
    ] {
        assert!(why(t.share(None, Some(delegates))).contains(text), "{text}");
    }
    let key = |p: &str, print: &str| Some([(p.to_string(), PublishedKey { public_key: "k".into(), fingerprint: print.into() })].into());
    assert!(why(t.share(key("mmail", "f"), None)).contains("not a personal database prefix"));
    assert!(why(t.share(key("mmail_", ""), None)).contains("is incomplete"));

    // What is left out stays, and only the newest record is kept.
    t.share(key("mmail_", "f"), Some(vec![give("x", "mmail_", Right::Edit)])).unwrap();
    t.share(None, Some(vec![])).unwrap();
    let now = t.personal_shares(&own).unwrap().unwrap();
    assert!(now.revision == 2 && now.delegates.is_empty() && now.deposit_keys["mmail_"].fingerprint == "f");
    assert_eq!(t.open_db("userdirectory").unwrap().doc_ids(&["pbox"]).unwrap().len(), 1);

    // Reading drops what makes no sense.
    let read = PersonalShares::read(
        &json!({ "form": "personalshares", "grant": "a", "revision": 1, "depositKeys": { "mmail_": { "publicKey": "k" } },
        "delegates": [{ "grant": "a", "rights": { "mmail_": "edit" } }, { "grant": "b", "rights": { "mmail_": "own", "mcal_": "read" } }] }),
    );
    let read = read.unwrap();
    assert!(read.deposit_keys.is_empty() && read.delegates == [give("b", "mcal_", Right::Read)]);
    assert!(PersonalShares::read(&json!({ "form": "personalshares", "grant": "a" })).is_none());
}
