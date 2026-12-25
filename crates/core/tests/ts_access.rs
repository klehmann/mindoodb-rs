//! Ported from EvaluateAccess, DatabaseReadAccessGate, DirectoryRestrictedDbPolicy
//! and ServerPublicInfosAccess.
use mindoodb_core::access::{deep_equal, default_when, Content, Decision, Rules, Who};
use mindoodb_core::rights::Rule;
use mindoodb_core::trust::HEAD;
use serde_json::{json, Value};

mod common;
use common::*;

fn rule(id: &str, more: Value) -> Value {
    let mut r = json!({ "ruleId": id, "type": "doc_change", "dbid": "*", "users_hashes": ["$everyone"], "action": "allow" });
    r.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    r
}
fn rules(default: Value, rules: &[Value]) -> Rules {
    Rules { default: Some(default), rules: rules.to_vec(), ..Default::default() }
}
fn who(hashes: &[&str], groups: &[&str]) -> Who {
    Who {
        username: "cn=alice/o=acme".into(),
        usernames: ["cn=alice/o=acme", "*/o=acme", "*"].map(String::from).into(),
        groups: groups.iter().map(|g| g.to_string()).collect(),
        hashes: hashes.iter().map(|h| h.to_string()).collect(),
    }
}
fn alice() -> Who {
    who(&["hashAlice", "$everyone"], &[])
}
fn on(r: &Rules, op: &str, before: &Value, after: &Value) -> Decision {
    let of = |v| Some(v).filter(|v: &&Value| !v.is_null());
    r.decide(op, "db", &alice(), Content::Known { before: of(before), after: of(after) })
}
/// Without a document.
fn ok(r: &Rules, op: &str, db: &str, who: &Who) -> bool {
    let known = r.decide(op, db, who, Content::Known { before: None, after: None });
    assert_eq!(known, r.decide(op, db, who, Content::Unknown));
    known.allowed
}

// ts: EvaluateAccess › allows everything when no policy document exists
// ts: EvaluateAccess › master switch allows everything, even with a deny rule present
// ts: EvaluateAccess › denies when deny<Op> is true and no rule matches
// ts: EvaluateAccess › allows when deny<Op> is false
// ts: EvaluateAccess › DB policy overrides the tenant default
// ts: EvaluateAccess › snapshot is denied by default
#[test]
fn baseline() {
    let none = Rules::default();
    assert!(ok(&none, "doc_change", "db", &alice()));
    assert!(!none.decide("doc_change", "db", &alice(), Content::Unknown).by_fields);
    let off = rules(json!({ "disableAllAccessChecksAndPolicies": true, "denyDocChange": true }), &[rule("d", json!({ "action": "deny" }))]);
    assert!(ok(&off, "doc_change", "db", &alice()));
    let mut deny = rules(json!({ "denyDocChange": true }), &[]);
    assert!(!ok(&deny, "doc_change", "db", &alice()));
    assert!(ok(&rules(json!({ "denyDocChange": false }), &[]), "doc_change", "db", &alice()));
    deny.databases.insert("db".into(), json!({ "denyDocChange": false }));
    assert!(ok(&deny, "doc_change", "db", &alice()) && !ok(&deny, "doc_change", "other", &alice()));
    // A value of the wrong type is as good as none.
    deny.databases.insert("db".into(), json!({ "denyDocChange": "no" }));
    assert!(!ok(&deny, "doc_change", "db", &alice()));
    assert!(!ok(&rules(json!({}), &[]), "doc_snapshot", "db", &alice()));
}

