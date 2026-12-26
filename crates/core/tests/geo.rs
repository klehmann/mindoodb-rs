//! Queries for places. What they should find comes from a plain loop over all of them
//! (`GeoSearch.test.ts`).
mod common;
#[path = "common/readers.rs"]
mod readers;
use common::*;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::expr::v;
use mindoodb_core::fulltext::{Near, TextConfig};
use mindoodb_core::query::{query_across, Geo, GeoBox, Include, Point, Query, QueryOptions, SortBy, SortKey, Source};
use mindoodb_core::summary::{SummaryConfig, UpdateOptions};
use mindoodb_core::Tenant;
use readers::values;
use serde_json::json;

const BERLIN: Point = Point { lat: 52.52, lng: 13.405 };
const FIJI: Point = Point { lat: -16.5, lng: 180.0 };
const COUNT: usize = 400;

struct Random(u32);
impl Random {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        f64::from(self.0) / 4_294_967_296.0
    }
}
/// Around Berlin, around the 180th meridian, and all over the world.
fn places() -> Vec<Point> {
    let mut r = Random(3);
    let one = |i: usize| {
        let (a, b) = (r.next(), r.next());
        match i % 4 {
            3 => Point { lat: a * 180.0 - 90.0, lng: b * 360.0 - 180.0 },
            2 => Point { lat: a - 17.0, lng: (359.0 + b * 2.0) % 360.0 - 180.0 },
            _ => Point { lat: 52.5 + (a - 0.5) / 5.0, lng: 13.4 + (b - 0.5) / 3.0 },
        }
    };
    (0..COUNT).map(one).collect()
}
fn id(i: usize) -> String {
    format!("{}_{i:04}", if i.is_multiple_of(3) { "a" } else { "b" })
}
fn expected(center: Point, radius: f64, allowed: impl Fn(usize) -> bool) -> Vec<String> {
    let mut all: Vec<(f64, usize)> = places().iter().map(|p| center.distance(*p)).zip(0..).collect();
    all.retain(|(far, i)| *far <= radius && allowed(*i));
    all.sort_by(|a, b| a.0.total_cmp(&b.0));
    all.into_iter().map(|(_, i)| id(i)).collect()
}
fn seeded<'t>(t: &'t Tenant, name: &str, indexed: bool, some: std::ops::Range<usize>) -> Db<'t> {
    let db = t.open_db(name).unwrap();
    let indexes = if indexed { json!([["lat", "lng"]]) } else { json!([]) };
    db.set_summary_setup(Some(&SummaryConfig::from_json(&json!({ "include": ["place.lat", "place.lng"], "indexes": indexes })).unwrap()))
        .unwrap();
    let kind = |i: usize| if i.is_multiple_of(5) { "tree" } else { "bench" };
    let docs: Vec<(String, _)> = places()
        .iter()
        .enumerate()
        .skip(some.start)
        .take(some.len())
        .map(|(i, p)| {
            let doc = json!({ "kind": kind(i), "lat": p.lat, "lng": p.lng, "place": { "lat": p.lat, "lng": p.lng } });
            (id(i), doc)
        })
        .collect();
    let mut new: Vec<NewDoc> =
        docs.iter().map(|(id, v)| NewDoc { id: Some(id), values: values(v.clone()), ..Default::default() }).collect();
    for no_place in
        [json!({ "kind": "tree" }), json!({ "kind": "tree", "lat": "52.5", "lng": "13.4" }), json!({ "kind": "tree", "lat": 91, "lng": 0 })]
    {
        new.push(NewDoc { values: values(no_place), ..Default::default() });
    }
    db.create_docs(&new).unwrap();
    db
}
fn around(p: Point) -> Geo {
    Geo::around(p.lat, p.lng)
}
fn ids(db: &Db, q: Query) -> Vec<String> {
    db.query(&q).unwrap().rows.into_iter().map(|r| r.doc_id).collect()
}

