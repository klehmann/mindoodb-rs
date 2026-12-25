//! Questions about the past: as of a time, compared between two, and with the index of
//! versions. Counterpart of the TypeScript suites TimeTravelAsOf, HistoryIndex,
//! HistoryQueries, HistoryAgentRuns and HistoryAgentActivity. Where those compare SQL with
//! JavaScript, these compare with a database opened at that time.
mod common;
use common::*;
use mindoodb_core::attribution::Attribution;
use mindoodb_core::clock;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::expr::v;
use mindoodb_core::query::{Aggregate, CompareAt, Group, Query, SortKey, Total, TotalOp};
use mindoodb_core::time::{AsOf, Rounding, TimeBasis};
use mindoodb_core::timeline::*;
use mindoodb_core::view::{Column, Order, View};
use mindoodb_core::Tenant;
use serde_json::{json, Map, Value};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use TimeBasis::{Author, Trusted};

/// 2026-01-01
const T0: i64 = 1_767_225_600_000;
const MIN: i64 = 60_000;
const HOUR: i64 = 60 * MIN;
const DAY: i64 = 24 * HOUR;
const STAGES: [&str; 5] = ["lead", "qualified", "proposal", "won", "lost"];

struct Clock(i64);
impl Clock {
    fn at(t: i64) -> Self {
        clock::fix(Some(t));
        Self(t)
    }
    fn set(&mut self, t: i64) {
        clock::fix(Some(t));
        self.0 = t;
    }
    fn advance(&mut self, ms: i64) {
        self.set(self.0 + ms);
    }
}
impl Drop for Clock {
    fn drop(&mut self) {
        clock::fix(None);
    }
}
struct Random(u64);
impl Random {
    fn next(&mut self) -> f64 {
        self.0 = (self.0 * 1_103_515_245 + 12_345) % 2_147_483_648;
        self.0 as f64 / 2_147_483_648.0
    }
    fn below(&mut self, n: i64) -> i64 {
        (self.next() * n as f64) as i64
    }
    fn stage(&mut self) -> &'static str {
        STAGES[self.below(5) as usize]
    }
}

fn values(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}
fn create(db: &Db, v: Value) -> String {
    db.create_docs(&[NewDoc { values: values(v), ..Default::default() }]).unwrap().remove(0).id
}
fn change(db: &Db, id: &str, v: Value) {
    let v: Vec<(&str, Value)> = v.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    db.change(&mut db.get(id).unwrap(), &v).unwrap();
}
fn setup(fields: &[&str], basis: TimeBasis) -> HistoryConfig {
    HistoryConfig { enabled: true, coalesce_seconds: 0.0, ..HistoryConfig::of(fields, basis) }
}
fn by_stage() -> Aggregate {
    Aggregate {
        group_by: vec!["stage".into()],
        totals: [("amount".to_string(), Total::of(TotalOp::Sum, "amount"))].into(),
        ..Default::default()
    }
}
fn at(a: &Aggregate, t: impl Into<AsOf>) -> Aggregate {
    Aggregate { as_of: Some(t.into()), ..a.clone() }
}
/// From documents read as they were then.
fn then(t: &Tenant, a: &Aggregate, at: i64, basis: TimeBasis) -> Vec<Group> {
    let groups = t.open_db_by("deals", at, basis).unwrap().aggregate(a).unwrap().groups;
    assert!(t.close_past("deals", at, basis));
    groups
}
fn ids(rows: &[mindoodb_core::query::Row]) -> Vec<String> {
    let mut ids: Vec<String> = rows.iter().map(|r| r.doc_id.clone()).collect();
    ids.sort();
    ids
}
fn agent(v: Value) -> Attribution {
    let mut all = values(json!({ "v": 1, "kind": "agent" }));
    all.extend(values(v));
    serde_json::from_value(all.into()).unwrap()
}

// ---- without an index

/// a: created at 1, won at 3. b: created at 2, deleted at 4. c: created at 3.
fn seed(db: &Db, clock: &mut Clock) -> (String, String, String) {
    clock.set(T0 + HOUR);
    let a = create(db, json!({ "type": "deal", "stage": "lead", "amount": 100 }));
    clock.set(T0 + 2 * HOUR);
    let b = create(db, json!({ "type": "deal", "stage": "lead", "amount": 50 }));
    clock.set(T0 + 3 * HOUR);
    change(db, &a, json!({ "stage": "won", "amount": 120 }));
    let c = create(db, json!({ "type": "deal", "stage": "open", "amount": 10 }));
    clock.set(T0 + 4 * HOUR);
    db.delete(&b).unwrap();
    clock.set(T0 + 5 * HOUR);
    (a, b, c)
}

// ts: TimeTravelAsOf › asOf answers query, aggregate and queryView like the time-travel instance
#[test]
fn as_of() {
    let (mut clock, t) = (Clock::at(T0), tenant());
    let db = t.open_db("deals").unwrap();
    seed(&db, &mut clock);
    let cutoff = T0 + 2 * HOUR + HOUR / 2;
    let groups = db.aggregate(&at(&by_stage(), cutoff)).unwrap().groups;
    assert_eq!(groups, t.open_db_at("deals", cutoff).unwrap().aggregate(&by_stage()).unwrap().groups);
    assert_eq!(groups.len(), 1);
    assert_eq!((&groups[0].key, groups[0].count, &groups[0].totals["amount"]), (&vec![json!("lead")], 2, &json!(150)));

    let leads = v::eq(v::field("stage"), "lead");
    let q = Query::of(leads.clone()).sorted(vec![SortKey::up("amount")]);
    let amounts = |q: &Query| db.query(q).unwrap().rows.iter().map(|r| r.fields["amount"].clone()).collect::<Vec<_>>();
    assert_eq!(amounts(&q.clone().as_of(cutoff)), [json!(50), json!(100)]);
    assert!(amounts(&q).is_empty());
    // Written by other programs.
    let iso = mindoodb_core::value::iso(cutoff);
    let of_json = Query::from_json(&json!({ "asOf": iso, "sortBy": [{ "field": "amount" }] }), &|_| Ok(db.clone())).unwrap();
    assert_eq!(amounts(&of_json), [json!(50), json!(100)]);

    let columns = [Column::sorted("amount", Order::Ascending), Column::display("stage")];
    let mut view = View::of(columns).from(&db.as_of(cutoff)).build().unwrap();
    view.update().unwrap();
    let mut nav = view.nav().documents_only();
    nav.expand_all();
    let amounts: Vec<Value> = nav.forward().map(|e| e.unwrap().values["amount"].clone()).collect();
    assert_eq!(amounts, [json!(50), json!(100)]);
}

