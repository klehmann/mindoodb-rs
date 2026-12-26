//! Queries for the nearest vectors. What they should find comes from comparing all of them.
//! Ported from VectorSearch; the index itself is tested next to its code.
mod common;
#[path = "common/readers.rs"]
mod readers;
use common::*;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::expr::v;
use mindoodb_core::fulltext::{Near, TextConfig};
use mindoodb_core::query::{query_across, Query, QueryOptions, Require, SortBy, SortKey, Source};
use mindoodb_core::summary::UpdateOptions;
use mindoodb_core::{value, Tenant};
use readers::values;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::LazyLock;

const COUNT: usize = 120;
const SIZE: usize = 48;

/// Around a few centers, as embeddings are around topics.
static ALL: LazyLock<Vec<Vec<f32>>> = LazyLock::new(|| {
    let mut n = 77_172_645_463_325_253u64;
    let mut number = move || {
        n ^= n << 13;
        n ^= n >> 7;
        n ^= n << 17;
        (n >> 40) as f32 / (1u64 << 24) as f32 - 0.5
    };
    let centers: Vec<Vec<f32>> = (0..12).map(|_| (0..SIZE).map(|_| number()).collect()).collect();
    (0..COUNT + 10).map(|i| centers[i % 12].iter().map(|x| x + number() * 0.9).collect()).collect()
});
fn wanted() -> &'static [f32] {
    &ALL[COUNT + 1]
}
fn cosine(a: &[f32], b: &[f32]) -> f64 {
    let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| f64::from(*x) * f64::from(*y)).sum::<f64>();
    dot(a, b) / (dot(a, a) * dot(b, b)).sqrt()
}
fn id(i: usize) -> String {
    format!("{}_{i:04}", if i.is_multiple_of(2) { "a" } else { "b" })
}
fn exact(some: impl Iterator<Item = usize>, limit: usize) -> Vec<String> {
    let mut all: Vec<(f64, usize)> = some.map(|i| (cosine(&ALL[i], wanted()), i)).collect();
    all.sort_by(|a, b| b.0.total_cmp(&a.0));
    all.into_iter().take(limit).map(|(_, i)| id(i)).collect()
}
fn expected(allowed: impl Fn(usize) -> bool) -> Vec<String> {
    exact((0..COUNT).filter(|i| allowed(*i)), 8)
}
fn encoded(v: &[f32]) -> Value {
    value::bytes(&v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>())
}
fn near() -> Query<'static> {
    Query::default().near(Near::to("meaning", wanted()).limit(8))
}
fn ids(db: &Db, q: Query) -> Vec<String> {
    db.query(&q).unwrap().rows.into_iter().map(|r| r.doc_id).collect()
}
fn set(db: &Db, id: &str, v: Value) {
    db.change(&mut db.get(id).unwrap(), &[("meaning", v)]).unwrap();
}
fn seeded<'t>(t: &'t Tenant, name: &str, some: std::ops::Range<usize>) -> Db<'t> {
    let db = t.open_db(name).unwrap();
    db.set_text_setup(Some(&TextConfig { include: vec!["title".into()], ..TextConfig::on() }.vectors(&["meaning"]))).unwrap();
    let docs: Vec<(String, Value)> = some
        .map(|i| {
            let meaning = if i % 5 == 0 { json!(ALL[i]) } else { encoded(&ALL[i]) };
            let title = if i % 3 == 0 { "sea report" } else { "mountain" };
            (id(i), json!({ "title": title, "year": 2000 + i % 20, "meaning": meaning }))
        })
        .collect();
    let new: Vec<NewDoc> = docs.iter().map(|(id, v)| NewDoc { id: Some(id), values: values(v.clone()), ..Default::default() }).collect();
    db.create_docs(&new).unwrap();
    db
}

// ts: VectorSearch › only takes what is a vector
#[test]
fn what_is_a_vector() {
    let t = tenant();
    let db = t.open_db("odd").unwrap();
    db.set_text_setup(Some(&TextConfig::default().vectors(&["a.b"]))).unwrap();
    let is = |v: Value| {
        let mut doc = db.create(None, &[("a", json!({ "b": v }))]).unwrap();
        let known = [&[1f32, 1.0][..], &[1.0], &[1.0, 1.0, 1.0]]
            .iter()
            .any(|w| ids(&db, Query::default().near(Near::to("a.b", w))).contains(&doc.id));
        db.change(&mut doc, &[("a", Value::Null)]).unwrap();
        known
    };
    for v in [json!([1, 2]), json!([0.5]), encoded(&[3.0, 4.0, 5.0])] {
        assert!(is(v.clone()), "{v}");
    }
    let five = value::bytes(&[1; 5]);
    let long = json!(vec![1; 8193]);
    for v in
        [Value::Null, json!("text"), json!(5), json!([]), json!([0, 0]), json!([1, "2"]), json!([1, null]), five, value::bytes(&[]), long]
    {
        assert!(!is(v.clone()), "{v}");
    }
}

