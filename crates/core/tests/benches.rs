//! Measurements on data as large as in practice. They print what they find and only check
//! that the answers are right. Not run with the other tests:
//!
//!   cargo test --release -p mindoodb-core --test benches -- --ignored --nocapture --test-threads 1 [name]
//!
//! BENCH_DOCS sets the number of documents. The data are those of the TypeScript benchmarks of
//! the same names, with the same random numbers.
use mindoodb_core::attribution::Attribution;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::draft::Part;
use mindoodb_core::expr::v;
use mindoodb_core::fulltext::{TextConfig, TextSearch};
use mindoodb_core::query::*;
use mindoodb_core::summary::SummaryConfig;
use mindoodb_core::time::TimeBasis;
use mindoodb_core::timeline::*;
use mindoodb_core::value::{atomic, iso};
use mindoodb_core::view::{Column, Order, TotalMode, View};
use mindoodb_core::{clock, path};
use serde_json::{json, Map, Value};
use std::time::Instant;

mod common;
use common::*;

fn number(name: &str, or: usize) -> usize {
    std::env::var(name).ok().map_or(or, |v| v.parse().unwrap_or_else(|_| panic!("{name} is no number")))
}
fn ms(from: Instant) -> f64 {
    from.elapsed().as_secs_f64() * 1e3
}
fn timed<T>(what: &str, f: impl FnOnce() -> T) -> T {
    let from = Instant::now();
    let r = f();
    println!("{what:<58} {:>9.1} ms   {:>5.0} MB", ms(from), memory());
    r
}
/// The middle one of seven.
fn median<T>(what: &str, mut f: impl FnMut() -> T) -> T {
    let mut last = None;
    let mut all: Vec<f64> = (0..7)
        .map(|_| {
            let from = Instant::now();
            last = Some(f());
            ms(from)
        })
        .collect();
    all.sort_by(f64::total_cmp);
    println!("{what:<58} {:>9.2} ms", all[3]);
    last.unwrap()
}
/// What the process takes up now, in MB.
fn memory() -> f64 {
    let out = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse::<f64>().unwrap() / 1024.0
}
fn size_of(path: &std::path::Path) -> f64 {
    let own = |m: std::fs::Metadata| if m.is_dir() { 0.0 } else { m.len() as f64 / 1e6 };
    let below = std::fs::read_dir(path).into_iter().flatten().map(|e| size_of(&e.unwrap().path())).sum::<f64>();
    own(path.metadata().unwrap()) + below
}
fn values(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}
fn new(v: Value) -> NewDoc<'static> {
    NewDoc { values: values(v), ..Default::default() }
}

/// Words of a language that does not exist, the same each time.
struct Text(i32);
impl Text {
    const WORDS: &'static str = "lorem ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod tempor incididunt ut labore meeting project invoice offer review update";
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b79f5);
        let s = self.0 as u32;
        let mut t = (s ^ (s >> 15)).wrapping_mul(s | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 61));
        (t ^ (t >> 14)) as f64 / 4_294_967_296.0
    }
    fn of(&mut self, chars: usize) -> String {
        let words: Vec<&str> = Self::WORDS.split(' ').collect();
        let mut out = String::new();
        while out.len() < chars {
            out += words[(self.next() * words.len() as f64) as usize];
            out.push(' ');
        }
        out.truncate(chars);
        out
    }
}
const FOLDERS: [&str; 10] = ["Inbox", "Archive", "Sent", "Projects", "Customers", "Invoices", "Newsletter", "Team", "Travel", "Private"];
fn mail(i: usize, text: &mut Text, with_body: bool) -> Value {
    let mut m = json!({
        "type": atomic("message"), "subject": atomic(text.of(50)), "from": atomic(format!("{} <sender{}@example.com>", text.of(14), i % 500)),
        "receivedAt": atomic(iso(1_577_836_800_000 + i as i64 * 60_000)), "folder": atomic(FOLDERS[i % 10]), "isRead": !i.is_multiple_of(4),
        "size": 2000 + i % 7000, "preview": atomic(text.of(140)),
    });
    if with_body {
        m["to"] = atomic("me@example.com");
        m["body"] = atomic(text.of(1500));
    }
    m
}
fn seed(db: &Db, docs: usize, with_body: bool) {
    let text = &mut Text(42);
    for from in (0..docs).step_by(500) {
        let part: Vec<NewDoc> = (from..docs.min(from + 500)).map(|i| new(mail(i, text, with_body))).collect();
        db.create_docs(&part).unwrap();
    }
}
fn inbox(offset: usize) -> Query<'static> {
    let mut q = Query { limit: Some(50), offset, ..Default::default() }.sorted([SortKey::down("receivedAt")]);
    q.filter = Some(v::eq(v::field("folder"), "Inbox").into());
    q
}