// ts: EvaluateAccess › a matching deny beats a matching allow regardless of insertion order
// ts: EvaluateAccess › an allow rule overrides a baseline deny
// ts: EvaluateAccess › a rule that does not match the identity set is ignored
// ts: EvaluateAccess › $admin matches only when the identity carries $admin
// ts: EvaluateAccess › $author matches only when the identity carries $author
#[test]
fn who_a_rule_names() {
    let deny = json!({ "denyDocChange": true, "denyDocDelete": true });
    let (a, d) = (rule("a", json!({})), rule("d", json!({ "action": "deny" })));
    assert!(!ok(&rules(deny.clone(), &[a.clone(), d.clone()]), "doc_change", "db", &alice()));
    assert!(!ok(&rules(deny.clone(), &[d, a]), "doc_change", "db", &alice()));
    let mine = rules(deny.clone(), &[rule("a", json!({ "users_hashes": ["hashAlice"] }))]);
    assert_eq!(mine.decide("doc_change", "db", &alice(), Content::Unknown).rule.as_deref(), Some("a"));
    assert!(ok(&mine, "doc_change", "db", &alice()) && !ok(&mine, "doc_change", "db", &who(&["someoneElse"], &[])));
    let pseudo = rules(
        deny,
        &[
            rule("adminonly", json!({ "users_hashes": ["$admin"] })),
            rule("owner", json!({ "users_hashes": ["$author"], "type": "doc_delete" })),
        ],
    );
    assert!(ok(&pseudo, "doc_change", "db", &who(&["$everyone", "$admin"], &[])) && !ok(&pseudo, "doc_change", "db", &alice()));
    assert!(ok(&pseudo, "doc_delete", "db", &who(&["$everyone", "$author"], &[])) && !ok(&pseudo, "doc_delete", "db", &alice()));
}

fn with_clause(op: &str, clause: Value) -> Rules {
    rules(json!({ "denyDocChange": true, "denyDocCreate": true }), &[rule("r", json!({ "type": op, "withfields": [clause] }))])
}

// ts: EvaluateAccess › allows when the before-state satisfies the clause
// ts: EvaluateAccess › PRIVILEGE ESCALATION: self-insert in the same change is denied (before state used)
// ts: EvaluateAccess › doc_create defaults to the after state
#[test]
fn rules_about_fields() {
    let clause = json!({ "key": "myeditors", "op": "containsAny", "value": "${user.usernames}" });
    let change = with_clause("doc_change", clause.clone());
    let (with, without) = (json!({ "myeditors": ["cn=bob/o=acme", "cn=alice/o=acme"] }), json!({ "myeditors": ["cn=bob/o=acme"] }));
    let d = on(&change, "doc_change", &with, &with);
    assert!(d.allowed && d.by_fields);
    assert!(!on(&change, "doc_change", &without, &with).allowed);
    assert_eq!(default_when("doc_create"), "after");
    assert!(on(&with_clause("doc_create", clause), "doc_create", &Value::Null, &with).allowed);
}

// ts: EvaluateAccess › equals / notEquals
// ts: EvaluateAccess › contains
// ts: EvaluateAccess › containsAll
// ts: EvaluateAccess › exists / notExists
// ts: EvaluateAccess › gt / gte / lt / lte
#[test]
fn operators() {
    for (op, value, doc, expected) in [
        ("equals", json!("x"), json!({ "f": "x" }), true),
        ("equals", json!("x"), json!({ "f": "y" }), false),
        ("notEquals", json!("x"), json!({ "f": "y" }), true),
        ("contains", json!("x"), json!({ "f": ["a", "x"] }), true),
        ("contains", json!("z"), json!({ "f": ["a", "x"] }), false),
        ("containsAll", json!(["a", "b"]), json!({ "f": ["a", "b", "c"] }), true),
        ("containsAll", json!(["a", "z"]), json!({ "f": ["a", "b"] }), false),
        ("exists", json!("ignored"), json!({ "f": 1 }), true),
        ("exists", json!("ignored"), json!({}), false),
        ("notExists", json!("ignored"), json!({}), true),
        ("gt", json!(5), json!({ "f": 6 }), true),
        ("gt", json!(5), json!({ "f": 5 }), false),
        ("gte", json!(5), json!({ "f": 5 }), true),
        ("lt", json!(5), json!({ "f": 4 }), true),
        ("lte", json!(5), json!({ "f": 5 }), true),
        ("somethingNew", json!(5), json!({ "f": 5 }), false),
    ] {
        let r = with_clause("doc_change", json!({ "key": "f", "op": op, "value": value, "when": "before" }));
        assert_eq!(on(&r, "doc_change", &doc, &Value::Null).allowed, expected, "{op} {value} {doc}");
    }
}