// ts: TimeTravelAsOf › rejects asOf in queryLive and invalid points in time
#[test]
fn times_that_are_none() {
    let t = tenant();
    let db = t.open_db("deals").unwrap();
    let mut live = db.query_live(Query::default().as_of(T0));
    assert!(why(live.refresh()).contains("asOf"));
    let q = |v: Value| Query::from_json(&v, &|_| Ok(db.clone()));
    assert!(why(q(json!({ "asOf": "not a date" }))).contains("Invalid asOf"));
    assert!(why(q(json!({ "asOf": T0, "timeBasis": "wall" }))).contains("timeBasis"));
    assert!(why(Aggregate::from_json(&json!({ "groupBy": ["a"], "asOf": {} }))).contains("Invalid asOf"));
    assert!(why(CompareAt::from_json(&json!({ "to": 5 }))).contains("needs a from time"));
}

// ts: TimeTravelAsOf › keeps the last three asOf instances open and closes older ones it opened
#[test]
fn the_last_three_stay_open() {
    let (mut clock, t) = (Clock::at(T0), tenant());
    let db = t.open_db("deals").unwrap();
    seed(&db, &mut clock);
    let cutoffs = [1, 2, 3, 4].map(|h| T0 + h * HOUR + HOUR / 2);
    let own = t.open_db_at("deals", cutoffs[1]).unwrap();
    let open = || cutoffs.map(|c| t.has_past_open("deals", c, Author));
    for c in cutoffs {
        db.query(&Query::default().as_of(c)).unwrap();
    }
    assert_eq!(open(), [false, true, true, true]);
    // The one that was not used for the longest time goes first.
    db.query(&Query::default().as_of(cutoffs[1])).unwrap();
    db.query(&Query::default().as_of(T0 + HOUR / 2)).unwrap();
    assert_eq!(open(), [false, true, false, true]);
    assert_eq!(own.query(&Query::default()).unwrap().rows.len(), 2);
    assert!(t.close_past("deals", cutoffs[1], Author) && !t.close_past("deals", cutoffs[1], Author));
    assert_eq!(open(), [false, false, false, true]);
    assert_eq!(own.query(&Query::default()).unwrap().rows.len(), 2);
}

// ts: TimeTravelAsOf › compareAt reports added, removed, changed and totals
#[test]
fn compared() {
    let (mut clock, t) = (Clock::at(T0), tenant());
    let db = t.open_db("deals").unwrap();
    let (a, b, c) = seed(&db, &mut clock);
    let half = |h: i64| T0 + h * HOUR + HOUR / 2;
    let totals: BTreeMap<_, _> =
        [("amount".to_string(), Total::of(TotalOp::Sum, "amount")), ("n".to_string(), Total::of(TotalOp::Count, "stage"))].into();
    let q =
        CompareAt { totals, ..CompareAt::of(half(2), Some(half(4))) }.fields(&["stage", "amount"]).filter(v::eq(v::field("type"), "deal"));
    let d = db.compare_at(&q).unwrap();
    assert_eq!((d.from, ids(&d.added), ids(&d.removed), d.unchanged), (half(2), vec![c.clone()], vec![b.clone()], 0));
    let expected = json!([{
        "docId": a, "before": { "stage": "lead", "amount": 100 }, "after": { "stage": "won", "amount": 120 }, "changedFields": ["stage", "amount"],
    }]);
    assert_eq!(json!(d.changed), expected);
    assert_eq!(json!(d.totals), json!({ "amount": { "before": 150, "after": 130 }, "n": { "before": 2, "after": 2 } }));

    let d = db.compare_at(&CompareAt::of(half(3), None).fields(&["amount"])).unwrap();
    assert_eq!((d.to, ids(&d.removed), d.added.len(), d.changed.len(), d.unchanged), (None, vec![b.clone()], 0, 0, 2));

    // What matches only before or after.
    let leads = v::eq(v::field("stage"), "lead");
    let d = db.compare_at(&CompareAt::of(half(1), Some(half(3))).filter(leads)).unwrap();
    assert_eq!((ids(&d.removed), ids(&d.added)), (vec![a], vec![b]));
    assert!(why(db.compare_at(&CompareAt::of(T0 + 2 * HOUR, Some(T0)))).contains("from <= to"));
}

// ts: TimeTravelAsOf › trusted uses the witness time, author the writer's clock
#[test]
fn whose_clock() {
    let (mut clock, t) = (Clock::at(T0), tenant());
    let db = t.open_db("deals").unwrap();
    let mut deal = |at: i64, amount: i64, received: Option<i64>| {
        clock.set(at);
        let id = create(&db, json!({ "type": "deal", "amount": amount }));
        if let Some(r) = received {
            stamp(&t, "deals", r);
        }
        id
    };
    let late = deal(T0 + HOUR, 7, Some(T0 + 3 * HOUR));
    let online = deal(T0 + 2 * HOUR, 5, Some(T0 + 2 * HOUR));
    let pending = deal(T0 + 2 * HOUR + 1, 1, None);
    clock.set(T0 + 6 * HOUR);
    let cutoff = T0 + 2 * HOUR + HOUR / 2;
    let found = |basis| ids(&db.query(&Query::default().as_of(AsOf::by(cutoff, basis))).unwrap().rows);
    let mut all = vec![late.clone(), online.clone(), pending];
    all.sort();
    assert_eq!(found(Author), all);
    assert_eq!(found(Trusted), std::slice::from_ref(&online));
    let trusted = t.open_db_by("deals", cutoff, Trusted).unwrap();
    assert_eq!((trusted.time_basis(), trusted.doc_ids_at(cutoff).unwrap()), (Trusted, vec![online.clone()]));
    assert!(trusted.get(&online).is_ok() && trusted.find(&late).unwrap().is_none());
    let author = t.open_db_at("deals", cutoff).unwrap();
    assert_eq!((author.time_basis(), author.doc_ids(&[]).unwrap().len()), (Author, 3));
    let d = db.compare_at(&CompareAt { basis: Some(Trusted), ..CompareAt::of(cutoff, Some(T0 + 3 * HOUR + HOUR / 2)) }).unwrap();
    assert_eq!(ids(&d.added), [late]);
}

// ts: TimeTravelAsOf › rejects persistTimeTravelCache with the trusted clock
#[test]
fn what_servers_received_is_not_kept() {
    let t = tenant();
    assert!(why(t.open_db_by("deals", T0, Trusted).unwrap().kept()).contains("persistTimeTravelCache"));
    assert!(t.open_db_by("deals", T0, Author).unwrap().kept().is_ok());
    assert!(why(TimeBasis::from_json(&json!("server"))).contains("timeBasis"));
}

// ---- the index

