//! The history index of a database with access control: it knows only what the rules
//! accept, answers like the documents at every time, and follows the directory.
//! Counterpart of the TypeScript suite HistoryIndexAccessControl.
mod common;
#[path = "common/crew.rs"]
mod crew;
use common::*;
use mindoodb_core::attribution::Attribution;
use mindoodb_core::clock;
use mindoodb_core::crypto::Witness;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::query::{Aggregate, Query, Total, TotalOp};
use mindoodb_core::rights::Rule;
use mindoodb_core::time::TimeBasis;
use mindoodb_core::timeline::*;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{Entry, EntryMeta, Identity, Tenant};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use TimeBasis::{Author, Trusted};

/// 2026-01-01
const T0: i64 = 1_767_225_600_000;
const MIN: i64 = 60_000;
const FIELDS: [&str; 3] = ["stage", "amount", "editors"];
const EVERYONE: [&str; 1] = ["$everyone"];

struct Random(u64);
impl Random {
    fn next(&mut self) -> f64 {
        self.0 = (self.0 * 1_103_515_245 + 12_345) % 2_147_483_648;
        self.0 as f64 / 2_147_483_648.0
    }
    fn below(&mut self, n: i64) -> i64 {
        (self.next() * n as f64) as i64
    }
}

struct Person {
    id: PrivateUserId,
    key: Identity,
}
impl Person {
    fn new(i: usize, name: &str) -> Self {
        let id = PrivateUserId { username: format!("CN={name}/O=testtenant"), ..crew::identity(i) };
        Self { key: id.unlock(PW).unwrap(), id }
    }
    fn name(&self) -> &str {
        &self.id.username
    }
}
struct Lab {
    t: Tenant,
    anna: Person,
    ben: Person,
    bot: Person,
    now: i64,
}
impl Drop for Lab {
    fn drop(&mut self) {
        clock::fix(None);
    }
}
type Version = (Vec<Value>, i64, Option<i64>);
type State = BTreeMap<String, Vec<Value>>;