// ts: EvaluateAccess › passes when the field keeps its value and fails when it changes
// ts: EvaluateAccess › treats a field missing on both sides as unchanged, but adding or removing it as a change
// ts: EvaluateAccess › compares nested dot paths
// ts: EvaluateAccess › compares objects deeply regardless of key order
// ts: EvaluateAccess › compares arrays order-sensitively
// ts: EvaluateAccess › does not confuse values of different types
// ts: EvaluateAccess › fails closed when a state is not supplied
#[test]
fn unchanged() {
    let no = Value::Null;
    for (key, before, after, expected) in [
        ("s", json!({ "s": "pending", "t": "a" }), json!({ "s": "pending", "t": "b" }), true),
        ("s", json!({ "s": "pending" }), json!({ "s": "approved" }), false),
        ("s", json!({ "t": "a" }), json!({ "t": "b" }), true),
        ("s", json!({ "t": "a" }), json!({ "t": "a", "s": "approved" }), false),
        ("s", json!({ "s": "pending" }), json!({}), false),
        ("d.by", json!({ "d": { "by": "x", "at": 1 } }), json!({ "d": { "by": "x", "at": 1 }, "t": 2 }), true),
        ("d.by", json!({ "d": { "by": "x" } }), json!({ "d": { "by": "y" } }), false),
        ("s", json!({ "s": { "a": 1, "b": [1, { "c": 2 }] } }), json!({ "s": { "b": [1, { "c": 2 }], "a": 1 } }), true),
        ("s", json!({ "s": { "a": 1, "b": [1, { "c": 2 }] } }), json!({ "s": { "a": 1, "b": [1, { "c": 3 }] } }), false),
        ("s", json!({ "s": { "a": 1 } }), json!({ "s": { "a": 1, "b": 2 } }), false),
        ("s", json!({ "s": ["a", "b"] }), json!({ "s": ["a", "b"] }), true),
        ("s", json!({ "s": ["a", "b"] }), json!({ "s": ["b", "a"] }), false),
        ("s", json!({ "s": ["a"] }), json!({ "s": ["a", "a"] }), false),
        ("s", json!({ "s": 1 }), json!({ "s": "1" }), false),
        ("s", json!({ "s": null }), json!({}), false),
        ("s", json!({ "s": [] }), json!({ "s": {} }), false),
        ("s", no.clone(), json!({ "s": "x" }), false),
        ("s", json!({ "s": "x" }), no.clone(), false),
        ("s", no.clone(), no.clone(), false),
    ] {
        let r = with_clause("doc_change", json!({ "key": key, "op": "unchanged" }));
        assert_eq!(on(&r, "doc_change", &before, &after).allowed, expected, "{before} {after}");
    }
}
// ts: EvaluateAccess › on doc_create passes only when the field is absent after
// ts: EvaluateAccess › combines with other clauses: author may change everything but the decision
#[test]
fn unchanged_in_use() {
    let create = with_clause("doc_create", json!({ "key": "status", "op": "unchanged" }));
    let made = |after: Value| on(&create, "doc_create", &Value::Null, &after).allowed;
    assert!(made(json!({ "title": "a" })));
    assert!(!made(json!({ "title": "a", "status": "approved" })) && !made(Value::Null));

    let fields = json!([{ "key": "status", "op": "unchanged" }, { "key": "decidedBy", "op": "unchanged" }]);
    let r = rules(json!({ "denyDocChange": true }), &[rule("author-edits", json!({ "users_hashes": ["$author"], "withfields": fields }))]);
    let (author, before) = (who(&["hashAlice", "$everyone", "$author"], &[]), json!({ "title": "Meeting", "status": "pending" }));
    let run = |after: Value| r.decide("doc_change", "db", &author, Content::Known { before: Some(&before), after: Some(&after) }).allowed;
    assert!(run(json!({ "title": "Team meeting", "status": "pending" })));
    assert!(!run(json!({ "title": "Meeting", "status": "approved" })));
    assert!(!run(json!({ "title": "Meeting", "status": "pending", "decidedBy": "cn=alice/o=acme" })));
}