/// Two devices write, one of them is without a connection for a while.
fn like_the_past(basis: TimeBasis, seed: u64) {
    let (mut clock, ta) = (Clock::at(T0), tenant());
    let tb = second_device(&ta);
    let (a, b) = (ta.open_db("deals").unwrap(), tb.open_db("deals").unwrap());
    a.set_history_setup(Some(&setup(&["stage", "amount", "owner"], basis))).unwrap();
    let mut rnd = Random(seed);
    let owner = |rnd: &mut Random| ["ann", "ben", "cid"][rnd.below(3) as usize];
    let sync = |now: i64| {
        stamp(&tb, "deals", now);
        pull(&a, &b);
        pull(&b, &a);
    };
    let (mut docs, mut times, mut offline): (Vec<String>, Vec<i64>, bool) = (vec![], vec![], false);
    for step in 0..160 {
        clock.advance(rnd.below(30 * MIN) + 1);
        times.push(clock.0);
        let on_b = rnd.next() < 0.35;
        let db = if on_b { &b } else { &a };
        let r = rnd.next();
        if docs.len() < 4 || r < 0.15 {
            let v = json!({ "type": "deal", "stage": "lead", "amount": rnd.below(1000), "owner": owner(&mut rnd), "title": format!("t{step}") });
            docs.push(create(db, v));
        } else {
            let id = docs[rnd.below(docs.len() as i64) as usize].clone();
            if db.find(&id).unwrap().is_none() {
                continue;
            }
            match r {
                _ if r < 0.2 => db.delete(&id).unwrap(),
                _ if r < 0.6 => change(db, &id, json!({ "stage": rnd.stage() })),
                _ if r < 0.8 => change(db, &id, json!({ "amount": rnd.below(1000) })),
                _ if r < 0.9 => change(db, &id, json!({ "title": format!("x{step}") })),
                _ => change(db, &id, json!({ "owner": owner(&mut rnd) })),
            }
        }
        if !on_b {
            stamp(&ta, "deals", clock.0 + rnd.below(3 * MIN));
        }
        if step % 9 == 0 && !offline {
            sync(clock.0);
        }
        if step == 40 {
            offline = true;
        }
        if step == 90 {
            offline = false;
            sync(clock.0);
        }
        if step % 25 == 0 {
            a.history_index().unwrap().update().unwrap();
        }
    }
    sync(clock.0);
    clock.advance(5 * MIN);
    stamp(&ta, "deals", clock.0);
    let end = clock.0;
    clock.advance(2);
    assert_eq!(a.history_index().unwrap().update().unwrap().state, HistoryState::Ready);

    let mut cutoffs = vec![T0 - 1, times[5], times[39] + 1, times[64], times[90] - 1, times[120], *times.last().unwrap(), end + 1];
    cutoffs.extend((0..8).map(|_| T0 + rnd.below(end - T0)));
    let mut several = 0;
    for &c in &cutoffs {
        // The default clock is that of the index.
        let groups = a.aggregate(&at(&by_stage(), c)).unwrap().groups;
        assert!(!ta.has_past_open("deals", c, basis), "the index answers");
        assert_eq!(groups, then(&ta, &by_stage(), c, basis), "{c}");
        several += usize::from(groups.len() > 1);
    }
    assert!(several > cutoffs.len() / 2);
    let all = a.query_history(&HistoryQuery::default()).unwrap();
    assert_eq!(all.rows.iter().map(|r| &r.author).collect::<BTreeSet<_>>().len(), 2);
    assert_eq!(a.history_index().unwrap().replayed(), 0);
}
// ts: HistoryIndex › `answers like a time-travel instance at random points in time (${timeBasis} clock, ${storage})`
#[test]
fn like_the_past_by_the_authors() {
    like_the_past(Author, 7);
}
#[test]
fn like_the_past_by_the_servers() {
    like_the_past(Trusted, 11);
}

// ts: HistoryIndex › reports progress, pauses on abort and resumes
#[test]
fn stops_and_goes_on() {
    let (mut clock, t) = (Clock::at(T0), tenant());
    let db = t.open_db("deals").unwrap();
    for i in 0..30 {
        clock.advance(MIN);
        let id = create(&db, json!({ "stage": "lead", "amount": i }));
        clock.advance(MIN);
        change(&db, &id, json!({ "stage": "won" }));
    }
    let h = db.history_index().unwrap();
    assert_eq!(h.status().unwrap().state, HistoryState::Disabled);
    assert!(why(db.query_history(&HistoryQuery::default())).contains("not enabled"));
    db.set_history_setup(Some(&setup(&["stage", "amount"], Author))).unwrap();
    assert_eq!(h.status().unwrap().state, HistoryState::Disabled, "as of the last look");
    let first = Cell::new(None);
    let progress = |s: &HistoryStatus| {
        first.set(first.get().or(Some((s.state, s.entries_total))));
        s.entries_done == 0
    };
    let s = h.update_with(&HistoryUpdate { batch: 10, progress: Some(&progress) }).unwrap();
    assert_eq!(first.get(), Some((HistoryState::Building, 60)));
    assert_eq!((s.state, s.entries_done), (HistoryState::Paused, 10));
    let s = h.update().unwrap();
    assert_eq!((s.state, s.docs_done, s.docs, s.versions, s.spans), (HistoryState::Ready, 25, 30, 60, 90));
    assert_eq!((s.covered_from, s.covered_until), (None, Some(clock.0)));
}

// ts: HistoryIndex › follows new entries, recomputes late ones, removes purged documents and coalesces
#[test]
fn follows() {
    let (mut clock, t) = (Clock::at(T0), tenant());
    let db = t.open_db("deals").unwrap();
    let config = HistoryConfig { coalesce_seconds: 120.0, ..setup(&["stage"], Author) };
    db.set_history_setup(Some(&config)).unwrap();
    let stages = || {
        let all = db.query_history(&HistoryQuery::default()).unwrap();
        all.rows.into_iter().map(|r| (r.valid_from, r.valid_to, r.value.as_str().unwrap().to_string())).collect::<Vec<_>>()
    };
    clock.advance(MIN);
    let id = create(&db, json!({ "stage": "lead" }));
    clock.advance(30_000);
    change(&db, &id, json!({ "stage": "qualified" }));
    let one = clock.0;
    clock.advance(10 * MIN);
    change(&db, &id, json!({ "stage": "won" }));
    let won = clock.0;
    assert_eq!(stages(), [(one, Some(won), "qualified".into()), (won, None, "won".into())]);
    // Later, but by a clock that is slow: it counts from when the one before it was there.
    clock.set(won - 5 * MIN);
    change(&db, &id, json!({ "stage": "proposal" }));
    clock.set(won + 20 * MIN);
    assert_eq!(stages(), [(one, Some(won), "qualified".into()), (won, None, "proposal".into())]);
    clock.advance(MIN);
    db.delete(&id).unwrap();
    assert_eq!(stages()[1], (won, Some(clock.0), "proposal".into()));

    let h = db.history_index().unwrap();
    h.remove(&id).unwrap();
    assert_eq!(stages(), []);
    let other = create(&db, json!({ "stage": "lead" }));
    assert_eq!(stages().len(), 1);
    db.purge(&other).unwrap();
    assert!(!db.query_history(&HistoryQuery::default()).unwrap().rows.iter().any(|r| r.doc_id == other));
    db.purge(&id).unwrap();
    assert_eq!(stages(), []);
    db.set_history_setup(Some(&HistoryConfig { enabled: false, ..config })).unwrap();
    assert_eq!(h.update().unwrap().state, HistoryState::Disabled);
}