impl Lab {
    fn new(basis: TimeBasis, with_bot: bool) -> Self {
        clock::fix(Some(T0));
        let (anna, ben, bot) = (Person::new(0, "anna"), Person::new(1, "ben"), Person::new(2, "bot"));
        let mut lab = Self { t: tenant(), anna, ben, bot, now: T0 };
        lab.t.trust_witness(admin(), &Witness::from_seed(&[7; 32]).unwrap().public_pem, None).unwrap();
        lab.grant(&lab.anna);
        lab.grant(&lab.ben);
        if with_bot {
            lab.grant(&lab.bot);
        }
        lab.t.set_policy(admin(), None, &[]).unwrap();
        lab.settle();
        lab.pass(MIN);
        let config = HistoryConfig { enabled: true, coalesce_seconds: 0.0, ..HistoryConfig::of(&FIELDS, basis) };
        lab.db().set_history_setup(Some(&config)).unwrap();
        // The setup follows the rules, too. With a receipt it stays valid when they change.
        lab.receive();
        lab.pass(MIN);
        lab
    }
    fn set(&mut self, t: i64) {
        clock::fix(Some(t));
        self.now = t;
    }
    fn pass(&mut self, ms: i64) {
        self.set(self.now + ms);
    }
    fn grant(&self, p: &Person) {
        self.t.register_user(admin(), &p.id.to_public(), Some("desk")).unwrap();
    }
    /// The server receives what was written in the directory.
    fn settle(&self) {
        stamp(&self.t, "directory", self.now);
    }
    /// The same for the deals.
    fn receive(&self) {
        stamp(&self.t, "deals", self.now);
    }
    fn receive_some(&self, at: i64, f: impl Fn(&EntryMeta) -> bool) {
        stamp_some(&self.t, "deals", |m| f(m).then_some(at));
    }
    fn rule(&self, r: Rule) {
        self.t.set_rule(admin(), &Rule { db: "deals", ..r }).unwrap();
        self.settle();
    }
    fn deny(&self, who: &Person, op: &str) {
        self.rule(Rule { id: &format!("no-{op}"), op, deny: true, users: &[who.name()], ..Default::default() });
    }
    /// Writing is not asked for permission: these are the devices that do not care.
    fn db(&self) -> Db<'_> {
        self.t.open_db("deals").unwrap().without_precheck()
    }
    fn create(&self, who: &Person, v: Value) -> String {
        self.db().create_doc(NewDoc { signer: Some(&who.key), values: map(v), ..Default::default() }).unwrap().id
    }
    fn change(&self, who: &Person, id: &str, v: Value) {
        change(&self.db(), who, id, v).unwrap();
    }
    fn update(&self) -> HistoryStatus {
        self.db().history_index().unwrap().update().unwrap()
    }
    /// What the index knows, from the first version to the last.
    fn versions(&self) -> BTreeMap<String, Vec<Version>> {
        let rows = self.db().query_history(&HistoryQuery::default()).unwrap().rows;
        let mut out: BTreeMap<String, Vec<Version>> = BTreeMap::new();
        for r in rows {
            let at = FIELDS.iter().position(|f| *f == r.field).unwrap();
            let mut values = vec![Value::Null; 3];
            values[at] = r.value;
            out.entry(r.doc_id).or_default().push((values, r.valid_from, r.valid_to));
        }
        out
    }
    fn stages(&self, id: &str) -> Vec<String> {
        let q = HistoryQuery { fields: Some(vec!["stage".into()]), doc_id: Some(id.into()), ..Default::default() };
        self.db().query_history(&q).unwrap().rows.iter().map(|r| r.value.as_str().unwrap().to_string()).collect()
    }
    fn by_index(&self, t: i64) -> State {
        let q = HistoryQuery { time: Period::At(t), ..Default::default() };
        let mut out = State::new();
        for r in self.db().query_history(&q).unwrap().rows {
            let at = FIELDS.iter().position(|f| *f == r.field).unwrap();
            out.entry(r.doc_id).or_insert_with(|| vec![Value::Null; 3])[at] = r.value;
        }
        out
    }
    /// From the documents, read as they were then.
    fn by_documents(&self, t: i64, basis: TimeBasis, ids: &[String]) -> State {
        let past = self.t.open_db_by("deals", t, basis).unwrap();
        let read = |id: &String| {
            let doc = past.find(id).unwrap().filter(|d| !d.deleted)?;
            Some((id.clone(), FIELDS.map(|f| doc.get(f).unwrap().unwrap_or(Value::Null)).to_vec()))
        };
        let out = ids.iter().filter_map(read).collect();
        self.t.close_past("deals", t, basis);
        out
    }
    fn rebuilt(&self) -> BTreeMap<String, Vec<Version>> {
        self.db().history_index().unwrap().clear().unwrap();
        self.versions()
    }
    fn refused(&self, ids: &[String]) -> usize {
        ids.iter().filter_map(|id| self.db().find(id).unwrap()).map(|d| d.refused.len()).sum()
    }
}
fn admin() -> &'static Identity {
    &people().admin_key
}
fn map(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}
fn change(db: &Db, who: &Person, id: &str, v: Value) -> anyhow::Result<()> {
    let mut doc = db.get(id)?;
    db.edit_with(&who.key, &mut doc, |d| map(v).into_iter().try_for_each(|(k, v)| d.set(k.as_str(), v)))
}
fn by_stage(t: i64) -> Aggregate {
    Aggregate {
        group_by: vec!["stage".into()],
        totals: [("n".to_string(), Total::of(TotalOp::Count, "stage"))].into(),
        as_of: Some(t.into()),
        ..Default::default()
    }
}