// ts: EvaluateAccess › matches a scalar field against the user's groups
// ts: EvaluateAccess › matches if any string of an array field yields a group of the user
// ts: EvaluateAccess › works with nested group membership already resolved into identity.groups
// ts: EvaluateAccess › supports the token anywhere in the template and nested field paths
// ts: EvaluateAccess › compares group names case-insensitively and NFKC-normalized
// ts: EvaluateAccess › never matches a missing, empty or non-string field
// ts: EvaluateAccess › reads the state selected by `when` (default before for doc_change)
// ts: EvaluateAccess › rejects an invalid template at evaluation time (fails closed)
#[test]
fn member_of_field_group() {
    const T: &str = "roomapprovers-{value}";
    let r1 = json!({ "roomId": "r1" });
    for (key, template, when, doc, groups, expected) in [
        ("roomId", T, "", r1.clone(), vec!["roomapprovers-r1"], true),
        ("roomId", T, "", json!({ "roomId": "r2" }), vec!["roomapprovers-r1"], false),
        ("roomId", T, "", r1.clone(), vec![], false),
        ("rooms", T, "", json!({ "rooms": ["r3", "r1"] }), vec!["roomapprovers-r1"], true),
        ("rooms", T, "", json!({ "rooms": ["r3", "r4"] }), vec!["roomapprovers-r1"], false),
        ("rooms", T, "", json!({ "rooms": [1, null, "r1"] }), vec!["roomapprovers-r1"], true),
        ("rooms", T, "", json!({ "rooms": [] }), vec!["roomapprovers-r1"], false),
        ("roomId", T, "", r1.clone(), vec!["facility-team", "roomapprovers-r1"], true),
        ("room.id", "approvers-{value}-rooms", "", json!({ "room": { "id": "r1" } }), vec!["approvers-r1-rooms"], true),
        ("room.id", "{value}", "", json!({ "room": { "id": "r1" } }), vec!["r1"], true),
        ("roomId", T, "", json!({ "roomId": "R1" }), vec!["roomapprovers-r1"], true),
        ("roomId", T, "", r1.clone(), vec!["RoomApprovers-R1"], true),
        ("roomId", T, "", json!({ "roomId": "\u{FF52}\u{FF11}" }), vec!["roomapprovers-r1"], true),
        ("roomId", T, "", json!({ "roomId": "of\u{FB01}ce" }), vec!["roomapprovers-office"], true),
        ("roomId", T, "", json!({}), vec!["roomapprovers-"], false),
        ("roomId", T, "", json!({ "roomId": "" }), vec!["roomapprovers-"], false),
        ("roomId", T, "", json!({ "roomId": 1 }), vec!["roomapprovers-1"], false),
        ("roomId", T, "", json!({ "roomId": { "id": "r1" } }), vec!["roomapprovers-r1"], false),
        ("roomId", T, "", json!({ "roomId": null }), vec!["roomapprovers-null"], false),
        ("roomId", T, "before", r1.clone(), vec!["roomapprovers-r1"], true),
        ("roomId", T, "after", r1.clone(), vec!["roomapprovers-r1"], false),
        ("roomId", T, "after", r1.clone(), vec!["roomapprovers-changed"], true),
        ("roomId", "roomapprovers-r1", "", r1.clone(), vec!["roomapprovers-r1"], false),
        ("roomId", "{value}{value}", "", r1.clone(), vec!["r1r1"], false),
    ] {
        let mut clause = json!({ "key": key, "op": "memberOfFieldGroup", "value": template });
        if !when.is_empty() {
            clause["when"] = json!(when);
        }
        let mut after = doc.clone();
        (after["roomId"], after["rooms"]) = (json!("changed"), json!(["changed"]));
        let content = Content::Known { before: Some(&doc), after: Some(&after) };
        let d = with_clause("doc_change", clause).decide("doc_change", "db", &who(&["$everyone"], &groups), content);
        assert_eq!(d.allowed, expected, "{key} {template} {when} {doc} {groups:?}");
    }
}

// ts: EvaluateAccess › is deterministic for JSON-like values
#[test]
fn equal_values() {
    assert!(deep_equal(&json!({ "a": [1, { "b": 2 }], "c": "x" }), &json!({ "c": "x", "a": [1, { "b": 2 }] })));
    assert!(!deep_equal(&json!([1, 2]), &json!([2, 1])));
    // Dates are numbers and bytes are lists here; there is no NaN or undefined.
    assert!(deep_equal(&json!(0), &json!(-0.0)) && deep_equal(&json!(1), &json!(1.0)));
    assert!(!deep_equal(&json!({ "a": null }), &json!({})));
}