// ts: LargeScaleBench › `${DOCS} documents in SQLite stores`
#[test]
#[ignore = "a measurement"]
fn a_large_database() {
    let docs = number("BENCH_DOCS", 10_000);
    let dir = Dir::new("bench-large");
    let open = || open_in(Some(dir.0.clone()));
    let t = open();
    t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
    println!("{docs} mails, {:.0} MB before", memory());
    let db = t.open_db("mail").unwrap();
    timed("create", || seed(&db, docs, false));
    drop(db);
    drop(t);
    println!("stores {:.0} MB", size_of(&dir.0));

    // Nothing is derived from the documents yet.
    let t = open();
    let db = t.open_db("mail").unwrap();
    let config = SummaryConfig::from_json(&json!({ "indexes": [["folder", "receivedAt"], "receivedAt", "subject"] })).unwrap();
    db.set_summary_setup(Some(&config)).unwrap();
    timed("build the summary", || db.summary().unwrap().update().unwrap());
    let ids = db.doc_ids(&[]).unwrap();
    let sample: Vec<&String> = ids.iter().step_by((ids.len() / 2000).max(1)).take(2000).collect();
    timed(&format!("read {} documents", sample.len()), || sample.iter().for_each(|id| _ = db.get(id).unwrap()));
    let first = median("Inbox, newest first, 50 rows", || db.query(&inbox(0)).unwrap());
    let all = docs.div_ceil(10);
    assert_eq!((first.total, first.rows.len()), (all, 50.min(all)));
    median("the same from the middle", || db.query(&inbox(docs / 20)).unwrap());
    let q = Query { limit: Some(50), ..Default::default() };
    median("all, by subject, 50 rows", || db.query(&q.clone().sorted([SortKey::up("subject")])).unwrap());
    let unread = v::and([v::eq(v::field("folder"), "Inbox"), v::eq(v::field("isRead"), false)]);
    let by_size = Query { filter: Some(unread.into()), ..q.clone() }.sorted([SortKey::down("size")]);
    median("unread in Inbox, largest first, 50 rows", || db.query(&by_size).unwrap());
    let large = Query { filter: Some(v::gt(v::field("size"), 8000).into()), ..q.clone() }.sorted([SortKey::down("receivedAt")]);
    median("size > 8000, newest first, 50 rows", || db.query(&large).unwrap());
    let found = Query { filter: Some(v::contains(v::field("subject"), "invoice offer").into()), ..q }.sorted([SortKey::down("receivedAt")]);
    median("subject contains, newest first, 50 rows", || db.query(&found).unwrap());
    let folders = Aggregate { group_by: vec!["folder".into()], ..Default::default() };
    assert_eq!(median("count by folder", || db.aggregate(&folders).unwrap()).groups.len(), docs.min(10));
    let one = &ids[docs / 3];
    timed("change one and query", || {
        db.change(&mut db.get(one).unwrap(), &[("folder", json!("Inbox"))]).unwrap();
        db.query(&inbox(0)).unwrap()
    });

    db.set_text_setup(Some(&TextConfig { enabled: true, ..Default::default() })).unwrap();
    timed("build the full text index", || db.fulltext().unwrap().update().unwrap());
    for words in ["meeting project", "invoice", "lorem ipsum dolor"] {
        median(&format!("search \"{words}\""), || db.search(TextSearch::of(words)).unwrap());
    }
    db.change(&mut db.get(one).unwrap(), &[("subject", json!("unique zebra subject"))]).unwrap();
    assert_eq!(timed("search after a change", || db.search("zebra").unwrap()).doc_ids(), [one]);
    timed("save the caches", || t.save_caches().unwrap());
    println!("with caches {:.0} MB", size_of(&dir.0));
    drop(db);
    drop(t);

    let t = timed("open the tenant again", open);
    let db = t.open_db("mail").unwrap();
    assert_eq!(timed("first query after opening", || db.query(&inbox(0)).unwrap()).total, all + 1);
    assert_eq!(timed("first search after opening", || db.search("zebra").unwrap()).doc_ids(), [one]);
}