// ts: SqlRpc › keeps the history index in its SQLite table (connection "history")
#[test]
fn stays_on_disk() {
    let dir = Dir::new("history");
    let mut clock = Clock::at(T0);
    let open = || open_in(Some(dir.0.clone()));
    let file = dir.0.join("deals").join("history.cache");
    let (id, rows);
    {
        let t = open();
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let db = t.open_db("deals").unwrap();
        db.set_history_setup(Some(&setup(&["stage", "secret"], Author))).unwrap();
        clock.advance(MIN);
        id = create(&db, json!({ "stage": null, "secret": "swordfish" }));
        clock.advance(MIN);
        change(&db, &id, json!({ "stage": "won" }));
        rows = db.query_history(&HistoryQuery::default()).unwrap().rows;
        assert_eq!(rows.len(), 3, "null is a value");
        t.save_caches().unwrap();
        let bytes = std::fs::read(&file).unwrap();
        assert!(!bytes.windows(9).any(|w| w == b"swordfish"));
    }
    let t = open();
    let db = t.open_db("deals").unwrap();
    assert_eq!(db.query_history(&HistoryQuery::default()).unwrap().rows, rows);
    let s = db.history_index().unwrap().status().unwrap();
    assert_eq!((s.docs_total, s.docs), (0, 1), "nothing was read again");
    db.purge(&id).unwrap();
    drop(t);
    let t = open();
    assert_eq!(t.open_db("deals").unwrap().query_history(&HistoryQuery::default()).unwrap().total, 0);
    let db = t.open_db("deals").unwrap();
    db.set_history_setup(None).unwrap();
    db.history_index().unwrap().update().unwrap();
    assert!(!file.exists());
}

#[test]
fn a_damaged_file_and_what_others_removed() {
    let dir = Dir::new("history-damaged");
    let mut clock = Clock::at(T0);
    let open = || open_in(Some(dir.0.clone()));
    let all = HistoryQuery::default();
    let (ids, before): (Vec<String>, _) = {
        let t = open();
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let db = t.open_db("deals").unwrap();
        db.set_history_setup(Some(&setup(&["stage", "amount"], Author))).unwrap();
        let ids = (0..300).map(|i| create(&db, json!({ "stage": format!("stage {i}"), "amount": i }))).collect();
        clock.advance(MIN);
        let rows = db.query_history(&all).unwrap().rows;
        t.save_caches().unwrap();
        (ids, rows)
    };
    assert_eq!(before.len(), 600);
    // Two at once: the second one has a copy.
    let (t, other) = (open(), open());
    let (db, there) = (t.open_db("deals").unwrap(), other.open_db("deals").unwrap());
    assert_eq!(db.query_history(&all).unwrap().rows, before);
    assert_eq!(there.query_history(&all).unwrap().rows, before);
    change(&there, &ids[1], json!({ "stage": "won" }));
    assert_eq!((there.query_history(&all).unwrap().total, db.query_history(&all).unwrap().total), (601, 601));
    drop((t, other));
    // Nobody told the index.
    let entries = {
        let t = open();
        let store = t.store("deals", mindoodb_core::tenant::Kind::Docs).unwrap();
        let mut store = store.lock().unwrap();
        let entries: Vec<String> = store.doc_metas(&ids[0]).unwrap().into_iter().map(|m| m.id).collect();
        store.delete(&entries).unwrap();
        entries.len()
    };
    assert_eq!(entries, 1);
    let t = open();
    let db = t.open_db("deals").unwrap();
    let now = db.query_history(&all).unwrap().rows;
    assert!(now.len() == 599 && now.iter().all(|r| r.doc_id != ids[0]));
    assert_eq!(db.history_index().unwrap().status().unwrap().docs_total, 0, "nothing else was read again");
    t.save_caches().unwrap();
    drop(t);
    damage(&dir.0.join("deals/history.cache"));
    let t = open();
    let db = t.open_db("deals").unwrap();
    let again = db.query_history(&all).or_else(|_| db.query_history(&all)).unwrap();
    assert_eq!(again.rows, now);
}

#[test]
fn forgets_what_is_old() {
    let (mut clock, t) = (Clock::at(T0), tenant());
    let db = t.open_db("deals").unwrap();
    db.set_history_setup(Some(&HistoryConfig { retention_days: Some(10.0), ..setup(&["stage"], Author) })).unwrap();
    let id = create(&db, json!({ "stage": "lead" }));
    let gone = create(&db, json!({ "stage": "lead" }));
    clock.advance(DAY);
    change(&db, &id, json!({ "stage": "won" }));
    db.delete(&gone).unwrap();
    assert_eq!(db.query_history(&HistoryQuery::default()).unwrap().total, 3);
    clock.advance(20 * DAY);
    let r = db.query_history(&HistoryQuery::default()).unwrap();
    assert_eq!((r.rows.len(), &r.rows[0].value, r.coverage), (1, &json!("won"), HistoryCoverage::Partial));
    // Older times are answered from the documents.
    let groups = db.aggregate(&at(&by_stage(), T0 + HOUR)).unwrap().groups;
    assert_eq!((groups[0].count, t.has_past_open("deals", T0 + HOUR, Author)), (2, true));
}

#[test]
fn not_for_everything() {
    let t = tenant();
    assert!(why(t.open_db("directory").unwrap().history_index()).contains("has no history index"));
    let db = t.open_db("deals").unwrap();
    assert!(why(t.open_db_at("deals", T0).unwrap().history_index()).contains("has no history index"));
    let h = db.history_index().unwrap();
    db.set_history_setup(Some(&setup(&[], Author))).unwrap();
    let s = h.update().unwrap();
    assert_eq!((s.state, s.last_error.unwrap().contains("No fields to track")), (HistoryState::Disabled, true));
}

// ---- its queries