/// `by_content`: every entry is judged by what is in the document.
fn like_the_documents(basis: TimeBasis, by_content: bool, seed: u64) {
    let mut lab = Lab::new(basis, true);
    let mut rnd = Random(seed);
    let (mut ids, mut times): (Vec<String>, Vec<i64>) = (vec![], vec![]);
    // Only editors may change a deal, and the bot may not delete.
    if by_content {
        lab.t.set_policy(admin(), Some("deals"), &[("denyDocChange", json!(true))]).unwrap();
        let editor = json!([{ "key": "editors", "op": "contains", "value": "${user.username}", "when": "before" }]);
        lab.rule(Rule { id: "editors", op: "doc_change", pseudo: &EVERYONE, fields: Some(&editor), ..Default::default() });
    }
    lab.deny(&lab.bot, "doc_delete");
    for step in 0..110 {
        lab.pass(rnd.below(20 * MIN) + 1);
        times.push(lab.now);
        let now = lab.now;
        let who = rnd.below(3) as usize;
        let r = rnd.next();
        // Now and then a clock is behind.
        if rnd.next() < 0.15 {
            let late = rnd.below(60 * MIN);
            lab.set(now - late);
        }
        let mut editors = || {
            let all = [&lab.anna, &lab.ben, &lab.bot].map(|p| p.name().to_string());
            json!(all.into_iter().filter(|_| rnd.next() < 0.6).collect::<Vec<_>>())
        };
        let person = [&lab.anna, &lab.ben, &lab.bot][who];
        if ids.len() < 4 || r < 0.12 {
            let v = json!({ "stage": "lead", "amount": step, "editors": editors() });
            ids.push(lab.create(person, v));
        } else {
            let new = match r {
                _ if r < 0.65 => json!({ "stage": format!("s{step}") }),
                _ if r < 0.85 => json!({ "amount": step }),
                _ => json!({ "editors": editors() }),
            };
            let id = &ids[rnd.below(ids.len() as i64) as usize];
            // It may be deleted, or never have counted.
            let _ = if r < 0.2 { lab.db().delete_as(&person.key, id) } else { change(&lab.db(), person, id, new) };
        }
        lab.set(now);
        // The server gets them in another order than they were written in.
        if rnd.next() < 0.7 {
            let at = lab.now + rnd.below(MIN);
            let picks: Vec<bool> = (0..64).map(|_| rnd.next() < 0.6).collect();
            lab.receive_some(at, |m| picks[m.id.bytes().map(usize::from).sum::<usize>() % 64]);
        }
        match step {
            50 => lab.deny(&lab.ben, "doc_create"),
            30 if !by_content => lab.deny(&lab.bot, "doc_change"),
            80 => lab.rule(Rule { id: "editors", op: "doc_change", pseudo: &EVERYONE, ..Default::default() }),
            _ => {}
        }
        if step % 20 == 0 {
            lab.update();
        }
    }
    lab.pass(5 * MIN);
    if basis == Trusted {
        lab.receive();
    }
    assert_eq!(lab.update().state, HistoryState::Ready);
    let mut cutoffs = vec![T0 - 1, times[3] + 1, times[50], times[81] + 1, times[109] + 1, lab.now];
    cutoffs.extend((0..14).map(|_| T0 + rnd.below(lab.now - T0)));
    let mut several = 0;
    for &t in &cutoffs {
        let expected = lab.by_documents(t, basis, &ids);
        several += usize::from(expected.len() > 1);
        assert_eq!(lab.by_index(t), expected, "{t}");
    }
    assert!(several > cutoffs.len() / 2);
    assert!(lab.refused(&ids) > 5, "{}", lab.refused(&ids));
    let known = lab.versions();
    assert_eq!(lab.rebuilt(), known);
}
// ts: HistoryIndexAccessControl › `answers like a time-travel instance at random points in time (${timeBasis} clock, ${rules} rules)`
#[test]
fn by_the_servers_and_the_content() {
    like_the_documents(Trusted, true, 17);
}
#[test]
fn by_the_authors_and_the_content() {
    like_the_documents(Author, true, 5);
}
#[test]
fn by_the_servers_and_who_wrote() {
    like_the_documents(Trusted, false, 117);
}
#[test]
fn by_the_authors_and_who_wrote() {
    like_the_documents(Author, false, 105);
}