// ts: GeoSearch › knows how far places are from each other
// ts: GeoSearch › takes boxes across the 180th meridian in both ways to write them
#[test]
fn distances_and_boxes() {
    let paris = Point { lat: 48.856613, lng: 2.352222 };
    let at = |lat, lng| Point { lat, lng };
    let degree = 111_195.0;
    assert!((at(52.520008, 13.404954).distance(paris) - 877_464.0).abs() < 500.0 && BERLIN.distance(BERLIN) == 0.0);
    assert!(
        (at(0.0, 179.5).distance(at(0.0, -179.5)) - degree).abs() < 5.0 && (at(89.5, 0.0).distance(at(89.5, 180.0)) - degree).abs() < 5.0
    );
    for (west, east) in [(170.0, -170.0), (170.0, 190.0), (-190.0, -170.0)] {
        let b = GeoBox { south: -20.0, north: 0.0, west, east };
        assert!([170.0, 175.0, 180.0, -180.0, -175.0, -170.0].iter().all(|l| b.contains(at(-10.0, *l))));
        assert!([169.9, -169.9, 0.0].iter().all(|l| !b.contains(at(-10.0, *l))) && !b.contains(at(0.1, 175.0)));
    }
    let all = GeoBox { south: -90.0, north: 90.0, west: -180.0, east: 180.0 };
    assert!([-180.0, 0.0, 180.0].iter().all(|l| all.contains(at(90.0, *l))));
    assert!(GeoBox { south: BERLIN.lat, north: BERLIN.lat, west: BERLIN.lng, east: BERLIN.lng }.contains(BERLIN));
}

// ts: GeoSearch › finds what is in a circle, the nearest first
// ts: GeoSearch › combines with filters, id prefixes, boxes, other fields and a full scan
#[test]
fn finds_places() {
    for indexed in [true, false] {
        let t = tenant();
        let db = seeded(&t, "sites", indexed, 0..COUNT);
        let near = db.query(&Query::default().geo(around(BERLIN).radius(5000.0))).unwrap();
        assert!(near.rows.len() > 20 && near.total == near.rows.len());
        assert_eq!(near.rows.iter().map(|r| r.doc_id.clone()).collect::<Vec<_>>(), expected(BERLIN, 5000.0, |_| true));
        assert!(near.rows.windows(2).all(|w| w[0].distance <= w[1].distance) && near.rows[0].distance.unwrap() > 0.0);
        let pole = Point { lat: 89.0, lng: 10.0 };
        for (center, radius, least) in [(FIJI, 60_000.0, 20), (pole, 3e6, 3), (BERLIN, 1e9, COUNT)] {
            let want = expected(center, radius, |_| true);
            assert!(want.len() >= least);
            assert_eq!(ids(&db, Query::default().geo(around(center).radius(radius))), want);
        }
        // Without a radius, in pages.
        let all = expected(BERLIN, f64::INFINITY, |_| true);
        let page = |after| db.query(&Query { after, ..Query::default().geo(around(BERLIN)).limit(20) }).unwrap();
        let first = page(None);
        let second = page(first.next_cursor.clone());
        let both: Vec<String> = first.rows.into_iter().chain(second.rows).map(|r| r.doc_id).collect();
        assert!(both == all[..40] && first.total == COUNT);
        let far = Query::default().geo(around(BERLIN)).sorted([SortKey { by: SortBy::Distance, descending: true }]).limit(1);
        assert_eq!(ids(&db, far), all[COUNT - 1..]);

        // With other conditions.
        let eight = || Query::default().geo(around(BERLIN).radius(8000.0));
        let tree = v::eq(v::field("kind"), "tree");
        let trees = expected(BERLIN, 8000.0, |i| i % 5 == 0);
        assert_eq!(ids(&db, Query { filter: Some(tree.clone().into()), ..eight() }), trees);
        assert_eq!(ids(&db, Query { id_prefixes: vec!["a".into()], ..eight() }), expected(BERLIN, 8000.0, |i| i % 3 == 0));
        let nested = around(BERLIN).radius(8000.0).fields("place.lat", "place.lng");
        assert_eq!(ids(&db, Query::default().geo(nested)), expected(BERLIN, 8000.0, |_| true));
        let north = GeoBox { south: 52.52, north: 53.0, west: 13.0, east: 14.0 };
        let in_both = Geo { within: Some(north), ..around(BERLIN).radius(8000.0) };
        assert_eq!(ids(&db, Query::default().geo(in_both)), expected(BERLIN, 8000.0, |i| places()[i].lat >= 52.52));
        let scan = QueryOptions { full_scan: true, ..Default::default() };
        let scanned = db.query_with(&Query { filter: Some(tree.into()), ..eight() }, &scan).unwrap();
        assert!(scanned.rows.iter().map(|r| &r.doc_id).eq(&trees) && scanned.rows[0].distance.is_some());

        // Across the 180th meridian.
        let b = GeoBox { south: -17.0, north: -16.0, west: 179.5, east: -179.5 };
        let found = db.query(&Query::default().geo(Geo::within(b)).sorted([SortKey::up("lat")]).fields(&["lat"])).unwrap();
        let mut want: Vec<(f64, String)> = places()
            .iter()
            .enumerate()
            .filter(|(_, p)| (-17.0..=-16.0).contains(&p.lat) && p.lng.abs() >= 179.5)
            .map(|(i, p)| (p.lat, id(i)))
            .collect();
        want.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!(want.len() > 20 && found.rows.iter().map(|r| &r.doc_id).eq(want.iter().map(|w| &w.1)));
        assert!(found.rows[0].distance.is_none() && found.rows[0].fields.len() == 1);
    }
}