/// 60 deals with up to four stages.
fn deals(db: &Db, clock: &mut Clock) {
    db.set_history_setup(Some(&setup(&["stage", "amount", "tags"], Author))).unwrap();
    let mut rnd = Random(3);
    enum Event {
        Create(Value),
        Change(Value),
        Delete,
    }
    let mut events: Vec<(i64, String, Event)> = vec![];
    for i in 0..60 {
        let mut t = T0 + rnd.below(60 * DAY);
        let id = format!("deal_{i:03}");
        let amount = if rnd.next() < 0.1 { json!("n/a") } else { json!(rnd.below(1000)) };
        let tags = if i % 3 == 0 { json!(["a"]) } else { json!([]) };
        events.push((t, id.clone(), Event::Create(json!({ "stage": "lead", "amount": amount, "tags": tags }))));
        let mut s = 1;
        while s < 4 && rnd.next() < 0.8 {
            t += rnd.below(15 * DAY) + 1;
            let stage = if s == 3 { ["won", "lost"][rnd.below(2) as usize] } else { STAGES[s] };
            let set = if rnd.next() < 0.3 { json!({ "stage": stage, "amount": rnd.below(1000) }) } else { json!({ "stage": stage }) };
            events.push((t, id.clone(), Event::Change(set)));
            s += 1;
        }
        if rnd.next() < 0.1 {
            events.push((t + 3 * DAY, id, Event::Delete));
        }
    }
    events.sort_by_key(|e| e.0);
    for (t, id, e) in events {
        clock.set(t);
        match e {
            Event::Create(v) => _ = db.create_docs(&[NewDoc { id: Some(&id), values: values(v), ..Default::default() }]).unwrap(),
            Event::Change(v) => change(db, &id, v),
            Event::Delete => db.delete(&id).unwrap(),
        }
    }
    clock.set(END + DAY);
    assert_eq!(db.history_index().unwrap().update().unwrap().state, HistoryState::Ready);
}
/// 2026-04-01
const END: i64 = T0 + 90 * DAY;

// ts: HistoryQueries › computes calendar buckets
#[test]
fn calendar() {
    let day = |n: i64| T0 + n * DAY;
    let weeks = buckets(day(6), day(19), Bucket::Week, 0).unwrap();
    let expected = [(day(4), day(11), "2026-W02"), (day(11), day(18), "2026-W03"), (day(18), day(19), "2026-W04")];
    assert_eq!(weeks, expected.map(|(a, b, l)| (a, b, l.to_string())));
    let names = |a, b, bucket| buckets(a, b, bucket, 0).unwrap().into_iter().map(|b| b.2).collect::<Vec<_>>();
    assert_eq!(names(day(33), day(181), Bucket::Quarter), ["2026-Q1", "2026-Q2"]);
    assert_eq!(names(day(-1), day(33), Bucket::Month), ["2025-12", "2026-01", "2026-02"]);
    assert_eq!(names(day(-1), day(1), Bucket::Year), ["2025", "2026"]);
    // The last week of 2020 had days of 2021.
    assert_eq!(names(1_609_459_200_000, 1_609_459_200_001, Bucket::Week), ["2020-W53"]);
    assert_eq!(buckets(T0, day(2), Bucket::Day, 60).unwrap()[0].0, T0 - HOUR);
    assert_eq!(names(T0, T0 + 5, Bucket::Ms(2)).len(), 3);
    for (a, b, bucket) in [(5, 5, Bucket::Day), (0, 5, Bucket::Ms(0)), (0, T0, Bucket::Ms(1))] {
        assert!(buckets(a, b, bucket, 0).is_err());
    }
    let q = |bucket: Value| TrendQuery::from_json(&json!({ "range": [T0, "2026-04-01"], "bucket": bucket }));
    assert_eq!((q(json!("month")).unwrap().range, q(json!(5)).unwrap().bucket), ((T0, END), Bucket::Ms(5)));
    assert!(why(q(json!("decade"))).contains("Unknown bucket"));
}

// ts: HistoryQueries › trend: SQL equals JavaScript and the time-travel instances at the bucket ends
#[test]
fn trends() {
    let (mut clock, t) = (Clock::at(T0), tenant());
    let db = t.open_db("deals").unwrap();
    deals(&db, &mut clock);
    let totals: BTreeMap<String, Total> =
        [("amount", TotalOp::Sum), ("n", TotalOp::Count), ("avg", TotalOp::Avg), ("min", TotalOp::Min), ("max", TotalOp::Max)]
            .map(|(name, op)| (name.to_string(), Total::of(op, "amount")))
            .into();
    let round = |t: &BTreeMap<String, Value>| t.values().map(|v| v.as_f64().map(|f| (f * 1e6).round() as i64)).collect::<Vec<_>>();
    let a = Aggregate { group_by: vec!["stage".into()], totals: totals.clone(), ..Default::default() };
    for bucket in [Bucket::Week, Bucket::Month, Bucket::Ms(5 * DAY)] {
        let r =
            db.trend(&TrendQuery { group_by: Some("stage".into()), totals: totals.clone(), ..TrendQuery::of((T0, END), bucket) }).unwrap();
        assert_eq!(r.coverage, HistoryCoverage::Full);
        let ends: BTreeSet<i64> = r.points.iter().map(|p| p.end).collect();
        assert!(ends.len() > 2);
        for end in ends {
            let there: Vec<_> =
                r.points.iter().filter(|p| p.end == end).map(|p| (vec![p.key.clone()], p.count, round(&p.totals))).collect();
            let expected: Vec<_> = then(&t, &a, end, Author).into_iter().map(|g| (g.key, g.count, round(&g.totals))).collect();
            assert_eq!(there, expected, "{bucket:?} {end}");
        }
    }
    let q = json!({ "range": [T0, END], "bucket": "month", "filter": "v.gt(v.field(\"amount\"), 500)", "totals": { "max": { "op": "max", "field": "amount" } } });
    let r = db.trend(&TrendQuery::from_json(&q).unwrap()).unwrap();
    assert!(!r.points.is_empty() && r.points.iter().all(|p| p.totals["max"].as_f64().unwrap() > 500.0));
}

