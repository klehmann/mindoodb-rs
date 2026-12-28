//! Whom a tenant trusts, and what its directory said at an earlier time. Counterparts of
//! TrustModel, DirectoryStateIntegration, DirectoryStateNode, DirectoryTimeTravel* and
//! UserDirectoryDatabase.
mod common;
use common::*;
use mindoodb_core::crypto::Witness;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::history::Revision;
use mindoodb_core::keys::PUBLIC_INFOS_KEY;
use mindoodb_core::rights::Rule;
use mindoodb_core::tenant::Kind;
use mindoodb_core::trust::{Directory, State, HEAD};
use mindoodb_core::{Entry, Identity, Store, Tenant};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

const ADMIN_ONLY: &str = "Admin-only database: only the admin key can modify data";

fn admin() -> &'static Identity {
    &people().admin_key
}
fn names(keys: &[&str]) -> BTreeSet<String> {
    keys.iter().map(|k| k.to_string()).collect()
}
fn witness() -> Witness {
    Witness::from_seed(&[7; 32]).unwrap()
}

// ---- TrustModel.test.ts

/// A tenant on the device of someone who has no grant, with what the others know.
fn stranger(t: &Tenant) -> Tenant {
    let s = Tenant::open(T, admin_pem(), &people().other, PW, bag(), None).unwrap();
    copy_directory(t, &s);
    s
}
fn not_granted(name: &str) -> String {
    format!("User \"{name}\" does not have tenant access yet; the tenant admin must grant access first.")
}
fn revoked(name: &str) -> String {
    format!("Device access revoked: the tenant admin revoked this device's access for \"{name}\".")
}

// ts: TrustModel › should reject a non-admin user without a grant
// ts: TrustModel › should reject document changes from untrusted users
#[test]
fn without_a_grant_nothing_opens() {
    let t = tenant();
    let s = stranger(&t);
    assert_eq!(why(s.open_db("shared-db")), not_granted(&people().other.username));
    assert!(!t.is_trusted(&people().other.user_signing_key_pair.public_key).unwrap());
}

// ts: TrustModel › should reject a revoked non-admin user
// ts: TrustModel › should enforce the access check before returning a cached database
// ts: TrustModel › should reject changes from revoked users after revocation
#[test]
fn a_revoked_user_is_locked_out() {
    let t = tenant();
    let b = second_device(&t);
    b.open_db("revoked-db").unwrap();
    t.open_db("cached-db").unwrap();
    for (who, on) in [(&people().other, &b), (&people().me, &t)] {
        let key = &who.user_signing_key_pair.public_key;
        assert!(t.is_trusted(key).unwrap());
        t.revoke_user(admin(), &who.username, None).unwrap();
        assert!(!t.is_trusted(key).unwrap());
        copy_directory(&t, &b);
        assert_eq!(why(on.open_db(if who.username == t.user().username { "cached-db" } else { "revoked-db" })), revoked(&who.username));
    }
}

// ts: TrustModel › should accept document changes from trusted users
// ts: TrustModel › should always trust the administration key
// ts: TrustModel › should validate registered user public keys
// ts: TrustModel › should use cache for repeated validations
#[test]
fn who_is_trusted() {
    let (t, p) = (tenant(), people());
    let trusted = |p: &mindoodb_core::user::PrivateUserId| t.is_trusted(&p.user_signing_key_pair.public_key).unwrap();
    for _ in 0..3 {
        assert_eq!([trusted(&p.admin), trusted(&p.me), trusted(&p.other)], [true, true, false]);
    }
    let b = second_device(&t);
    let db = b.open_db("trusted-db").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    db.change(&mut doc, &[("title", json!("Created by trusted user"))]).unwrap();
    assert!(trusted(&p.other));
    let theirs = t.open_db("trusted-db").unwrap();
    pull(&theirs, &db);
    assert_eq!(theirs.get(&doc.id).unwrap().get("title").unwrap(), Some(json!("Created by trusted user")));
}

// ts: TrustModel › should open directory database with adminOnlyDb flag
// ts: TrustModel › should enforce adminOnlyDb for directory regardless of options passed
// ts: TrustModel › should throw error when non-admin user tries to create document in directory
// ts: TrustModel › should throw error when non-admin user tries to change document in directory
// ts: TrustModel › should throw error when non-admin user tries to delete document in directory
// ts: TrustModel › should allow admin key to create, change, delete, and undelete documents in directory
#[test]
fn only_the_admin_writes_to_the_directory() {
    let t = tenant();
    let db = t.open_db("directory").unwrap();
    assert!(db.is_admin_only() && !t.open_db("my-regular-db").unwrap().is_admin_only());
    let new = NewDoc { signer: Some(admin()), key_id: Some(PUBLIC_INFOS_KEY), ..Default::default() };
    let mut doc = db.create_doc(new).unwrap();

    let b = second_device(&t);
    let theirs = b.open_db("directory").unwrap();
    assert!(why(theirs.create(None, &[])).contains(ADMIN_ONLY));
    assert!(why(theirs.change(&mut theirs.get(&doc.id).unwrap(), &[("testField", json!("test value"))])).contains(ADMIN_ONLY));
    assert!(why(theirs.delete(&doc.id)).contains(ADMIN_ONLY));

    db.edit_with(admin(), &mut doc, |d| d.set("testField", "admin created this")).unwrap();
    db.delete_as(admin(), &doc.id).unwrap();
    assert!(why(db.get(&doc.id)).contains("deleted"));
    db.undelete_as(admin(), &doc.id).unwrap();
    let doc = db.get(&doc.id).unwrap();
    assert!(!doc.deleted);
    assert_eq!(doc.get("testField").unwrap(), Some(json!("admin created this")));
}