// ts: SummaryStoreMemoryBench › reports heap per summary entry
#[test]
#[ignore = "a measurement"]
fn memory_of_the_summary() {
    let docs = number("BENCH_DOCS", 10_000);
    let dir = Dir::new("bench-summary");
    let open = || open_in(Some(dir.0.clone()));
    let t = open();
    t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
    seed(&t.open_db("mail").unwrap(), docs, true);
    drop(t);
    for what in ["built from documents", "from its file"] {
        let t = open();
        let db = t.open_db("mail").unwrap();
        let before = memory();
        timed(&format!("{docs} mails, summary {what}"), || db.summary().unwrap().update().unwrap());
        assert_eq!(db.summary().unwrap().len().unwrap(), docs);
        let more = memory() - before;
        println!("{more:.1} MB more, {:.0} bytes for each document", more * 1048576.0 / docs as f64);
        t.save_caches().unwrap();
        println!("file {:.1} MB", size_of(&dir.0.join("mail/summary.cache")));
    }
}

/// The random numbers of the benchmarks of drafts and history.
struct Dice(u64);
impl Dice {
    fn next(&mut self) -> f64 {
        self.0 = (self.0 * 1_103_515_245 + 12_345) % 2_147_483_648;
        self.0 as f64 / 2_147_483_648.0
    }
    fn one<T: Copy>(&mut self, of: &[T]) -> T {
        of[(self.next() * of.len() as f64) as usize]
    }
}
fn agent(run: &str) -> Attribution {
    serde_json::from_value(json!({ "v": 1, "kind": "agent", "via": "webmcp", "tool": "deal_update", "runId": run })).unwrap()
}
fn sum_of_amounts() -> Aggregate {
    let totals = [("sum".to_string(), Total::of(TotalOp::Sum, "amount"))].into();
    Aggregate { group_by: vec!["stage".into()], totals, ..Default::default() }
}

// ts: DraftBench › opens, edits, queries, commits and discards a draft
#[test]
#[ignore = "a measurement"]
fn drafts() {
    let docs = number("BENCH_DOCS", 10_000);
    let dir = Dir::new("bench-drafts");
    let t = open_in(Some(dir.0.clone()));
    t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
    let live = t.open_db("crm").unwrap();
    let rnd = &mut Dice(42);
    let all: Vec<NewDoc> = (0..docs)
        .map(|i| {
            let stage = rnd.one(&["lead", "qualified", "proposal", "negotiation", "won", "lost"]);
            let amount = (1000.0 + rnd.next() * 99_000.0).round();
            new(json!({ "title": format!("Deal {i}"), "stage": stage, "amount": amount, "owner": format!("user{}", (rnd.next() * 25.0) as u8) }))
        })
        .collect();
    timed(&format!("create {docs} deals"), || all.chunks(1000).for_each(|part| _ = live.create_docs(part).unwrap()));
    timed("build the summary", || live.summary().unwrap().update().unwrap());
    live.set_text_setup(Some(&TextConfig::on().including(&["title"]))).unwrap();
    timed("build the full text index", || live.fulltext().unwrap().update().unwrap());
    let ids = live.doc_ids(&[]).unwrap();
    let measure = |db: &Db| {
        median("  sum by stage", || db.aggregate(&sum_of_amounts()).unwrap());
        let won = Query { filter: Some(v::eq(v::field("stage"), "won").into()), limit: Some(50), ..Default::default() };
        let page = median("  won, highest first, 50 rows", || db.query(&won.clone().sorted([SortKey::down("amount")])).unwrap());
        assert_eq!(page.rows.len(), 50);
        median("  search \"deal 4711\"", || db.search("deal 4711").unwrap());
        median("  won and with the word deal, 50 rows", || db.query(&Query { text: Some("deal".into()), ..won.clone() }).unwrap());
    };
    println!("live:");
    measure(&live);
    let view = |db: &Db| {
        let columns = [Column::category("stage"), Column::sorted("title", Order::Ascending), Column::total("amount", TotalMode::Sum)];
        View::of(columns).from(db).build().unwrap().update().unwrap()
    };
    timed("a view by stage", || view(&live));
    let many = [10, 100, 1000];
    for n in many {
        println!("draft with {n} changed documents:");
        let draft = timed("  start", || t.start_draft(None).unwrap());
        let db = draft.open_db("crm").unwrap();
        timed("  first query", || db.query(&Query { limit: Some(1), ..Default::default() }).unwrap());
        timed("  changes", || {
            let by = db.attributed(&agent("bench")).unwrap();
            for (i, id) in ids.iter().step_by(docs / n).take(n).enumerate() {
                let fields = [("stage", json!("won")), ("amount", json!(100 + i)), ("title", json!(format!("Deal {} renamed", 4711 + i)))];
                by.change(&mut by.get(id).unwrap(), &fields).unwrap();
            }
        });
        timed("  query after it", || db.query(&Query { limit: Some(1), ..Default::default() }).unwrap());
        measure(&db);
        timed("  a view by stage", || view(&db));
        let list = timed("  list of changes", || draft.changes(None).unwrap());
        assert_eq!(list[0].docs.len(), n);
        if n == many[2] {
            timed("  commit", || draft.commit(Part::All).unwrap());
        } else {
            timed("  discard", || draft.discard(Part::All).unwrap());
        }
    }
}