// ts: VectorSearch › finds the nearest, together with filters, words, id prefixes and pages
#[test]
fn with_everything_else() {
    let t = tenant();
    let db = seeded(&t, "films", 0..COUNT);
    let plain = db.query(&near().fields(&["title"])).unwrap();
    let found: Vec<String> = plain.rows.iter().map(|r| r.doc_id.clone()).collect();
    assert_eq!((&found, plain.total), (&expected(|_| true), 8));
    let first: usize = found[0][2..].parse().unwrap();
    assert!((plain.rows[0].nearness.unwrap() - cosine(&ALL[first], wanted())).abs() < 0.01);
    assert_eq!(plain.rows[0].fields.keys().collect::<Vec<_>>(), ["title"]);
    // Without a limit there are 100.
    assert_eq!(db.query(&Query::default().near(Near::to("meaning", wanted()))).unwrap().total, 100);

    let late = || Some(v::gt(v::field("year"), 2010).into());
    assert_eq!(ids(&db, Query { filter: late(), ..near() }), expected(|i| i % 20 > 10));
    let part = Some(v::contains(v::field("title"), "ounta").into());
    assert_eq!(ids(&db, Query { filter: part, ..near() }), expected(|i| i % 3 != 0));
    assert_eq!(ids(&db, Query { id_prefixes: vec!["a".into()], ..near() }), expected(|i| i % 2 == 0));
    let words = Query { filter: late(), id_prefixes: vec!["b".into()], ..near().text("report") };
    let words = db.query(&words).unwrap().rows;
    assert!(words.iter().map(|r| r.doc_id.clone()).eq(expected(|i| i % 3 == 0 && i % 20 > 10 && i % 2 == 1)));
    assert!(words.iter().all(|r| r.text_score.unwrap() > 0.0 && r.nearness.unwrap() > -1.0));
    assert_eq!(db.query(&near().text("nowhere")).unwrap().total, 0);

    // Pages go through the documents that were found, in any order.
    let first = db.query(&near().limit(5)).unwrap();
    assert_eq!((first.rows.len(), first.total), (5, 8));
    let second = ids(&db, Query { after: first.next_cursor.clone(), ..near().limit(5) });
    assert_eq!(first.rows.into_iter().map(|r| r.doc_id).chain(second).collect::<Vec<_>>(), expected(|_| true));
    let by_year = db.query(&near().sorted([SortKey::up("year")])).unwrap().rows;
    let (mut some, mut all): (Vec<String>, _) = (by_year.iter().map(|r| r.doc_id.clone()).collect(), expected(|_| true));
    some.sort();
    all.sort();
    assert_eq!(some, all);
    assert!(by_year.iter().map(|r| r.fields["year"].as_i64()).is_sorted());
    let rest = mindoodb_core::query::Related {
        filter: Some(v::eq(v::field("year"), v::parent("year")).into()),
        require: Some(Require::None),
        ..Default::default()
    };
    assert_eq!(db.query(&Query { related: BTreeMap::from([("rest".to_string(), rest)]), ..near() }).unwrap().total, 0);
}