// ts: TrustModel › should ignore directory entries not signed by admin key
#[test]
fn directory_entries_of_others_do_not_count() {
    let t = tenant();
    let before = t.open_db("directory").unwrap().doc_ids(&[]).unwrap();
    let other = people().other.unlock(PW).unwrap();
    let key = &people().other.user_signing_key_pair.public_key;
    let fields = [
        ("form", json!("useroperation")),
        ("type", json!("grantaccess")),
        ("username_hash", json!("x")),
        ("userSigningPublicKey", json!(key)),
        ("userKeyPairs", json!([{ "signingPublicKey": key, "encryptionPublicKey": "e" }])),
    ];
    let forged =
        |who: &Identity, id: &str| mindoodb_core::doc::Document::create_as(id, PUBLIC_INFOS_KEY, &bag().ring(T), who, &fields).unwrap().1;
    t.open_db("directory").unwrap().store().put(&[forged(&other, "forged")]).unwrap();
    assert!(!t.is_trusted(key).unwrap());
    assert_eq!(t.open_db("directory").unwrap().doc_ids(&[]).unwrap(), before);
    // The same by the administrator does.
    t.open_db("directory").unwrap().store().put(&[forged(admin(), "real")]).unwrap();
    assert!(t.is_trusted(key).unwrap());
}

// ---- UserDirectoryDatabase.test.ts

// ts: UserDirectoryDatabase › lets a normal user open userdirectory and create a document, but not write directory
// ts: UserDirectoryDatabase › stays openable when the tenant database list is restricted
#[test]
fn everyone_has_the_user_directory() {
    let t = tenant();
    let hash = t.grants(&t.user().username).unwrap()[0].1["username_hash"].clone();
    let users = t.open_db("userdirectory").unwrap();
    assert!(!users.is_admin_only());
    let values = json!({ "username_hash": hash }).as_object().unwrap().clone();
    let doc = users.create_doc(NewDoc { key_id: Some(PUBLIC_INFOS_KEY), values, ..Default::default() }).unwrap();
    assert_eq!(doc.get("username_hash").unwrap(), Some(hash));
    assert!(why(t.open_db("directory").unwrap().create(None, &[])).contains(ADMIN_ONLY));

    let listed = [("databaseCreationPolicy", json!("directory-restricted")), ("allowedDbIds", json!(["main"]))];
    t.set_policy(admin(), None, &listed).unwrap();
    t.open_db("userdirectory").unwrap();
    t.open_db("main").unwrap();
    assert!(why(t.open_db("other")).contains("not in the tenant's allowed database list"));
    let known = t.known_databases().unwrap();
    assert!(["directory", "userdirectory"].iter().all(|db| known.iter().any(|k| k == db)));
}

// ts: UserDirectoryDatabase › clears the local userdirectory copy on wipeLocalTenant
#[test]
fn wiping_leaves_nothing_of_the_tenant() {
    let dir = Dir::new("wipe");
    let t = open_in(Some(dir.0.clone()));
    t.register_user(admin(), &people().me.to_public(), None).unwrap();
    let hash = t.grants(&t.user().username).unwrap()[0].1["username_hash"].clone();
    let values = json!({ "username_hash": hash }).as_object().unwrap().clone();
    t.open_db("userdirectory").unwrap().create_doc(NewDoc { key_id: Some(PUBLIC_INFOS_KEY), values, ..Default::default() }).unwrap();
    t.open_db("crm").unwrap().create(None, &[("a", json!(1))]).unwrap();
    drop(t);
    // Also what was not opened since the start, and only this tenant's keys.
    let mut keys = bag();
    keys.set("another", "default", vec![3; 32], None).unwrap();
    let t = Tenant::open(T, admin_pem(), &people().me, PW, keys, Some(dir.0.clone())).unwrap();
    t.wipe().unwrap();
    for db in ["directory", "userdirectory", "crm"] {
        assert_eq!(t.store(db, Kind::Docs).unwrap().lock().unwrap().count().unwrap(), 0, "{db}");
    }
    assert!(t.keys().key_ids(T).is_empty());
    assert_eq!(t.keys().key_ids("another"), ["default"]);
    assert_eq!(why(t.open_db("crm")), not_granted(&people().me.username));
}