// ts: GeoSearch › works with words, vectors, drafts and across databases
#[test]
fn places_with_words_vectors_drafts_and_databases() {
    let t = tenant();
    let db = seeded(&t, "sites", true, 0..200);
    db.set_text_setup(Some(&TextConfig { enabled: true, ..TextConfig::default() }.vectors(&["look"]))).unwrap();
    let eight = || Query::default().geo(around(BERLIN).radius(8000.0));
    let here = expected(BERLIN, 8000.0, |i| i < 200);
    let trees = Query { sort_by: vec![SortKey { by: SortBy::Distance, descending: false }], ..eight().text("tree") };
    assert_eq!(ids(&db, trees), expected(BERLIN, 8000.0, |i| i < 200 && i % 5 == 0));
    let far = expected(BERLIN, f64::INFINITY, |i| i < 200).pop().unwrap();
    for doc in [&far, &here[3]] {
        db.change(&mut db.get(doc).unwrap(), &[("look", json!([1, 2, 3]))]).unwrap();
    }
    let alike = db.query(&eight().near(Near::to("look", &[1.0, 2.0, 3.0]).limit(1))).unwrap();
    assert!(
        alike.rows.len() == 1 && alike.rows[0].doc_id == here[3] && alike.rows[0].nearness.is_some() && alike.rows[0].distance.is_some()
    );

    let draft = t.create_draft(Some("Moved")).unwrap();
    let mine = draft.open_db("sites").unwrap();
    mine.change(&mut mine.get(&far).unwrap(), &[("lat", json!(BERLIN.lat)), ("lng", json!(BERLIN.lng))]).unwrap();
    assert!(ids(&mine, eight())[0] == far && ids(&mine, eight())[1..] == here && ids(&db, eight()) == here);

    let more = seeded(&t, "more", false, 200..COUNT);
    let sources = [Source::from(&db), Source::from(&more)];
    let first = query_across(&sources, &eight().limit(15), &UpdateOptions::default()).unwrap();
    let rest = query_across(&sources, &Query { after: first.next_cursor.clone(), ..eight() }, &UpdateOptions::default()).unwrap();
    let all: Vec<String> = first.rows.into_iter().chain(rest.rows).map(|r| r.doc_id).collect();
    assert_eq!(all, expected(BERLIN, 8000.0, |_| true));
}

// ts: GeoSearch › leaves out what is no place, and refuses clauses without sense
#[test]
fn refuses_places_without_sense() {
    let t = tenant();
    let db = seeded(&t, "sites", true, 0..4);
    let refused = |v: serde_json::Value| why(Query::from_json(&v, &|_| unreachable!()).and_then(|q| db.query(&q)));
    let b = json!({ "south": 0, "north": 1, "west": 0, "east": 1 });
    for (geo, why) in [
        (json!({}), "needs a point"),
        (json!({ "around": { "lat": 91, "lng": 0 } }), "-90 to 90"),
        (json!({ "around": { "lat": 1 } }), "lng"),
        (json!({ "around": { "lat": 1, "lng": 1, "radius": -1 } }), "radius"),
        (json!({ "around": { "lat": 1, "lng": 1, "miles": 1 } }), "miles"),
        (json!({ "within": { "south": 1, "north": 0, "west": 0, "east": 1 } }), "south"),
        (json!({ "fields": { "lat": "other.lat", "lng": "lng" }, "within": b }), "not covered"),
    ] {
        let said = refused(json!({ "geo": geo }));
        assert!(said.contains(why), "{said}");
    }
    let by_distance = json!([{ "special": "distance" }]);
    assert!(refused(json!({ "sortBy": by_distance })).contains("geo clause"));
    assert!(refused(json!({ "geo": { "within": b }, "sortBy": by_distance })).contains("around"));
    assert!(refused(json!({ "sortBy": [{ "special": "nearness" }] })).contains("near clause"));
    let include = Include {
        sort_by: vec![SortKey { by: SortBy::Distance, descending: false }],
        ..Include::many("v.eq(v.field(\"kind\"), v.parent(\"kind\"))")
    };
    assert!(why(db.query(&Query::default().with("others", include))).contains("geo clause"));
}