const DAY: i64 = 86_400_000;
const YEAR: (i64, i64) = (1_767_225_600_000, 1_797_724_800_000);
/// What happens to a deal, and when. Nothing means that it is deleted.
fn plan(rnd: &mut Dice) -> Vec<(i64, Option<Value>)> {
    const STAGES: [&str; 4] = ["lead", "qualified", "proposal", "negotiation"];
    let owners: Vec<String> = (0..25).map(|i| format!("user{i}")).collect();
    let owners: Vec<&str> = owners.iter().map(String::as_str).collect();
    let mut t = YEAR.0 + (rnd.next() * (YEAR.1 - YEAR.0 - 20 * DAY) as f64) as i64;
    let mut amount = (1000.0 + rnd.next() * 99_000.0).round();
    let owner = rnd.one(&owners);
    let region = rnd.one(&["Nord", "Süd", "West", "Ost", "DACH", "EU"]);
    let title = |rnd: &mut Dice| format!("Deal {}", (rnd.next() * 1e6) as u32);
    let first = json!({ "stage": "lead", "amount": amount, "owner": owner, "region": region, "probability": 10, "title": title(rnd), "type": "deal" });
    let mut all = vec![(t, Some(first))];
    let mut stage = 0;
    loop {
        t += ((1.0 + rnd.next() * 20.0) * DAY as f64) as i64;
        if t > YEAR.1 {
            return all;
        }
        let r = rnd.next();
        let set = if r < 0.15 {
            amount = (amount * (0.8 + rnd.next() * 0.4)).round();
            json!({ "amount": amount })
        } else if r < 0.22 {
            json!({ "owner": rnd.one(&owners) })
        } else if r < 0.3 {
            json!({ "title": title(rnd) })
        } else if stage < 3 && rnd.next() < 0.8 {
            stage += 1;
            json!({ "stage": STAGES[stage], "probability": 10 + stage * 20 })
        } else {
            let won = rnd.next() < 0.45;
            all.push((t, Some(json!({ "stage": if won { "won" } else { "lost" }, "probability": if won { 100 } else { 0 } }))));
            if !won && rnd.next() < 0.05 {
                all.push((t + DAY, None));
            }
            return all;
        };
        all.push((t, Some(set)));
    }
}