// ts: RemoteWipe › tells a revoked device that its access was revoked (not that it was never granted)
// ts: RemoteWipe › keeps the 'not granted yet' error for a device that was never granted
#[test]
fn a_device_learns_that_it_shall_wipe() {
    use mindoodb_core::tenant::DeviceAccessRevoked;
    let t = tenant();
    let e = stranger(&t).open_db("crm").err().unwrap();
    assert!(e.downcast_ref::<DeviceAccessRevoked>().is_none() && !DeviceAccessRevoked::is_in(&e.to_string()));
    assert_eq!(e.to_string(), not_granted(&people().other.username));

    let b = second_device(&t);
    let (name, key) = (&people().other.username, people().other.user_signing_key_pair.public_key.as_str());
    t.revoke_user(admin(), name, Some(&[key])).unwrap();
    copy_directory(&t, &b);
    let error = || b.open_db("crm").err().unwrap();
    assert_eq!(error().downcast_ref(), Some(&DeviceAccessRevoked { username: name.clone(), wipe_requested: false }));
    t.request_wipe(admin(), name, &[key]).unwrap();
    copy_directory(&t, &b);
    assert_eq!(error().downcast_ref(), Some(&DeviceAccessRevoked { username: name.clone(), wipe_requested: true }));
    assert!(DeviceAccessRevoked::is_in(&error().to_string()));
}

// ts: RemoteWipe › checkAndApplyRemoteWipe deletes the local tenant when this device is targeted
// ts: RemoteWipe › checkAndApplyRemoteWipe is a no-op for a device that is not targeted
#[test]
fn a_device_wipes_when_asked() {
    let t = tenant();
    let b = second_device(&t);
    b.open_db("crm").unwrap().create(None, &[("name", json!("ACME"))]).unwrap();
    let count = |db: &str| b.store(db, Kind::Docs).unwrap().lock().unwrap().count().unwrap();
    // Somebody else's device.
    t.request_wipe(admin(), &people().me.username, &[&people().me.user_signing_key_pair.public_key]).unwrap();
    copy_directory(&t, &b);
    assert!(!b.wipe_if_requested().unwrap());
    assert!(count("crm") > 0 && count("directory") > 0);
    t.request_wipe(admin(), &people().other.username, &[&people().other.user_signing_key_pair.public_key]).unwrap();
    copy_directory(&t, &b);
    assert!(b.wipe_if_requested().unwrap());
    assert_eq!((count("crm"), count("directory")), (0, 0));
}

// ---- DirectoryStateIntegration.test.ts

// ts: DirectoryStateIntegration › projects the default policy document into the chain head
// ts: DirectoryStateIntegration › projects an access-control rule document into the chain head
// ts: DirectoryStateIntegration › projects user grants into usersByHash and the reverse signing-key index
#[test]
fn documents_become_the_state() {
    let t = tenant();
    let acl = |kind: &str| vec![("form", json!("accesscontrol")), ("type", json!(kind))];
    write_as_admin(&t, "acl_defaultpolicy", &[acl("defaultpolicy"), vec![("denyDocChange", json!(true))]].concat());
    let rule = [("ruleId", json!("ruleOne")), ("dbid", json!("*")), ("action", json!("allow")), ("users_hashes", json!(["$everyone"]))];
    write_as_admin(&t, "acl_rule_ruleOne", &[acl("doc_change"), rule.to_vec()].concat());
    let now = t.directory().unwrap().state_at(HEAD);
    assert_eq!(now.rules.default.as_ref().unwrap()["denyDocChange"], true);
    assert_eq!(now.rules.rules.iter().map(|r| (&r["ruleId"], &r["action"])).collect::<Vec<_>>(), [(&json!("ruleOne"), &json!("allow"))]);
    let me: String = people().me.user_signing_key_pair.public_key.split_whitespace().collect();
    assert_eq!(now.devices, BTreeSet::from([me]));
}

// ---- DirectoryStateNode.test.ts