// ts: HistoryIndexAccessControl › leaves out entries a rule denies, what builds on them, and a denied deletion
#[test]
fn what_a_rule_denies() {
    let mut lab = Lab::new(Trusted, true);
    lab.deny(&lab.ben, "doc_change");
    lab.deny(&lab.ben, "doc_delete");
    lab.pass(MIN);
    let doc = lab.create(&lab.anna, json!({ "stage": "lead" }));
    let kept = lab.create(&lab.anna, json!({ "stage": "kept" }));
    lab.receive();
    lab.pass(MIN);
    lab.change(&lab.anna, &doc, json!({ "stage": "won" }));
    lab.receive();
    let won = lab.now;
    // The second one builds on the first.
    lab.pass(MIN);
    let mut open = lab.db().get(&doc).unwrap();
    lab.db().edit_with(&lab.ben.key, &mut open, |d| d.set("stage", "denied")).unwrap();
    let denied = lab.now;
    lab.pass(MIN);
    lab.db().edit_with(&lab.anna.key, &mut open, |d| d.set("stage", "on top")).unwrap();
    lab.receive_some(denied, |m| m.created_at == denied);
    lab.receive();
    lab.pass(MIN);
    lab.db().delete_as(&lab.ben.key, &kept).unwrap();
    lab.receive();
    let deleted = lab.now;
    lab.pass(MIN);
    assert_eq!(lab.stages(&doc), ["lead", "won"]);
    let known = lab.versions();
    assert_eq!((known[&doc][1].1, known[&doc][1].2), (won, None));
    assert_eq!((known[&kept].len(), known[&kept][0].2), (1, None), "Ben may not delete it");

    let groups = lab.db().aggregate(&by_stage(deleted + 1)).unwrap().groups;
    assert!(!lab.t.has_past_open("deals", deleted + 1, Trusted), "the index answers");
    // So do the lists of a database opened at that time, by both clocks, and the one of today.
    for basis in [Trusted, Author] {
        let past = lab.t.open_db_by("deals", deleted + 1, basis).unwrap();
        let then = past.aggregate(&Aggregate { as_of: None, ..by_stage(0) }).unwrap().groups;
        assert_eq!(then, groups, "{basis:?}");
        let rows = past.query(&Query::default()).unwrap().rows;
        assert!([&doc, &kept].iter().all(|id| rows.iter().any(|r| r.doc_id == **id)), "{basis:?}");
        assert!(past.list(&[]).unwrap().iter().all(|d| !d.deleted));
    }
    assert_eq!(lab.db().aggregate(&Aggregate { as_of: None, ..by_stage(0) }).unwrap().groups, groups);
    let mut names: Vec<Value> = groups.into_iter().map(|g| g.key[0].clone()).collect();
    names.sort_by_key(Value::to_string);
    assert_eq!(names, ["kept", "won"]);
    assert_eq!(lab.by_index(deleted + 1), lab.by_documents(deleted + 1, Trusted, &[doc, kept]));
}

// ts: HistoryIndexAccessControl › judges contents where a content rule applies
#[test]
fn what_is_in_it() {
    let mut lab = Lab::new(Trusted, true);
    let won = json!([{ "key": "stage", "op": "equals", "value": "won", "when": "before" }]);
    lab.rule(Rule { id: "won-is-final", op: "doc_change", deny: true, pseudo: &EVERYONE, fields: Some(&won), ..Default::default() });
    lab.pass(MIN);
    let doc = lab.create(&lab.anna, json!({ "stage": "lead" }));
    lab.pass(MIN);
    lab.change(&lab.anna, &doc, json!({ "stage": "won" }));
    lab.receive();
    lab.pass(MIN);
    lab.change(&lab.anna, &doc, json!({ "stage": "lost" }));
    lab.receive();
    lab.pass(MIN);
    // Both received at once are one version.
    assert_eq!(lab.stages(&doc), ["won"]);
}