// ts: HistoryIndexBench › `${DEALS} deals`
#[test]
#[ignore = "a measurement"]
fn history() {
    let docs = number("BENCH_DOCS", 5000);
    let dir = Dir::new("bench-history");
    let t = open_in(Some(dir.0.clone()));
    t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
    let db = t.open_db("crm").unwrap();
    let rnd = &mut Dice(42);
    let mut entries = 0;
    timed(&format!("a year of {docs} deals"), || {
        for _ in 0..docs {
            let mut id = String::new();
            for (at, set) in plan(rnd) {
                clock::fix(Some(at));
                entries += 1;
                match set {
                    None => db.delete(&id).unwrap(),
                    Some(v) if id.is_empty() => id = db.create_docs(&[new(v)]).unwrap().remove(0).id,
                    Some(v) => {
                        let fields: Vec<(&str, Value)> = v.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
                        db.change(&mut db.get(&id).unwrap(), &fields).unwrap();
                    }
                }
            }
        }
    });
    clock::fix(Some(YEAR.1 + DAY));
    let tracked = ["stage", "amount", "owner", "probability", "region"];
    db.set_history_setup(Some(&HistoryConfig { enabled: true, coalesce_seconds: 0.0, ..HistoryConfig::of(&tracked, TimeBasis::Author) }))
        .unwrap();
    let status = timed("build the index", || db.history_index().unwrap().update().unwrap());
    assert_eq!(status.docs, docs);
    println!("{entries} entries, {} versions", status.versions);
    let june = 1_782_777_600_000_i64;
    let totals = sum_of_amounts().totals;
    let then = median("sum by stage on 30 June", || db.aggregate(&Aggregate { as_of: Some(june.into()), ..sum_of_amounts() }).unwrap());
    let past = timed("the same from documents as they were then", || {
        t.open_db_by("crm", june, TimeBasis::Author).unwrap().aggregate(&sum_of_amounts()).unwrap()
    });
    assert_eq!(then.groups, past.groups);
    for (what, bucket) in [("weeks", "week"), ("months", "month")] {
        let q = json!({ "range": [YEAR.0, YEAR.1], "bucket": bucket, "groupBy": "stage" });
        let q = TrendQuery { totals: totals.clone(), ..TrendQuery::from_json(&q).unwrap() };
        median(&format!("trend by {what} and stage"), || db.trend(&q).unwrap());
    }
    let q = DurationsQuery { field: "stage".into(), range: YEAR, ..Default::default() };
    median("time spent in each stage", || db.durations(&q).unwrap());
    median("from which stage to which", || db.transitions(&q).unwrap());
    median("changes of each author", || db.change_stats(&ChangeStatsQuery::of(YEAR, ChangesBy::Author)).unwrap());
    let q = CompareAt { totals, ..CompareAt::of(june, Some(YEAR.1)).fields(&["stage", "amount"]) };
    median("30 June and the end of the year compared", || db.compare_at(&q).unwrap());
    let one = db.doc_ids(&[]).unwrap().remove(0);
    let q = HistoryQuery::from_json(&json!({ "time": { "all": true }, "docId": one })).unwrap();
    assert!(!median("history of one document", || db.query_history(&q).unwrap()).rows.is_empty());
    clock::fix(None);
}

// ts: DocCacheFlushBench › `${name} ~${mb} MB`
#[test]
#[ignore = "a measurement"]
fn large_documents() {
    let text = &mut Text(1);
    for mb in [1, 4] {
        let lists: [(&str, &str, Vec<Value>); 2] = [
            (
                "chat",
                "read",
                (0..mb * 600)
                    .map(|i| json!({ "from": atomic(format!("user{i}@example.com")), "body": atomic(text.of(5000)), "read": false }))
                    .collect(),
            ),
            (
                "grid",
                "c",
                (0..mb * 16_000)
                    .map(|r| json!({ "a": r, "b": atomic(format!("Item {r}")), "c": r as f64 * 1.5, "d": atomic(text.of(150)), "e": true }))
                    .collect(),
            ),
        ];
        for (name, field, rows) in lists {
            let dir = Dir::new("bench-documents");
            let open = || open_in(Some(dir.0.clone()));
            let t = open();
            t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
            let db = t.open_db("bench").unwrap();
            println!("{name}, {mb} MB, {} rows:", rows.len());
            let n = rows.len();
            let mut doc = timed("  create", || db.create_docs(&[new(json!({ "rows": rows }))]).unwrap().remove(0));
            t.save_caches().unwrap();
            let before = size_of(&dir.0);
            let (mut change, mut save) = (0.0, 0.0);
            for i in 0..20 {
                let from = Instant::now();
                db.edit(&mut doc, |d| d.set(path!["rows", i * 7919 % n, field], json!(i))).unwrap();
                change += ms(from) / 20.0;
                let from = Instant::now();
                t.save_caches().unwrap();
                save += ms(from) / 20.0;
            }
            println!("  each of 20 changes {change:.1} ms, save the caches {save:.1} ms, {:.2} MB more on disk", size_of(&dir.0) - before);
            let heads = doc.heads();
            drop(db);
            drop(t);
            let t = open();
            let mut again = timed("  read after opening again", || t.open_db("bench").unwrap().get(&doc.id).unwrap());
            assert_eq!(again.heads(), heads);
        }
    }
}