/// Directory documents with receipts from chosen times.
struct Past {
    t: Tenant,
    entries: Vec<Entry>,
}
impl Past {
    fn new() -> Self {
        Self { t: open_in(None), entries: vec![] }
    }
    fn db(&self) -> Db<'_> {
        self.t.open_db("directory").unwrap()
    }
    /// Without a time no server has seen it.
    fn write(&mut self, id: &str, at: impl Into<Option<i64>>, f: impl FnOnce(&Db)) {
        let (at, db) = (at.into(), self.db());
        let old: BTreeSet<String> = db.store().doc_metas(id).unwrap().into_iter().map(|m| m.id).collect();
        f(&db);
        let mut new = db.store().doc_entries(id).unwrap();
        new.retain(|e| !old.contains(&e.meta.id));
        for e in &mut new {
            at.iter().for_each(|at| witness().stamp(&mut e.meta, "directory", *at));
        }
        drop(db);
        self.entries.extend(new);
    }
    fn put(&mut self, id: &str, at: impl Into<Option<i64>>, fields: Value) {
        self.write(id, at, |db| {
            let fields: Vec<(&str, Value)> = fields.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
            match db.find(id).unwrap() {
                None => {
                    let values = fields.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
                    let new = NewDoc { id: Some(id), signer: Some(admin()), key_id: Some(PUBLIC_INFOS_KEY), values, ..Default::default() };
                    _ = db.create_docs(&[new]).unwrap()
                }
                Some(mut doc) => db.edit_with(admin(), &mut doc, |d| fields.iter().try_for_each(|(k, v)| d.set(*k, v.clone()))).unwrap(),
            }
        });
    }
    fn delete(&mut self, id: &str, at: i64) {
        self.write(id, at, |db| db.delete_as(admin(), id).unwrap());
    }
    fn undelete(&mut self, id: &str, at: i64) {
        self.write(id, at, |db| db.undelete_as(admin(), id).unwrap());
    }
    fn policy(&mut self, at: impl Into<Option<i64>>, deny: bool) {
        self.put("acl_defaultpolicy", at, json!({ "form": "accesscontrol", "type": "defaultpolicy", "denyDocChange": deny }));
    }
    fn rule(&mut self, id: &str, at: i64, action: &str) {
        let rule = json!({ "form": "accesscontrol", "type": "doc_change", "ruleId": id, "dbid": "*", "users_hashes": ["$everyone"], "action": action });
        self.put(&format!("acl_rule_{id}"), at, rule);
    }
    fn grant(&mut self, id: &str, at: i64, user: &str, keys: &[&str]) {
        self.put(id, at, grant(user, keys));
    }
    fn group(&mut self, id: &str, at: i64, members: &[&str]) {
        self.named_group("Team", id, at, members);
    }
    fn named_group(&mut self, name: &str, id: &str, at: i64, members: &[&str]) {
        self.put(id, at, json!({ "form": "group", "type": "group", "groupName": name, "members_hashes": members }));
    }
    fn witness(&mut self, id: &str, at: i64, key: &str) {
        self.put(id, at, json!({ "form": "accesscontrol", "type": "trustedwitness", "witnessPublicKey": key }));
    }
    fn read(&self) -> Directory {
        read(&self.entries)
    }
}
fn grant(user: &str, keys: &[&str]) -> Value {
    let pairs: Vec<Value> = keys.iter().map(|k| json!({ "signingPublicKey": k, "encryptionPublicKey": format!("enc-{k}") })).collect();
    json!({ "form": "useroperation", "type": "grantaccess", "username_hash": user, "userKeyPairs": pairs })
}
fn read(entries: &[Entry]) -> Directory {
    let mut store = Store::in_memory().unwrap();
    store.put(entries).unwrap();
    Directory::load(&store, None, &bag().ring(T), admin_pem()).unwrap()
}
fn denies(s: &State) -> Option<bool> {
    s.rules.default.as_ref().map(|p| p["denyDocChange"] == true)
}
fn rules(s: &State) -> Vec<(String, String)> {
    let text = |v: &Value| v.as_str().unwrap().to_string();
    let mut all: Vec<_> = s.rules.rules.iter().map(|r| (text(&r["ruleId"]), text(&r["action"]))).collect();
    all.sort();
    all
}

// ts: DirectoryStateNode › starts as an empty genesis node
// ts: DirectoryStateNode › supports time travel: state at an earlier T differs from head
// ts: DirectoryStateNode › shares unchanged collections by pointer (copy-on-write)
// ts: DirectoryStateNode › adds and removes rules, replacing same-id rules
// ts: DirectoryStateNode › nodeCovering returns an empty node for times before any state
#[test]
fn rules_as_they_were() {
    let empty = read(&[]).state_at(HEAD);
    assert!(empty.rules.default.is_none() && empty.rules.databases.is_empty() && empty.rules.rules.is_empty());
    assert!(empty.devices.is_empty() && empty.witnesses.is_empty() && empty.groups.is_empty());

    let mut p = Past::new();
    p.policy(100, false);
    p.policy(200, true);
    p.rule("r1", 300, "allow");
    p.rule("r1", 400, "deny");
    p.delete("acl_rule_r1", 500);
    let d = p.read();
    let at = |at: i64| d.state_at(at);
    assert_eq!([-1, 50, 100, 150, 200, HEAD].map(|t| denies(&at(t))), [None, None, Some(false), Some(false), Some(true), Some(true)]);
    let one = |action: &str| vec![("r1".to_string(), action.to_string())];
    assert_eq!([299, 350, 450, 500].map(|t| rules(&at(t))), [vec![], one("allow"), one("deny"), vec![]]);
    // Nothing is put together twice for a stretch without a change.
    assert!(Arc::ptr_eq(&at(300).rules, &at(399).rules) && !Arc::ptr_eq(&at(300).rules, &at(400).rules));
}