// ts: HistoryQueries › durations, transitions and change statistics: SQL equals JavaScript
#[test]
fn how_long_and_where_to() {
    let (mut clock, t) = (Clock::at(T0), tenant());
    let db = t.open_db("deals").unwrap();
    deals(&db, &mut clock);
    let spans = db.query_history(&HistoryQuery { fields: Some(vec!["stage".into()]), ..Default::default() }).unwrap().rows;
    let q = DurationsQuery { field: "stage".into(), range: (T0, END), ..Default::default() };
    let d = db.durations(&q).unwrap();
    assert_eq!(d.values.iter().map(|d| d.value.as_str().unwrap()).collect::<Vec<_>>(), ["lead", "lost", "proposal", "qualified", "won"]);
    for d in &d.values {
        let mut each: Vec<i64> =
            spans.iter().filter(|s| s.value == d.value).map(|s| s.valid_to.unwrap_or(END).min(END) - s.valid_from).collect();
        each.retain(|ms| *ms > 0);
        each.sort();
        assert_eq!((d.count, d.total_ms, d.min_ms, d.max_ms), (each.len(), each.iter().sum(), each[0], *each.last().unwrap()));
        assert_eq!(d.median_ms, each[(each.len() - 1) / 2]);
        assert!(d.median_ms <= d.p90_ms && d.p90_ms <= d.max_ms && d.docs <= d.count);
    }
    assert!(d.values[0].docs > 30);

    let r = db.transitions(&q).unwrap().transitions;
    assert_eq!(r[0].from, None);
    let count = |from: Option<&str>, to: &str| {
        let is = |t: &&Transition| t.from == from.map(|f| json!(f)) && t.to == to;
        r.iter().find(is).map(|t| (t.count, t.avg_after_ms)).unwrap()
    };
    assert_eq!(count(None, "lead"), (60, None));
    let (n, after) = count(Some("lead"), "qualified");
    let mut leads: Vec<i64> = vec![];
    for s in spans.iter().filter(|s| s.value == "lead") {
        if let Some(to) =
            s.valid_to.filter(|to| spans.iter().any(|n| n.doc_id == s.doc_id && n.valid_from == *to && n.value == "qualified"))
        {
            leads.push(to - s.valid_from);
        }
    }
    assert_eq!((n, after), (leads.len(), Some(leads.iter().sum::<i64>() as f64 / leads.len() as f64)));

    let stats = |by| db.change_stats(&ChangeStatsQuery::of((T0, END), by)).unwrap().stats;
    let total = db.query_history(&HistoryQuery::default()).unwrap().rows.iter().filter(|r| r.valid_from < END).count();
    for by in [ChangesBy::Author, ChangesBy::DocId, ChangesBy::Field] {
        let s = stats(by);
        assert_eq!(s.iter().map(|s| s.sets).sum::<usize>(), total);
        assert!(s.is_sorted_by_key(|s| (std::cmp::Reverse(s.changes), std::cmp::Reverse(s.sets), s.key.clone())));
    }
    let fields = stats(ChangesBy::Field);
    let stage = fields.iter().find(|s| s.key == "stage").unwrap();
    assert_eq!((stage.changes > 40, stage.changes), (true, stage.sets - 60));
}

// ts: HistoryQueries › queryHistory: a document's field history and spans at a point in time
#[test]
fn single_values() {
    let (mut clock, t) = (Clock::at(T0), tenant());
    let db = t.open_db("deals").unwrap();
    deals(&db, &mut clock);
    let ask = |v: Value| HistoryQuery::from_json(&v).and_then(|q| db.query_history(&q));
    let one = ask(json!({ "time": { "all": true }, "docId": "deal_001", "fields": ["stage"] })).unwrap().rows;
    assert_eq!(one[0].value, "lead");
    assert!(one.windows(2).all(|w| w[1].valid_from >= w[0].valid_to.unwrap()));

    let at = T0 + 30 * DAY;
    let leads = v::eq(v::field("stage"), "lead");
    let q =
        HistoryQuery { time: Period::At(at), fields: Some(vec!["stage".into()]), filter: Some(leads.clone().into()), ..Default::default() };
    let mut there: Vec<String> = db.query_history(&q).unwrap().rows.into_iter().map(|r| r.doc_id).collect();
    there.sort();
    let past = t.open_db_at("deals", at).unwrap();
    assert_eq!(there, ids(&past.query(&Query::of(leads)).unwrap().rows));

    let q = json!({ "time": { "fromTo": [T0, "2026-04-01"] }, "limit": 5, "offset": 2, "direction": "descending" });
    let r = ask(q).unwrap();
    assert_eq!((r.rows.len(), r.total > 100, r.rows.is_sorted_by_key(|r| -r.valid_from)), (5, true, true));
    assert!(why(ask(json!({ "time": { "all": true }, "filter": "v.eq(v.field(\"title\"), \"x\")" }))).contains("not tracked"));
    assert!(why(ask(json!({ "time": { "sometimes": true } }))).contains("Unknown time selection"));
    assert!(why(ask(json!({ "time": { "between": [5, 5] } }))).contains("start < end"));

    // What each selection means.
    let all = ask(json!({ "time": { "all": true } })).unwrap().rows;
    let (a, b) = (all[20].valid_from, all[90].valid_from);
    let count = |time: Value| ask(json!({ "time": time })).unwrap().total;
    let expected = |f: &dyn Fn(i64, i64) -> bool| all.iter().filter(|r| f(r.valid_from, r.valid_to.unwrap_or(i64::MAX))).count();
    assert_eq!(count(json!({ "asOf": b })), expected(&|from, to| from < b && to >= b));
    assert_eq!(count(json!({ "fromTo": [a, b] })), expected(&|from, to| from < b && to > a));
    assert_eq!(count(json!({ "between": [a, b] })), expected(&|from, to| from <= b && to > a));
    assert_eq!(count(json!({ "containedIn": [a, b] })), expected(&|from, to| from >= a && to <= b));
}

// ts: HistoryQueries › answers aggregate asOf and compareAt from the exact index
#[test]
fn from_the_index() {
    let (mut clock, t) = (Clock::at(T0), tenant());
    let db = t.open_db("deals").unwrap();
    deals(&db, &mut clock);
    let (from, to) = (T0 + 20 * DAY, T0 + 45 * DAY);
    let by_tags = Aggregate {
        group_by: vec!["tags".into(), "stage".into()],
        totals: [("max".to_string(), Total::of(TotalOp::Max, "amount"))].into(),
        ..Default::default()
    };
    for a in [by_stage(), by_tags, Aggregate { by_count: true, limit: Some(2), ..by_stage() }] {
        let r = db.aggregate(&at(&a, to)).unwrap();
        assert!(!t.has_past_open("deals", to, Author));
        assert_eq!(r.groups, then(&t, &a, to, Author));
    }
    let q = CompareAt::of(from, Some(to)).fields(&["stage", "amount"]);
    let d = db.compare_at(&q).unwrap();
    assert!(!t.has_past_open("deals", from, Author) && !t.has_past_open("deals", to, Author));
    // Other fields are read from the documents.
    let slow = db.compare_at(&CompareAt { totals: [("n".into(), Total::of(TotalOp::Count, "other"))].into(), ..q }).unwrap();
    assert!(t.has_past_open("deals", from, Author));
    assert_eq!(
        (ids(&d.added), ids(&d.removed), &d.changed, d.unchanged),
        (ids(&slow.added), ids(&slow.removed), &slow.changed, slow.unchanged)
    );
    assert!(!d.changed.is_empty() && !d.added.is_empty());
}

// ---- agents