// ts: EvaluateAccess › enforces a Tier 1 deny
// ts: EvaluateAccess › defers a Tier 2 allow over a baseline deny to the client
#[test]
fn what_a_server_decides() {
    let deny = rules(json!({}), &[rule("d", json!({ "action": "deny", "users_hashes": ["hashAlice"] }))]);
    assert!(!deny.decide("doc_change", "db", &alice(), Content::Unknown).allowed);
    let clause = json!({ "key": "myeditors", "op": "containsAny", "value": "${user.usernames}" });
    let d = with_clause("doc_change", clause).decide("doc_change", "db", &alice(), Content::Unknown);
    assert!(d.allowed && !d.by_fields);
}

// ts: EvaluateAccess › reads are open by default when a policy exists but does not deny reads
// ts: EvaluateAccess › denyDocRead blocks reads unless an allow rule matches the identity
// ts: EvaluateAccess › grants read access by group membership
// ts: EvaluateAccess › a deny rule overrides an allow rule (deny-overrides-allow)
// ts: EvaluateAccess › a per-db read policy overrides the tenant default
#[test]
fn reading_a_database() {
    let read = |id, action, hash| rule(id, json!({ "type": "doc_read", "dbid": "db", "action": action, "users_hashes": [hash] }));
    let bob = who(&["hashBob", "$everyone"], &[]);
    assert!(ok(&rules(json!({ "denyDocChange": true }), &[]), "doc_read", "db", &alice()));
    let closed = json!({ "denyDocRead": true });
    let r = rules(closed.clone(), &[read("r", "allow", "hashAlice")]);
    assert!(ok(&r, "doc_read", "db", &alice()) && !ok(&r, "doc_read", "db", &bob));
    let r = rules(closed.clone(), &[read("g", "allow", "hashTeam")]);
    assert!(ok(&r, "doc_read", "db", &who(&["hashAlice", "$everyone", "hashTeam"], &["team"])) && !ok(&r, "doc_read", "db", &alice()));
    let r = rules(json!({ "denyDocRead": false }), &[read("allow-all", "allow", "$everyone"), read("deny-alice", "deny", "hashAlice")]);
    assert!(!ok(&r, "doc_read", "db", &alice()) && ok(&r, "doc_read", "db", &bob));
    let mut r = rules(closed, &[]);
    r.databases.insert("db".into(), json!({ "denyDocRead": false }));
    assert!(ok(&r, "doc_read", "db", &alice()) && !ok(&r, "doc_read", "other", &alice()));
}

// ts: EvaluateAccess › master switch off->on->off lets historic changes through only while deactivated
// ts: EvaluateAccess › default policy deny->allow->deny gates changes per their trusted-time window
#[test]
fn rules_as_they_were() {
    for (key, open) in [("disableAllAccessChecksAndPolicies", true), ("denyDocChange", false)] {
        let (t, admin) = (tenant(), &people().admin_key);
        let then = |at: i64, fields: &[(&str, Value)]| {
            t.set_policy(admin, None, fields).unwrap();
            stamp(&t, "directory", at);
        };
        then(10, &[("denyDocChange", json!(true))]);
        then(20, &[(key, json!(open))]);
        then(30, &[(key, json!(!open))]);
        let d = t.directory().unwrap();
        assert!(d.rules_at(9).default.is_none());
        let allowed = [9, 15, 25, 35].map(|at| ok(&d.rules_at(at), "doc_change", "db", &alice()));
        assert_eq!(allowed, [true, false, true, false], "{key}");
    }
}

const ME: &str = "CN=testuser/O=testtenant";

// ts: DatabaseReadAccessGate › reads are open by default (no read policy) for granted users
// ts: DatabaseReadAccessGate › denyDocRead blocks a granted user unless a doc_read allow rule matches
// ts: DatabaseReadAccessGate › a per-database doc_read allow does not leak to other databases
// ts: DatabaseReadAccessGate › exempts the admin signing key and never gates the directory database
#[test]
fn databases_a_user_may_open() {
    let (t, admin) = (tenant(), &people().admin_key);
    let other = &people().other.to_public();
    t.register_user(admin, other, None).unwrap();
    t.set_policy(admin, None, &[]).unwrap();
    let me = &t.user().user_signing_public_key;
    assert!(t.open_db("main").is_ok() && t.db_access(me, "main").unwrap().refusal("main").is_none());

    t.set_policy(admin, None, &[("denyDocRead", json!(true))]).unwrap();
    t.set_rule(admin, &Rule { id: "read-main", op: "doc_read", db: "main", users: &[ME], ..Default::default() }).unwrap();
    assert!(t.open_db("main").is_ok() && t.db_access(me, "main").unwrap().refusal("main").is_none());
    assert!(t.open_db("secret").err().unwrap().to_string().contains("does not have read access"));
    assert!(t.db_access(&other.user_signing_public_key, "main").unwrap().refusal("main").is_some());
    assert!(t.db_access(admin_pem(), "secret").unwrap().refusal("secret").is_none());
    assert!(
        t.db_access(&other.user_signing_public_key, "directory").unwrap().refusal("directory").is_none() && t.open_db("directory").is_ok()
    );
}