// ts: DirectoryStateNode › tracks grants with a reverse signing-key index and supports revocation
// ts: DirectoryStateNode › unions device keys across grant documents sharing a username_hash
// ts: DirectoryStateNode › deactivates the user when every contributing grant has empty keys
// ts: DirectoryStateNode › applies and removes trusted witnesses
#[test]
fn devices_and_witnesses_as_they_were() {
    let mut p = Past::new();
    p.grant("gdoc1", 100, "hashA", &["signA1"]);
    p.grant("gdoc2", 200, "hashA", &["signA2"]);
    p.witness("acl_trustedwitness_w", 250, "WPUB");
    p.delete("gdoc2", 300);
    p.grant("gdoc1", 400, "hashA", &[]);
    p.delete("acl_trustedwitness_w", 450);
    let d = p.read();
    let devices = |at| d.state_at(at).devices;
    assert_eq!(devices(99), names(&[]));
    assert_eq!(devices(150), names(&["signA1"]));
    assert_eq!(devices(250), names(&["signA1", "signA2"]));
    assert_eq!(devices(350), names(&["signA1"]));
    assert_eq!(devices(HEAD), names(&[]));
    assert_eq!(d.user_hash_at("signA1\n", 150), Some("hashA"));
    assert_eq!(d.user_hash_at("signA1", HEAD), None);
    assert_eq!([200, 250, 449, 450].map(|t| d.state_at(t).witnesses.len()), [0, 1, 1, 0]);
}

// ts: DirectoryStateNode › removes a document's contribution and recomputes the union
// ts: DirectoryStateNode › unions members across documents sharing a name, by trusted time
// ts: DirectoryStateNode › drops the group entirely when its last document is removed
#[test]
fn groups_as_they_were() {
    let mut p = Past::new();
    p.group("gdoc1", 100, &["x"]);
    p.group("gdoc2", 200, &["y"]);
    p.delete("gdoc2", 300);
    p.delete("gdoc1", 400);
    let d = p.read();
    let team = |at| d.state_at(at).groups.remove("team");
    assert_eq!([99, 150, 250, 350, HEAD].map(team), [None, Some(names(&["x"])), Some(names(&["x", "y"])), Some(names(&["x"])), None]);
}

// ts: DirectoryStateNode › moves a document's members to the new name when it is renamed
#[test]
fn a_group_gets_another_name() {
    let mut p = Past::new();
    p.group("gdoc1", 100, &["x"]);
    p.group("gdoc2", 150, &["y"]);
    p.named_group("crew", "gdoc1", 200, &["x"]);
    let d = p.read();
    let group = |name: &str, at| d.state_at(at).groups.remove(name);
    assert_eq!([group("team", HEAD), group("crew", HEAD)], [Some(names(&["y"])), Some(names(&["x"]))]);
    assert_eq!([group("team", 150), group("crew", 150)], [Some(names(&["x", "y"])), None]);
}

/// Membership counts from when to when it lasted, also for what is judged later.
#[test]
fn members_count_while_they_are_in_the_group() {
    let t = tenant();
    let me = people().me.username.as_str();
    t.add_to_group(admin(), "editors", &[me]).unwrap();
    stamp(&t, "directory", 1000);
    t.remove_from_group(admin(), "editors", &[me]).unwrap();
    stamp(&t, "directory", 2000);
    let groups = |at| t.who(&people().me.user_signing_key_pair.public_key, at, false).unwrap().groups;
    assert_eq!([999, 1000, 1999, 2000, HEAD].map(groups).map(|g| g.len()), [0, 1, 1, 0, 0]);
}

// ts: DirectoryStateNode › reproduces identical getStateAt answers across many trusted times
#[test]
fn another_copy_gives_the_same_answers() {
    let mut p = Past::new();
    p.policy(100, false);
    p.rule("r1", 150, "allow");
    p.grant("grant", 175, "hashA", &["signA"]);
    p.group("gdoc1", 180, &["x"]);
    p.policy(200, true);
    p.rule("r1", 250, "deny");
    p.group("gdoc2", 275, &["y"]);
    p.grant("grant", 300, "hashA", &[]);
    p.delete("acl_rule_r1", 350);
    let (a, dir) = (p.read(), Dir::new("copy"));
    Store::open_dir(dir.0.clone()).unwrap().put(&p.entries).unwrap();
    let b = Directory::load(&Store::open_dir(dir.0.clone()).unwrap(), None, &bag().ring(T), admin_pem()).unwrap();
    for at in [50, 100, 125, 160, 180, 199, 200, 260, 280, 310, 360] {
        assert_eq!(sum(&a.state_at(at)), sum(&b.state_at(at)), "at {at}");
    }
}

// ts: DirectoryStateNode › matches two devices of the same person
// ts: DirectoryStateNode › does not match devices of different people
// ts: DirectoryStateNode › resolves the creator at creation time so retiring the creating device keeps authorship
// ts: DirectoryStateNode › rejects a signer whose device was revoked at change time
// ts: DirectoryStateNode › falls back to device-key equality for keys that never appear in a grant
#[test]
fn devices_of_one_person() {
    let mut p = Past::new();
    p.grant("alice", 100, "alice", &["dev1", "dev2"]);
    p.grant("bob", 110, "bob", &["b1"]);
    p.grant("alice", 200, "alice", &["dev2"]);
    let d = p.read();
    assert!(d.is_same_person(("dev1", 150), ("dev2", 150)));
    assert!(!d.is_same_person(("dev1", 150), ("b1", 150)));
    // The device that created it is retired. Who it belonged to stays known.
    assert!(d.is_same_person(("dev1", 150), ("dev2", HEAD)));
    assert!(d.is_same_person(("dev1", HEAD), ("dev2", HEAD)));
    assert!(!d.is_same_person(("dev2", 150), ("dev1", HEAD)));
    assert!(d.is_same_person(("admin-key", HEAD), ("admin-key", HEAD)));
    assert!(!d.is_same_person(("admin-key", HEAD), ("other-key", HEAD)));
}