/// Returns when the runs began and ended.
fn runs(db: &Db, clock: &mut Clock, rnd: &mut Random) -> Vec<(i64, i64)> {
    let (mut docs, mut runs): (Vec<String>, Vec<(i64, i64)>) = (vec![], vec![]);
    for step in 0..120 {
        clock.advance(rnd.below(20 * MIN) + 1);
        if docs.len() < 5 || rnd.next() < 0.12 {
            docs.push(create(db, json!({ "stage": "lead", "amount": rnd.below(1000) })));
            continue;
        }
        let id = docs[rnd.below(docs.len() as i64) as usize].clone();
        if db.find(&id).unwrap().is_none() {
            continue;
        }
        if rnd.next() < 0.3 {
            let by = db.attributed(&agent(json!({ "via": "webmcp", "tool": "deal_update", "runId": format!("run-{step}") }))).unwrap();
            let start = clock.0;
            for call in 0..3 + rnd.below(3) {
                if call > 0 {
                    clock.advance(2000 + rnd.below(8000));
                }
                let set = if rnd.next() < 0.5 { json!({ "stage": rnd.stage() }) } else { json!({ "amount": rnd.below(1000) }) };
                change(&by, &id, set);
            }
            runs.push((start, clock.0));
        } else if rnd.next() < 0.1 {
            db.delete(&id).unwrap();
        } else {
            change(db, &id, json!({ "stage": rnd.stage(), "amount": rnd.below(1000) }));
        }
    }
    clock.advance(MIN);
    runs
}

// ts: HistoryAgentRuns › `merges agent runs and stays exact for asOf/compareAt (${storage})`
#[test]
fn runs_as_one_version() {
    for seed in [5, 9] {
        let (mut clock, t, mut rnd) = (Clock::at(T0), tenant(), Random(seed));
        let db = t.open_db("deals").unwrap();
        let runs = runs(&db, &mut clock, &mut rnd);
        assert!(runs.len() > 10);
        let config = HistoryConfig { coalesce_seconds: 60.0, ..setup(&["stage", "amount"], Author) };
        db.set_history_setup(Some(&HistoryConfig { coalesce_seconds: 0.0, ..config.clone() })).unwrap();
        let h = db.history_index().unwrap();
        let plain = h.update().unwrap();
        db.set_history_setup(Some(&HistoryConfig { coalesce_agent_runs: true, coalesce_seconds: 0.0, ..config })).unwrap();
        assert!(h.update().unwrap().versions < plain.versions);

        let mut cutoffs: Vec<i64> = runs.iter().take(8).map(|(a, b)| a + (b - a) / 2).collect();
        cutoffs.extend((0..6).map(|_| T0 + rnd.below(clock.0 - T0)));
        for c in cutoffs {
            let groups = db.aggregate(&at(&by_stage(), c)).unwrap().groups;
            assert!(!t.has_past_open("deals", c, Author));
            assert_eq!(groups, then(&t, &by_stage(), c, Author), "{c}");
        }
        assert!(h.replayed() > 0);
        let (a, b) = runs[2];
        let (inside, after) = (a + (b - a) / 2, b + MIN);
        let q = CompareAt::of(inside, Some(after)).fields(&["stage", "amount"]);
        let d = db.compare_at(&q).unwrap();
        assert!(!t.has_past_open("deals", inside, Author));
        db.set_history_setup(None).unwrap();
        let slow = db.compare_at(&q).unwrap();
        assert!(t.has_past_open("deals", inside, Author));
        assert_eq!(
            (ids(&d.added), ids(&d.removed), d.changed, d.unchanged),
            (ids(&slow.added), ids(&slow.removed), slow.changed, slow.unchanged)
        );
    }
}

// ts: HistoryAgentRuns › rounds asOf and compareAt down, so repeated relative points reuse one instance
#[test]
fn rounded() {
    let (mut clock, t) = (Clock::at(T0), tenant());
    let db = t.open_db("deals").unwrap();
    runs(&db, &mut clock, &mut Random(13));
    let now = clock.0;
    let week_ago = now.div_euclid(MIN) * MIN - 7 * DAY;
    for ms in [12_345, 23_456] {
        db.query(&Query::default().as_of(AsOf::from(week_ago + ms).rounded(Rounding::Minute))).unwrap();
        assert!(!t.has_past_open("deals", week_ago + ms, Author));
    }
    assert!(t.has_past_open("deals", week_ago, Author));
    let d = db.compare_at(&CompareAt { round_to: Some(Rounding::Hour), ..CompareAt::of(now - HOUR + 999, Some(now - 1)) }).unwrap();
    let hour = |t: i64| t.div_euclid(HOUR) * HOUR;
    assert_eq!((d.from, d.to), (hour(now - HOUR + 999), Some(hour(now - 1))));
    let q = json!({ "asOf": now, "roundTo": "week" });
    assert!(why(Query::from_json(&q, &|_| Ok(db.clone()))).contains("roundTo"));
}

// ts: HistoryAgentRuns › uses the history index's clock when asOf names none
#[test]
fn the_clock_of_the_index() {
    let (mut clock, t) = (Clock::at(T0), tenant());
    let db = t.open_db("deals").unwrap();
    runs(&db, &mut clock, &mut Random(17));
    stamp_by(&t, "deals", |m| m.created_at + HOUR);
    clock.advance(2 * HOUR);
    db.set_history_setup(Some(&setup(&["stage", "amount"], Trusted))).unwrap();
    let c = T0 + (clock.0 - T0) / 2;
    let r = db.aggregate(&at(&by_stage(), c)).unwrap();
    assert!(!t.has_past_open("deals", c, Trusted) && r.total > 0);
    assert_eq!(r.groups, then(&t, &by_stage(), c, Trusted));
    assert!(db.aggregate(&at(&by_stage(), AsOf::by(c, Author))).unwrap().total > 0);
    assert!(t.has_past_open("deals", c, Author));
}

/// Of a run in a document, from its history.
#[derive(Default, Debug, PartialEq)]
struct Part {
    entries: usize,
    tools: BTreeSet<String>,
    from: i64,
    to: i64,
}