// ts: HistoryIndexAccessControl › takes in entries of an author who is trusted later
#[test]
fn trusted_later() {
    let mut lab = Lab::new(Author, false);
    lab.pass(MIN);
    let early = lab.create(&lab.anna, json!({ "stage": "lead" }));
    let before = lab.now;
    lab.pass(MIN);
    lab.change(&lab.bot, &early, json!({ "stage": "by bot" }));
    // Received while the bot had no grant.
    lab.receive();
    lab.pass(MIN);
    let late = lab.create(&lab.bot, json!({ "stage": "bot deal" }));
    lab.pass(MIN);
    assert_eq!((lab.stages(&early), lab.stages(&late)), (vec!["lead".to_string()], vec![]));

    // The grant has no receipt yet. It counts from now on, and so does what has none itself.
    lab.grant(&lab.bot);
    lab.pass(MIN);
    let status = lab.update();
    assert_eq!((lab.stages(&early), lab.stages(&late)), (vec!["lead".to_string()], vec!["bot deal".to_string()]));
    assert_eq!(status.docs, 2);

    // Its receipt says that it was there before the bot wrote.
    stamp(&lab.t, "directory", before);
    assert_eq!(lab.stages(&early), ["lead", "by bot"]);
}

// ts: HistoryIndexAccessControl › follows changes of the rules, and only judges documents they can affect
#[test]
fn follows_the_rules() {
    let mut lab = Lab::new(Trusted, true);
    let mut deals = vec![];
    for i in 0..6 {
        lab.pass(MIN);
        deals.push(lab.create(&lab.anna, json!({ "stage": "lead" })));
        lab.pass(MIN);
        lab.change(&lab.ben, &deals[i], json!({ "stage": format!("ben {i}") }));
        lab.receive();
    }
    let third = lab.now - 6 * MIN + 1;
    lab.pass(MIN);
    lab.update();
    let last = |lab: &Lab| deals.iter().map(|id| lab.stages(id).pop().unwrap()).collect::<Vec<_>>();
    assert_eq!(last(&lab), ["ben 0", "ben 1", "ben 2", "ben 3", "ben 4", "ben 5"]);

    // A rule for another database, one that counts from now on, a new group and a person who left.
    let deny = Rule { deny: true, pseudo: &EVERYONE, op: "doc_change", ..Default::default() };
    lab.t.set_rule(admin(), &Rule { id: "other", db: "other", ..deny }).unwrap();
    lab.deny(&lab.ben, "doc_create");
    lab.t.add_to_group(admin(), "sales", &[lab.ben.name()]).unwrap();
    lab.settle();
    lab.pass(MIN);
    assert_eq!(lab.update().docs_total, 0);

    // It arrives late, but was there since the third deal.
    let now = lab.now;
    lab.set(third);
    lab.deny(&lab.ben, "doc_change");
    lab.set(now + MIN);
    assert_eq!(lab.update().docs_total, 3);
    assert_eq!(last(&lab), ["ben 0", "ben 1", "ben 2", "lead", "lead", "lead"]);
    let known = lab.versions();
    assert_eq!(lab.rebuilt(), known);
}

// ts: HistoryIndexAccessControl › follows group membership
#[test]
fn follows_the_groups() {
    let mut lab = Lab::new(Trusted, true);
    lab.t.add_to_group(admin(), "sales", &[lab.ben.name()]).unwrap();
    lab.t.set_policy(admin(), Some("deals"), &[("denyDocChange", json!(true))]).unwrap();
    lab.rule(Rule { id: "sales", op: "doc_change", groups: &["sales"], ..Default::default() });
    lab.pass(MIN);
    let deal = lab.create(&lab.anna, json!({ "stage": "lead" }));
    lab.receive();
    lab.pass(MIN);
    lab.change(&lab.ben, &deal, json!({ "stage": "won" }));
    lab.receive();
    lab.pass(MIN);
    assert_eq!(lab.stages(&deal), ["lead", "won"]);
    lab.t.remove_from_group(admin(), "sales", &[lab.ben.name()]).unwrap();
    lab.settle();
    lab.pass(MIN);
    lab.change(&lab.ben, &deal, json!({ "stage": "lost" }));
    lab.receive();
    lab.pass(MIN);
    // What Ben wrote as a member stays.
    assert_eq!(lab.stages(&deal), ["lead", "won"]);
    assert_eq!(lab.by_index(lab.now), lab.by_documents(lab.now, Trusted, &[deal]));
    let known = lab.versions();
    assert_eq!(lab.rebuilt(), known);
}