// ts: DirectoryStateNode › names the person of a device that was granted and retired at one trusted time
#[test]
fn a_device_granted_and_retired_at_one_time() {
    let mut p = Past::new();
    p.grant("alice", 100, "alice", &["dev1", "dev2"]);
    let mut without = grant("alice", &["dev2"]);
    without["revokedUserKeyPairs"] = json!([{ "signingPublicKey": "dev1", "encryptionPublicKey": "enc-dev1", "revokedAt": 100 }]);
    p.put("alice", 100, without);
    p.grant("bob", 110, "bob", &["b1"]);
    let d = p.read();
    assert_eq!(d.user_hash_at("dev1", HEAD), None);
    assert_eq!([99, 100, HEAD].map(|at| d.creator_hash_at("dev1", at)), [None, Some("alice"), Some("alice")]);
    assert!(d.is_same_person(("dev1", HEAD), ("dev2", HEAD)));
    assert!(!d.is_same_person(("dev1", HEAD), ("b1", HEAD)));
    // The retired device itself still acts for nobody.
    assert!(!d.is_same_person(("dev2", HEAD), ("dev1", HEAD)));
    assert!(!d.is_same_person(("dev1", HEAD), ("dev1", HEAD)));
}

// ---- DirectoryTimeTravelIndex.test.ts

// ts: DirectoryTimeTravelIndex › absorbs an out-of-trusted-time-order insert by re-sorting on rebuild
// ts: DirectoryTimeTravelIndex › supersedes a revision in place when re-emitted for the same entry id
// ts: DirectoryTimeTravelIndex › tracks un-witnessed revisions and clears them on witness or reset
#[test]
fn receipts_decide_the_order() {
    let mut p = Past::new();
    p.policy(100, false);
    p.policy(200, true);
    // Arrives last and belongs in between.
    p.rule("late", 150, "allow");
    // Not seen by a server yet: it counts from now on, not for the past.
    p.policy(None, false);
    let d = p.read();
    assert_eq!([120, 150, 199].map(|t| rules(&d.state_at(t)).len()), [0, 1, 1]);
    assert_eq!(
        [150, 200, mindoodb_core::now_ms() + 1000, HEAD].map(|t| denies(&d.state_at(t))),
        [Some(false), Some(true), Some(true), Some(false)]
    );
    // Then it has a time, and the first one gets a later one.
    witness().stamp(&mut p.entries.last_mut().unwrap().meta, "directory", 300);
    let d = p.read();
    assert_eq!([299, 300].map(|t| denies(&d.state_at(t))), [Some(true), Some(false)]);
    let first = p.entries.iter().position(|e| e.meta.received_at == Some(100)).unwrap();
    for e in &mut p.entries[first..] {
        if e.meta.received_at == Some(100) {
            witness().stamp(&mut e.meta, "directory", 250);
        }
    }
    let d = p.read();
    assert_eq!([120, 199].map(|t| denies(&d.state_at(t))), [None, None]);
    assert_eq!(denies(&d.state_at(300)), Some(false));
}

/// Taking something away works at once, before any server has seen it.
#[test]
fn an_unconfirmed_revocation_counts() {
    let mut p = Past::new();
    p.grant("alice", 100, "alice", &["dev1", "dev2"]);
    p.witness("acl_trustedwitness_w", 100, "WPUB");
    p.put("alice", None, grant("alice", &["dev1"]));
    p.write("acl_trustedwitness_w", None, |db| db.delete_as(admin(), "acl_trustedwitness_w").unwrap());
    let d = p.read();
    assert_eq!([150, HEAD].map(|at| d.state_at(at).devices.len()), [2, 1]);
    assert_eq!([150, HEAD].map(|at| d.state_at(at).witnesses.len()), [1, 0]);
    assert!(!d.is_granted_at("dev2", HEAD) && d.user_hash_at("dev2", HEAD).is_none());
}

// ---- DirectoryTimeTravelOracle.test.ts