// ts: HistoryAgentActivity › `reports every agent run like iterateDocumentHistory (${storage})`
#[test]
fn what_agents_did() {
    for seed in [21, 23] {
        let (mut clock, t, mut rnd) = (Clock::at(T0), tenant(), Random(seed));
        let db = t.open_db("deals").unwrap();
        let mut docs: Vec<String> = vec![];
        let mut n = 0;
        let mut counter = || {
            n += 1;
            n
        };
        for step in 0..70 {
            clock.advance(rnd.below(30 * MIN) + 1);
            if docs.len() < 6 || rnd.next() < 0.15 {
                docs.push(create(&db, json!({ "stage": "lead", "amount": rnd.below(1000) })));
                continue;
            }
            let r = rnd.next();
            let any = |rnd: &mut Random| docs[rnd.below(docs.len() as i64) as usize].clone();
            if r < 0.35 {
                let app = if rnd.next() < 0.5 { "crm" } else { "assistant" };
                for _ in 0..1 + rnd.below(3) {
                    let id = any(&mut rnd);
                    for _ in 0..1 + rnd.below(3) {
                        clock.advance(1000 + rnd.below(5000));
                        let (tool, set) = match rnd.below(3) {
                            0 => ("deal_note", json!({ "notes": format!("note {}", counter()) })),
                            1 => ("deal_assign", json!({ "owner": format!("user{}", counter()) })),
                            _ => ("deal_update", json!({ "stage": rnd.stage(), "amount": counter() })),
                        };
                        let confirmed = rnd.next() < 0.5;
                        let by = json!({ "via": "webmcp", "app": app, "tool": tool, "runId": format!("run-{step}"), "model": "test-model", "confirmed": confirmed });
                        change(&db.attributed(&agent(by)).unwrap(), &id, set);
                    }
                }
            } else if r < 0.45 {
                let by = agent(json!({ "via": "mcp", "tool": "deal_update" }));
                change(&db.attributed(&by).unwrap(), &any(&mut rnd), json!({ "amount": counter() }));
            } else {
                change(&db, &any(&mut rnd), json!({ "stage": rnd.stage(), "amount": counter() }));
            }
        }
        clock.advance(MIN);
        db.set_history_setup(Some(&setup(&["stage", "amount"], Author))).unwrap();

        let mut expected: BTreeMap<String, (Attribution, BTreeMap<String, Part>)> = BTreeMap::new();
        for id in &docs {
            for step in db.history(id).unwrap() {
                let step = step.unwrap();
                let Some(a) = step.attribution.clone() else { continue };
                let run = a.run_id.clone().unwrap_or_else(|| format!("~{}", step.entry.id));
                let at = step.entry.created_at;
                let part = expected.entry(run).or_insert_with(|| (a.clone(), BTreeMap::new())).1.entry(id.clone()).or_default();
                part.entries += 1;
                part.tools.extend(a.tool);
                part.from = if part.entries == 1 { at } else { part.from.min(at) };
                part.to = part.to.max(at);
            }
        }
        assert!(expected.len() > 10);
        let all = |q: AgentRunsQuery| {
            let (mut out, mut q) = (vec![], AgentRunsQuery { limit: Some(4), ..q });
            loop {
                let page = db.agent_runs(&q).unwrap();
                out.extend(page.runs);
                q.after = page.next_cursor;
                if q.after.is_none() {
                    return out;
                }
            }
        };
        let runs = all(AgentRunsQuery::default());
        assert!(runs.is_sorted_by(|a, b| a.to >= b.to));
        assert_eq!((runs.len(), runs.iter().map(|r| &r.run).collect::<BTreeSet<_>>()), (expected.len(), expected.keys().collect()));
        for r in &runs {
            let (a, parts) = &expected[&r.run];
            assert_eq!((&r.via, &r.app), (&a.via, &a.app));
            let found: BTreeMap<String, Part> = r
                .docs
                .iter()
                .map(|d| (d.doc_id.clone(), Part { entries: d.entries, tools: d.tools.iter().cloned().collect(), from: d.from, to: d.to }))
                .collect();
            assert_eq!(&found, parts, "{}", r.run);
            assert_eq!(r.entries, parts.values().map(|p| p.entries).sum::<usize>());
            for d in r.docs.iter().filter(|d| d.tools.contains(&"deal_note".into())) {
                assert!(d.fields.contains(&"notes".into()), "also those the index does not have");
            }
        }
        assert!(runs.iter().any(|r| r.run_id.is_none()) && runs.iter().any(|r| r.docs.len() > 1));

        let of = |keep: &dyn Fn(&AgentRun) -> bool| runs.iter().filter(|r| keep(r)).cloned().collect::<Vec<_>>();
        let crm = all(AgentRunsQuery { app: Some("crm".into()), ..Default::default() });
        assert_eq!((crm.is_empty(), &crm), (false, &of(&|r| r.app.as_deref() == Some("crm"))));
        let mid = T0 + (clock.0 - T0) / 2;
        let recent = all(AgentRunsQuery { range: Some((mid, clock.0)), ..Default::default() });
        assert!(!recent.is_empty() && recent.len() < runs.len() && recent.iter().all(|r| r.to >= mid));
        let one = runs.iter().find(|r| r.docs.len() > 1).unwrap().docs[0].doc_id.clone();
        let of_doc = all(AgentRunsQuery { doc_id: Some(one.clone()), ..Default::default() });
        assert!(of_doc.iter().all(|r| r.docs.len() == 1 && r.docs[0].doc_id == one));
        assert_eq!(of_doc.len(), of(&|r| r.docs.iter().any(|d| d.doc_id == one)).len());
        assert!(why(db.agent_runs(&AgentRunsQuery { after: Some("x".into()), ..Default::default() })).contains("cursor"));

        let values = |agent| db.query_history(&HistoryQuery { agent, ..Default::default() }).unwrap();
        let (everyone, agents, users) = (values(None), values(Some(true)), values(Some(false)));
        assert_eq!(agents.total + users.total, everyone.total);
        assert!(agents.total > 0 && agents.rows.iter().all(|r| r.agent.is_some()) && users.rows.iter().all(|r| r.agent.is_none()));
        let page = db.query_history(&HistoryQuery { agent: Some(true), limit: Some(7), offset: 3, ..Default::default() }).unwrap();
        assert_eq!((page.total, &page.rows[..]), (agents.total, &agents.rows[3..10]));

        let stats = |by| db.change_stats(&ChangeStatsQuery::of((T0, clock.0), by)).unwrap().stats;
        assert_eq!(stats(ChangesBy::Agent).iter().map(|s| s.key.as_str()).collect::<BTreeSet<_>>(), ["agent", "user"].into());
        for (by, label) in [(ChangesBy::App, "app"), (ChangesBy::Tool, "tool"), (ChangesBy::RunId, "runId")] {
            let mut expected: BTreeMap<String, usize> = BTreeMap::new();
            for r in &everyone.rows {
                let key = json!(r.agent)[label].as_str().unwrap_or("").to_string();
                *expected.entry(key).or_default() += 1;
            }
            assert_eq!(stats(by).into_iter().map(|s| (s.key, s.sets)).collect::<BTreeMap<_, _>>(), expected);
        }

        db.history_index().unwrap().remove(&one).unwrap();
        let left = all(AgentRunsQuery::default());
        assert!(!left.is_empty() && !left.iter().any(|r| r.docs.iter().any(|d| d.doc_id == one)));
    }
}