// ts: HistoryIndexAccessControl › judges again when a group change arrives late
#[test]
fn a_group_change_that_comes_late() {
    let mut lab = Lab::new(Trusted, true);
    lab.t.set_policy(admin(), Some("deals"), &[("denyDocChange", json!(true))]).unwrap();
    lab.rule(Rule { id: "sales", op: "doc_change", groups: &["sales"], ..Default::default() });
    lab.pass(MIN);
    let joined = lab.now;
    lab.pass(MIN);
    let deal = lab.create(&lab.anna, json!({ "stage": "lead" }));
    lab.receive();
    lab.pass(MIN);
    lab.change(&lab.ben, &deal, json!({ "stage": "won" }));
    lab.receive();
    lab.pass(MIN);
    assert_eq!(lab.stages(&deal), ["lead"]);
    // Ben was in the group then, and is not today.
    lab.t.add_to_group(admin(), "sales", &[lab.ben.name()]).unwrap();
    stamp(&lab.t, "directory", joined);
    lab.t.remove_from_group(admin(), "sales", &[lab.ben.name()]).unwrap();
    lab.settle();
    lab.pass(MIN);
    assert_eq!(lab.update().docs_total, 1);
    assert_eq!(lab.stages(&deal), ["lead", "won"]);
    assert_eq!(lab.by_index(lab.now), lab.by_documents(lab.now, Trusted, &[deal]));
    let known = lab.versions();
    assert_eq!(lab.rebuilt(), known);
}

// ts: HistoryIndexAccessControl › rebuilds when access control is switched off and on
#[test]
fn off_and_on() {
    let mut lab = Lab::new(Trusted, true);
    lab.deny(&lab.ben, "doc_change");
    lab.pass(MIN);
    let deal = lab.create(&lab.anna, json!({ "stage": "lead" }));
    lab.receive();
    lab.pass(MIN);
    lab.change(&lab.ben, &deal, json!({ "stage": "denied" }));
    lab.receive();
    for (off, expected) in [(None, vec!["lead"]), (Some(true), vec!["lead", "denied"]), (Some(false), vec!["lead"])] {
        if let Some(off) = off {
            lab.t.set_policy(admin(), None, &[("disableAllAccessChecksAndPolicies", json!(off))]).unwrap();
            lab.settle();
        }
        lab.pass(MIN);
        assert_eq!(lab.stages(&deal), expected);
    }
}

// ts: HistoryIndexAccessControl › quarantines a forged entry the worker finds, and what builds on it
#[test]
fn forged() {
    let mut lab = Lab::new(Trusted, true);
    lab.pass(MIN);
    let deal = lab.create(&lab.anna, json!({ "stage": "lead" }));
    lab.pass(MIN);
    lab.change(&lab.anna, &deal, json!({ "stage": "forged" }));
    lab.pass(MIN);
    lab.change(&lab.anna, &deal, json!({ "stage": "on top" }));
    let mut all: Vec<Entry> = lab.db().store().doc_entries(&deal).unwrap();
    all.sort_by_key(|e| e.meta.created_at);
    let good = all[0].meta.clone();
    (all[1].meta.signature, all[1].meta.metadata_signature) = (good.signature, good.metadata_signature);
    let now = lab.now;
    lab.t = tenant_with(&lab, &all);
    lab.set(now);
    lab.receive();
    lab.pass(MIN);
    assert_eq!(lab.stages(&deal), ["lead"]);
}
/// A device that got the directory, the setup and these entries.
fn tenant_with(lab: &Lab, entries: &[Entry]) -> Tenant {
    let t = open_in(None);
    copy_directory(&lab.t, &t);
    let rest: Vec<Entry> = {
        let db = lab.db();
        let store = db.store();
        let all = store.get(&store.all_ids().unwrap()).unwrap();
        all.into_iter().filter(|e| e.meta.doc_id != entries[0].meta.doc_id).collect()
    };
    let store = t.store("deals", mindoodb_core::tenant::Kind::Docs).unwrap();
    store.lock().unwrap().put(&rest).unwrap();
    store.lock().unwrap().put(entries).unwrap();
    t
}