/// The state in a form that can be compared.
fn sum(s: &State) -> Vec<String> {
    let policy = |p: &Value| format!("{}/{}", p["denyDocChange"] == true, p["disableAllAccessChecksAndPolicies"] == true);
    let mut out: Vec<String> = s.rules.default.iter().map(|p| format!("default {}", policy(p))).collect();
    out.extend(s.rules.databases.iter().map(|(db, p)| format!("db {db} {}", policy(p))));
    out.extend(s.rules.rules.iter().map(|r| format!("rule {} {} {} {}", r["type"], r["ruleId"], r["action"], r["dbid"])));
    out.extend(s.witnesses.iter().map(|w| format!("witness {w}")));
    out.extend(s.devices.iter().map(|k| format!("device {k}")));
    out.extend(s.groups.iter().map(|(g, m)| format!("group {g} {m:?}")));
    out.sort();
    out
}
/// Repeatable random numbers.
struct Dice(u64);
impl Dice {
    fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n
    }
    fn yes(&mut self) -> bool {
        self.below(2) == 0
    }
}
/// The documents of a made up directory with their versions: when, and with what.
type Versions = BTreeMap<String, Vec<(i64, Option<Value>)>>;

fn content(id: &str, dice: &mut Dice) -> Value {
    let policy = |dice: &mut Dice| json!({ "form": "accesscontrol", "type": "defaultpolicy", "denyDocChange": dice.yes(), "disableAllAccessChecksAndPolicies": dice.yes() });
    let (kind, name) = id.rsplit_once('_').unwrap();
    match kind {
        "acl_rule" => json!({ "form": "accesscontrol", "type": if name == "a" { "doc_read" } else { "doc_change" }, "ruleId": name,
            "dbid": if dice.yes() { "*" } else { "db1" }, "action": if dice.yes() { "allow" } else { "deny" }, "users_hashes": ["$everyone"] }),
        "acl_trustedwitness" => json!({ "form": "accesscontrol", "type": "trustedwitness", "witnessPublicKey": format!("witness{name}") }),
        "grant" => match dice.below(5) {
            0 | 1 => grant(name, &[]),
            2 => grant(name, &[&format!("sign{name}1")]),
            _ => grant(name, &[&format!("sign{name}1"), &format!("sign{name}2")]),
        },
        "group" => json!({ "form": "group", "type": "group", "groupName": if name == "a" { "Engineers" } else { "engineers" },
            "members_hashes": (0..1 + dice.below(3)).map(|i| format!("m{name}{i}")).collect::<Vec<_>>() }),
        _ => policy(dice),
    }
}
/// `n` changes in the order they were made. Their receipts come at any time, but for one
/// document in this order.
fn random(seed: u64, n: usize) -> (Past, Versions) {
    const DOCS: [&str; 13] = [
        "acl_defaultpolicy",
        "acl_dbpolicy_alpha",
        "acl_dbpolicy_beta",
        "acl_rule_a",
        "acl_rule_b",
        "acl_rule_c",
        "acl_trustedwitness_1",
        "acl_trustedwitness_2",
        "grant_a",
        "grant_b",
        "group_a",
        "group_b",
        "group_c",
    ];
    let (mut dice, mut p, mut all) = (Dice(seed), Past::new(), Versions::new());
    for _ in 0..n {
        let id = DOCS[dice.below(DOCS.len())];
        let versions = all.entry(id.to_string()).or_default();
        let at = versions.last().map_or(0, |(at, _)| *at) + 10 * (1 + dice.below(15) as i64);
        let last = versions.iter().rev().find_map(|(_, v)| v.clone());
        let next = match versions.last() {
            Some((_, None)) => {
                p.undelete(id, at);
                last
            }
            Some(_) if dice.below(3) == 0 => {
                p.delete(id, at);
                None
            }
            _ => {
                let v = content(id, &mut dice);
                p.put(id, at, v.clone());
                Some(v)
            }
        };
        versions.push((at, next));
    }
    (p, all)
}
/// Document by document, without the code that is tested.
fn expected(all: &Versions, at: i64) -> Vec<String> {
    let mut s = State { rules: Arc::default(), devices: names(&[]), witnesses: names(&[]), groups: BTreeMap::new() };
    let mut r = mindoodb_core::access::Rules::default();
    for (id, versions) in all {
        let past: Vec<_> = versions.iter().filter(|(t, _)| *t <= at).map(|(_, v)| v.clone()).collect();
        if id.contains("policy") {
            // A deleted one stays in force.
            let Some(v) = past.into_iter().rev().flatten().next() else { continue };
            match id.strip_prefix("acl_dbpolicy_") {
                Some(db) => _ = r.databases.insert(db.into(), v),
                None => r.default = Some(v),
            }
            continue;
        }
        let Some(Some(v)) = past.last().cloned() else { continue };
        let list = |v: &Value| v.as_array().unwrap().clone();
        let text = |v: &Value| v.as_str().unwrap().to_string();
        match id.rsplit_once('_').unwrap().0 {
            "acl_rule" => r.rules.push(v),
            "acl_trustedwitness" => _ = s.witnesses.insert(text(&v["witnessPublicKey"])),
            "grant" => s.devices.extend(list(&v["userKeyPairs"]).iter().map(|k| text(&k["signingPublicKey"]))),
            _ => s.groups.entry("engineers".into()).or_default().extend(list(&v["members_hashes"]).iter().map(text)),
        }
    }
    s.rules = Arc::new(r);
    sum(&s)
}
fn times(all: &Versions) -> BTreeSet<i64> {
    all.values().flatten().flat_map(|(at, _)| [at - 1, *at, at + 1]).chain([0, 100_000, HEAD]).collect()
}
fn assert_as_expected(d: &Directory, all: &Versions, about: &str) {
    for at in times(all) {
        assert_eq!(sum(&d.state_at(at)), expected(all, at), "{about}, at {at}");
    }
}