// ts: DirectoryRestrictedDbPolicy › defaults to open mode and allows any database id
// ts: DirectoryRestrictedDbPolicy › restricted mode allows directory + listed ids and blocks the rest for a granted user
// ts: DirectoryRestrictedDbPolicy › exempts the tenant admin from the allowlist (signing-key bypass)
// ts: DirectoryRestrictedDbPolicy › treats a tenant without an acl_defaultpolicy as open
// ts: DirectoryRestrictedDbPolicy › validates allowedDbIds entries at write time
#[test]
fn listed_databases() {
    let (t, admin) = (tenant(), &people().admin_key);
    assert!(t.open_db("freeform").is_ok());
    t.set_policy(admin, None, &[]).unwrap();
    assert!(t.open_db("anything-goes").is_ok());
    let list = |ids: Value| t.set_policy(admin, None, &[("databaseCreationPolicy", json!("directory-restricted")), ("allowedDbIds", ids)]);
    list(json!(["main"])).unwrap();
    assert!(t.open_db("main").is_ok() && t.open_db("directory").is_ok());
    assert!(t.open_db("other").err().unwrap().to_string().contains("not in the tenant's allowed database list"));
    assert!(t.db_access(admin_pem(), "other").unwrap().refusal("other").is_none());
    assert!(list(json!(["bad id with spaces"])).is_err());
}

// ts: ServerPublicInfosAccess › cannot read the cleartext name (no default key) yet exposes the identity_hashes bundle
// ts: ServerPublicInfosAccess › matches a username-targeted Tier 1 rule by signing key, in hash space
// ts: ServerPublicInfosAccess › matches a group-targeted Tier 1 rule by signing key, in hash space
// ts: ServerPublicInfosAccess › still denies an identity that no rule targets (baseline deny)
#[test]
fn a_server_matches_hashes() {
    let (t, admin) = (tenant(), &people().admin_key);
    let other = people().other.to_public();
    t.register_user(admin, &other, None).unwrap();
    // One group inside another.
    t.add_to_group(admin, "Leads", &[&other.username]).unwrap();
    t.add_to_group(admin, "Staff", &["leads"]).unwrap();
    t.set_policy(admin, None, &[("denyDocCreate", json!(true)), ("denyDocChange", json!(true))]).unwrap();
    t.set_rule(admin, &Rule { id: "me", op: "doc_create", db: "crm", users: &[ME], ..Default::default() }).unwrap();
    t.set_rule(admin, &Rule { id: "staff", op: "doc_change", db: "crm", groups: &["STAFF"], ..Default::default() }).unwrap();
    let server = server_of(&t);
    let me = &t.user().user_signing_public_key;
    let seen = server.who(me, HEAD, false).unwrap();
    assert!(seen.username.is_empty() && seen.hashes.len() > 2);
    assert_eq!(t.who(me, HEAD, false).unwrap().username, ME);
    let may = |key: &str, op: &str, db: &str| {
        let (rules, who) = (server.directory().unwrap().rules_at(HEAD), server.who(key, HEAD, false).unwrap());
        let d = rules.decide(op, db, &who, Content::Unknown);
        d.allowed.then(|| d.rule.unwrap())
    };
    let their = &other.user_signing_public_key;
    assert_eq!(may(me, "doc_create", "crm").as_deref(), Some("me"));
    assert_eq!(may(their, "doc_change", "crm").as_deref(), Some("staff"));
    assert_eq!((may(their, "doc_create", "crm"), may(me, "doc_change", "crm"), may(me, "doc_create", "x")), (None, None, None));
}