// ts: HistoryIndexAccessControl › lists only accepted agent changes, and entries without a receipt once they have one
#[test]
fn runs_of_agents() {
    let mut lab = Lab::new(Trusted, true);
    lab.deny(&lab.bot, "doc_change");
    lab.pass(MIN);
    let deal = lab.create(&lab.anna, json!({ "stage": "lead" }));
    let run = |run: &str| -> Attribution {
        serde_json::from_value(json!({ "v": 1, "kind": "agent", "via": "webmcp", "app": "crm", "tool": "update", "runId": run })).unwrap()
    };
    lab.pass(MIN);
    change(&lab.db().attributed(&run("run-good")).unwrap(), &lab.ben, &deal, json!({ "stage": "good" })).unwrap();
    lab.receive();
    lab.pass(MIN);
    change(&lab.db().attributed(&run("run-denied")).unwrap(), &lab.bot, &deal, json!({ "stage": "bad" })).unwrap();
    lab.receive();
    let new = NewDoc { signer: Some(&lab.bot.key), values: map(json!({ "stage": "new" })), ..Default::default() };
    let other = lab.db().attributed(&run("run-new")).unwrap().create_doc(new).unwrap().id;
    lab.pass(MIN);
    let runs = |lab: &Lab| {
        let all = lab.db().agent_runs(&AgentRunsQuery { limit: Some(10), ..Default::default() }).unwrap().runs;
        let mut ids: Vec<String> = all.into_iter().filter_map(|r| r.run_id).collect();
        ids.sort();
        ids
    };
    assert_eq!((runs(&lab), lab.stages(&other).len()), (vec!["run-good".to_string()], 0));
    lab.receive();
    lab.pass(MIN);
    assert_eq!(runs(&lab), ["run-good", "run-new"]);
    assert_eq!(lab.stages(&other), ["new"]);
}

// ts: HistoryIndexAccessControl › judges again after an interrupted update
#[test]
fn stopped_in_between() {
    let mut lab = Lab::new(Trusted, true);
    let mut deals = vec![];
    for i in 0..8 {
        lab.pass(MIN);
        deals.push(lab.create(&lab.anna, json!({ "stage": "lead" })));
        lab.pass(MIN);
        lab.change(&lab.ben, &deals[i], json!({ "stage": "ben" }));
        lab.receive();
    }
    let stop = |lab: &Lab| {
        let progress = |s: &HistoryStatus| s.docs_done == 0;
        let s = lab.db().history_index().unwrap().update_with(&HistoryUpdate { batch: 4, progress: Some(&progress) }).unwrap();
        assert_eq!((s.state, s.docs_done > 0), (HistoryState::Paused, true));
    };
    // The first time, and again with documents that were read under the old rules.
    stop(&lab);
    let now = lab.now;
    lab.set(T0 + 8 * MIN);
    lab.deny(&lab.ben, "doc_change");
    lab.set(now + MIN);
    stop(&lab);
    let known = lab.versions();
    let bens = deals.iter().filter(|id| lab.stages(id).contains(&"ben".to_string())).count();
    assert!((1..8).contains(&bens), "{bens}");
    assert_eq!(lab.rebuilt(), known);
    // While others are read again.
    lab.set(T0 + 4 * MIN);
    lab.deny(&lab.anna, "doc_create");
    lab.set(now + 2 * MIN);
    stop(&lab);
    let known = lab.versions();
    assert!(known.len() < 8);
    assert_eq!(lab.rebuilt(), known);
}

/// It is refused until then. Nothing else happens when that time comes, so the index looks
/// at the document again each time.
#[test]
fn received_in_the_future() {
    let lab = Lab::new(Trusted, true);
    let id = lab.create(&lab.anna, json!({ "stage": "lead" }));
    // Receipts are held against the real clock.
    lab.receive_some(mindoodb_core::now_ms() + 60 * MIN, |_| true);
    assert_eq!(lab.update().docs_total, 1);
    assert_eq!(lab.stages(&id).len(), 0);
    assert_eq!(lab.update().docs_total, 1);
    let good = lab.create(&lab.anna, json!({ "stage": "good" }));
    lab.receive();
    assert_eq!(lab.stages(&good), ["good"]);
    assert_eq!(lab.update().docs_total, 1);
}