// ts: DirectoryTimeTravelOracle › getStateAt(T) matches an independent brute-force fold across random histories
#[test]
fn random_histories() {
    for seed in 1..=25 {
        let (p, all) = random(seed, 15 + seed as usize);
        assert_as_expected(&p.read(), &all, &format!("seed {seed}"));
    }
}

// ts: DirectoryTimeTravelOracle › arrival (upsert) order is irrelevant: shuffled order yields identical time-travel
// ts: DirectoryTimeTravelOracle › incremental rebuilds equal a single from-scratch rebuild
#[test]
fn random_histories_in_any_order() {
    for seed in 100..=110 {
        let (mut p, all) = random(seed, 30);
        let mut dice = Dice(seed);
        for i in (1..p.entries.len()).rev() {
            p.entries.swap(i, dice.below(i + 1));
        }
        assert_as_expected(&p.read(), &all, &format!("seed {seed}, shuffled"));
        // One after the other, with somebody asking each time.
        let mut store = Store::in_memory().unwrap();
        let mut d = None;
        for e in &p.entries {
            store.put(std::slice::from_ref(e)).unwrap();
            let now = Directory::load(&store, None, &bag().ring(T), admin_pem()).unwrap();
            now.state_at(HEAD);
            d = Some(now);
        }
        assert_as_expected(&d.unwrap(), &all, &format!("seed {seed}, step by step"));
    }
}

// ---- DirectoryTimeTravelHistory.test.ts

fn revisions(db: &Db, id: &str) -> Vec<Revision> {
    db.doc_revisions_since(id, 0).unwrap().map(Result::unwrap).collect()
}

// ts: DirectoryTimeTravelHistory › regression: getStateAt returns the intermediate policy, head the latest
// ts: DirectoryTimeTravelHistory › revision feed yields every revision of an in-place-edited doc (doc-grain yields one)
// ts: DirectoryTimeTravelHistory › single-doc revision feed matches the all-docs stream restricted to that doc
#[test]
fn a_policy_that_was_changed() {
    let t = tenant();
    let id = "acl_defaultpolicy";
    for (at, deny) in [(1000, false), (2000, true)] {
        t.set_policy(admin(), None, &[("denyDocChange", json!(deny))]).unwrap();
        stamp(&t, "directory", at);
    }
    let db = t.open_db("directory").unwrap();
    let all = revisions(&db, id);
    let policies: Vec<_> = all.iter().filter_map(|r| Some((r.trusted_time, r.doc.get("denyDocChange").unwrap()?))).collect();
    assert!(policies.contains(&(1000, json!(false))) && policies.last() == Some(&(2000, json!(true))));
    assert!(all.windows(2).all(|w| w[0].trusted_time <= w[1].trusted_time));
    let d = t.directory().unwrap();
    assert_eq!([999, 1000, 1999, 2000, HEAD].map(|at| denies(&d.state_at(at))), [None, Some(false), Some(false), Some(true), Some(true)]);

    let entries = |r: Vec<Revision>| r.into_iter().map(|r| r.entry.id).collect::<Vec<_>>();
    let mut every: Vec<Revision> = db.revisions_since(0).unwrap().map(Result::unwrap).collect();
    every.retain(|r| r.entry.doc_id == id);
    assert_eq!(entries(every), entries(all));
    assert_eq!(db.changes_since(0).unwrap().filter(|c| c.as_ref().unwrap().doc_id == id).count(), 1);
}

// ts: DirectoryTimeTravelHistory › grant then full revoke: history shows active before, revoked at head
// ts: DirectoryTimeTravelHistory › rule add then delete: present in history, absent at head
#[test]
fn what_was_taken_away_again() {
    let t = tenant();
    let key = &people().other.user_signing_key_pair.public_key;
    t.register_user(admin(), &people().other.to_public(), None).unwrap();
    t.set_rule(admin(), &Rule { id: "histRule", op: "doc_change", pseudo: &["$everyone"], ..Default::default() }).unwrap();
    assert!(t.directory().unwrap().is_granted_at(key, HEAD));
    assert_eq!(rules(&t.directory().unwrap().state_at(HEAD)).len(), 1);
    stamp(&t, "directory", 1000);
    t.revoke_user(admin(), &people().other.username, None).unwrap();
    t.delete_rule(admin(), "histRule").unwrap();
    stamp(&t, "directory", 2000);
    let d = t.directory().unwrap();
    assert_eq!([999, 1000, 1999, 2000, HEAD].map(|at| d.is_granted_at(key, at)), [false, true, true, false, false]);
    assert_eq!([999, 1000, 1999, 2000, HEAD].map(|at| rules(&d.state_at(at)).len()), [0, 1, 1, 0, 0]);
}