// ts: VectorSearch › follows changes, deletions and a restart
#[test]
fn changes_and_a_restart() {
    let dir = Dir::new("vectors-restart");
    let open = || open_in(Some(dir.0.clone()));
    let far = exact(0..COUNT, COUNT).pop().unwrap();
    let (now, fourth);
    {
        let t = open();
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let db = seeded(&t, "films", 0..COUNT);
        let first = ids(&db, near());
        let away: Vec<f32> = wanted().iter().map(|x| -x).collect();
        set(&db, &first[0], encoded(&away));
        db.delete(&first[1]).unwrap();
        set(&db, &far, json!(wanted()));
        // Without a vector, and with one of another size.
        let rest = expected(|i| !first[..2].contains(&id(i)) && id(i) != far);
        db.edit(&mut db.get(&rest[0]).unwrap(), |d| d.remove("meaning")).unwrap();
        set(&db, &rest[1], json!([1, 2, 3]));
        let gone = [&first[0], &first[1], &far, &rest[0], &rest[1]];
        let others = expected(|i| !gone.contains(&&id(i)));
        now = std::iter::once(far.clone()).chain(others.into_iter().take(7)).collect::<Vec<_>>();
        fourth = rest[1].clone();
        assert_eq!(ids(&db, near()), now);
        assert_eq!(ids(&db, Query::default().near(Near::to("meaning", &[1.0, 2.0, 3.0]))), [fourth.as_str()]);
        t.save_caches().unwrap();
    }
    let t = open();
    let db = t.open_db("films").unwrap();
    let before = db.store().payloads_read();
    assert_eq!(ids(&db, near()), now);
    assert_eq!(db.store().payloads_read(), before, "nothing was read again");
    // Without the field in the setup its vectors are gone.
    db.set_text_setup(Some(&TextConfig::on())).unwrap();
    assert!(why(db.query(&near())).contains("vector"));
}

// ts: VectorSearch › needs no words, and says what is missing
#[test]
fn without_words() {
    let t = tenant();
    let db = t.open_db("plain").unwrap();
    for i in 0..20 {
        db.create(Some(&id(i)), &[("title", json!("sea")), ("meaning", encoded(&ALL[i]))]).unwrap();
    }
    let refused = |q: Query| why(db.query(&q));
    assert!(refused(near()).contains("vector"));
    let setup = TextConfig::default().vectors(&["meaning"]);
    db.set_text_setup(Some(&setup)).unwrap();
    assert_eq!(db.text_setup().unwrap(), Some(setup));
    assert_eq!(ids(&db, near()), expected(|i| i < 20));
    assert!(refused(Query::default().text("sea")).contains("not enabled"));
    assert!(refused(Query::default().near(Near::to("title", wanted()))).contains("title"));
    let empty = json!({ "near": { "field": "meaning", "vector": [] } });
    assert!(why(Query::from_json(&empty, &|_| unreachable!())).contains("numbers"));
    let scan = QueryOptions { full_scan: true, ..Default::default() };
    assert!(why(db.query_with(&near(), &scan)).contains("near vectors"));
    let by_nearness = SortKey { by: SortBy::Nearness, descending: true };
    assert!(refused(Query::default().sorted([by_nearness])).contains("near clause"));
}

// ts: VectorSearch › works in a draft and across databases
#[test]
fn drafts_and_databases() {
    let t = tenant();
    let db = seeded(&t, "films", 0..COUNT);
    let best = ids(&db, near()).remove(0);
    let draft = t.create_draft(Some("New vectors")).unwrap();
    let mine = draft.open_db("films").unwrap();
    let away: Vec<f32> = wanted().iter().map(|x| -x).collect();
    set(&mine, &best, encoded(&away));
    mine.create(Some("a_new"), &[]).unwrap();
    set(&mine, "a_new", encoded(wanted()));
    let others = expected(|i| id(i) != best);
    assert_eq!(ids(&mine, near()), [&["a_new".to_string()], &others[..7]].concat());
    let with_year = Some(v::gt(v::field("year"), 0).into());
    assert_eq!(ids(&mine, Query { filter: with_year, ..near() }), others);
    assert_eq!(ids(&db, near()), expected(|_| true));

    let more = seeded(&t, "more", COUNT..COUNT + 10);
    let found = query_across(&[Source::from(&db), Source::from(&more)], &near().limit(5), &UpdateOptions::default()).unwrap();
    assert_eq!(found.rows.iter().map(|r| r.doc_id.clone()).collect::<Vec<_>>(), exact(0..COUNT + 10, 5));
    assert_eq!((found.total, found.rows[0].origin.clone()), (8, Some(more.origin())));
    // Behind the eighth there is nothing.
    let sources = [Source::from(&db), Source::from(&more)];
    let rest = Query { after: found.next_cursor, ..near().limit(5) };
    let rest = query_across(&sources, &rest, &UpdateOptions::default()).unwrap();
    assert_eq!(rest.rows.iter().map(|r| r.doc_id.clone()).collect::<Vec<_>>(), exact(0..COUNT + 10, 8)[5..]);
    assert_eq!((rest.total, rest.next_cursor), (8, None));
}
