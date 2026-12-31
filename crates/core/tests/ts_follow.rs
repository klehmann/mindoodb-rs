//! Following a database whose store or caches are not what they were. Counterpart of the
//! TypeScript suites ChangefeedIndex, ChangeFeedEpoch, ChunkedPullIngest and of what
//! Materialization says about the feed.
mod common;
use common::*;
use mindoodb_core::cache::DocCacheConfig;
use mindoodb_core::db::Db;
use mindoodb_core::lock::Mutex;
use mindoodb_core::query::Query;
use mindoodb_core::summary::UpdateOptions;
use mindoodb_core::tenant::Kind;
use mindoodb_core::transfer::{Options, Phase, Progress};
use mindoodb_core::view::{Column, Order, View};
use mindoodb_core::Tenant;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

/// The changed documents and the place of each.
fn feed(db: &Db, after: i64) -> Vec<(String, i64)> {
    db.changes_since(after).unwrap().map(|c| c.unwrap()).map(|c| (c.doc_id, c.cursor)).collect()
}
fn ids(feed: &[(String, i64)]) -> Vec<&str> {
    feed.iter().map(|(id, _)| id.as_str()).collect()
}
fn named(db: &Db, prefix: &str, n: usize, edits: usize) -> Vec<String> {
    let one = |i| {
        let mut d = db.create(None, &[("name", json!(format!("{prefix}{i}"))), ("amount", json!(i))]).unwrap();
        (0..edits).for_each(|e| db.change(&mut d, &[("edit", json!(e))]).unwrap());
        d.id
    };
    (0..n).map(one).collect()
}
fn edit(db: &Db, id: &str) {
    db.change(&mut db.get(id).unwrap(), &[("again", json!(mindoodb_core::ids::uuid_v4()))]).unwrap();
}

// ---- the order of changes

// ts: ChangefeedIndex › keeps (changeSeq, docId) order and moves updated entries to the end
// ts: ChangefeedIndex › continues after a cursor position, also one of a superseded entry
#[test]
fn what_changed_goes_to_the_end() {
    let t = tenant();
    let db = t.open_db("feed").unwrap();
    let docs = named(&db, "d", 5, 0);
    let first = feed(&db, 0);
    assert_eq!(ids(&first), docs);
    assert!(first.windows(2).all(|w| w[0].1 < w[1].1));
    let (second, third) = (first[1].1, first[2].1);
    assert_eq!(ids(&feed(&db, second)), docs[2..]);
    edit(&db, &docs[2]);
    let moved = [&docs[3], &docs[4], &docs[2]];
    // The place of the third is not in use any more. It still says where to go on.
    assert_eq!((ids(&feed(&db, second)), ids(&feed(&db, third))), (moved.map(String::as_str).to_vec(), moved.map(String::as_str).to_vec()));
    assert_eq!((db.changes_since(second).unwrap().len(), db.changes_since(0).unwrap().len()), (3, 5));
}

// ts: ChangefeedIndex › gives a reader the index as it was when it started
// ts: ChangefeedIndex › compacts superseded slots and readers survive it
// ts: ChangefeedIndex › forks a reader that walks ahead independently
#[test]
fn while_others_write() {
    let t = tenant();
    let db = t.open_db("feed").unwrap();
    let docs = named(&db, "d", 20, 0);
    let (mut reader, mut ahead) = (db.changes_since(0).unwrap(), db.changes_since(0).unwrap());
    let next = |r: &mut mindoodb_core::feed::Changes| r.next().map(|c| c.unwrap().doc_id);
    assert_eq!(next(&mut reader).as_ref(), Some(&docs[0]));
    (0..5).for_each(|_| docs[..4].iter().for_each(|id| edit(&db, id)));
    let new = named(&db, "new", 1, 0);
    assert_eq!((next(&mut ahead).as_ref(), next(&mut ahead).as_ref()), (Some(&docs[0]), Some(&docs[1])));
    let rest: Vec<String> = std::iter::from_fn(|| next(&mut reader)).collect();
    assert_eq!(rest, docs[1..]);
    let now = feed(&db, 0);
    assert_eq!(ids(&now), docs[4..].iter().chain(&docs[..4]).chain(&new).map(String::as_str).collect::<Vec<_>>());
}

// ts: Materialization › two fresh DB instances on the same store produce identical iterateChangesSince sequence
// ts: Materialization › restart produces identical changefeed and cursor resume works within each session
// ts: Materialization › cursor resume produces no gaps and no duplicates after incremental adds
#[test]
fn the_same_after_a_restart() {
    let dir = Dir::new("feed");
    let before = {
        let t = open(&dir.0);
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let db = t.open_db("feed").unwrap();
        named(&db, "d", 20, 1);
        feed(&db, 0)
    };
    let t = open(&dir.0);
    let db = t.open_db("feed").unwrap();
    assert_eq!(feed(&db, 0), before);
    let more = named(&db, "more", 5, 1);
    let all = feed(&db, 0);
    let (some, at) = (&all[..12], all[11].1);
    let rest = feed(&db, at);
    assert_eq!([some, &rest].concat(), all);
    assert_eq!(ids(&feed(&db, before[19].1)), more);
}

// ts: Materialization › metadata without a create or snapshot entry is not retained
// ts: Materialization › attachment-only entries do not create spurious document index entries
// ts: Materialization › document with both doc_change and attachment_chunk entries materializes correctly
#[test]
fn entries_that_make_no_document() {
    let t = tenant();
    let db = t.open_db("feed").unwrap();
    let docs = named(&db, "d", 1, 0);
    let chunk = |doc: &str| {
        let mut e = db.store().doc_entries(&docs[0]).unwrap().remove(0);
        (e.meta.id, e.meta.doc_id) = (format!("{doc}_a_file1_chunk1"), doc.into());
        (e.meta.entry_type, e.meta.dependency_ids) = ("attachment_chunk".into(), vec![]);
        e
    };
    let mut lonely = db.store().doc_entries(&docs[0]).unwrap().remove(0);
    (lonely.meta.id, lonely.meta.doc_id) = ("change_d_x_y".into(), "change".into());
    (lonely.meta.entry_type, lonely.meta.dependency_ids) = ("doc_change".into(), vec!["never_came".into()]);
    let odd = [chunk("phantom"), chunk(&docs[0]), lonely];
    db.store().put(&odd).unwrap();
    assert_eq!(db.doc_ids(&[]).unwrap(), docs);
    assert_eq!(ids(&feed(&db, 0)), docs);
    assert_eq!(db.get(&docs[0]).unwrap().get("name").unwrap(), Some(json!("d0")));
    assert!(db.store().plan(&docs[0]).unwrap().apply.iter().all(|id| !id.contains("_a_")));
}

// ---- without reading more than needed

/// How many contents `f` reads.
fn payloads(db: &Db, f: impl FnOnce()) -> u64 {
    let before = db.store().payloads_read();
    f();
    db.store().payloads_read() - before
}

// ts: Materialization › cold syncStoreChanges does not issue per-doc scanEntriesSince
// ts: Materialization › materialization after a cold sync reuses the scanned metadata
// ts: Materialization › changefeed iteration fetches entries in batches, not per document
// ts: Materialization › a warm open uses one bulk metadata scan, not one per document
// ts: Materialization › every pass from the start can warm up again, not only the first
// ts: Materialization › incremental sync of an uncached doc still uses a doc-scoped scan
#[test]
fn each_content_is_read_once() {
    let t = tenant();
    let db = t.open_db("scan").unwrap();
    let docs = named(&db, "d", 20, 1);
    t.set_doc_cache(DocCacheConfig { max_docs: 0, is_stored: false, ..Default::default() });
    // Listing them needs no content at all, in every pass.
    for _ in 0..2 {
        assert_eq!(payloads(&db, || assert_eq!(feed(&db, 0).len(), 20)), 0);
    }
    assert_eq!(payloads(&db, || assert_eq!(db.doc_ids(&[]).unwrap().len(), 20)), 0);
    assert_eq!(payloads(&db, || docs.iter().for_each(|id| _ = db.get(id).unwrap())), 40);
    let summary = db.summary().unwrap();
    assert_eq!(payloads(&db, || summary.update().unwrap()), 40);
    // Afterwards only what is new.
    edit(&db, &docs[3]);
    assert!(payloads(&db, || summary.update().unwrap()) <= 3);
    assert_eq!(payloads(&db, || summary.update().unwrap()), 0);
}

// ts: Materialization › iteration past the prefetch window refills per window, not per document
#[test]
fn each_content_is_read_once_with_a_small_cache() {
    let t = tenant();
    let db = t.open_db("scan").unwrap();
    named(&db, "d", 80, 1);
    t.set_doc_cache(DocCacheConfig { max_docs: 48, is_stored: false, ..Default::default() });
    let all = || {
        let changed: Vec<_> = db.changes_since(0).unwrap().map(Result::unwrap).collect();
        changed.iter().for_each(|c| _ = db.get(&c.doc_id).unwrap());
        assert_eq!(changed.len(), 80);
    };
    assert_eq!(payloads(&db, all), 160);
}

// ts: Materialization › overlapping calls collapse into one run plus one follow-up
// ts: SingleFlight › runs one task at a time and gives all mid-run callers one shared follow-up
#[test]
fn several_at_the_same_time() {
    let t = tenant();
    let db = t.open_db("scan").unwrap();
    named(&db, "d", 20, 1);
    t.set_doc_cache(DocCacheConfig { max_docs: 0, is_stored: false, ..Default::default() });
    let summary = db.summary().unwrap();
    let read = payloads(&db, || {
        std::thread::scope(|s| (0..6).for_each(|_| _ = s.spawn(|| summary.update().unwrap())));
    });
    assert_eq!((read, summary.len().unwrap()), (40, 20));
}

// ts: Materialization › history and body stay complete after a metadata warm-up
#[test]
fn history_after_a_pass() {
    let t = tenant();
    let db = t.open_db("scan").unwrap();
    let docs = named(&db, "d", 6, 3);
    assert_eq!(feed(&db, 0).len(), 6);
    for (i, id) in docs.iter().enumerate() {
        assert_eq!(db.history(id).unwrap().count(), 4);
        let d = db.get(id).unwrap();
        assert_eq!((d.get("name").unwrap(), d.get("edit").unwrap()), (Some(json!(format!("d{i}"))), Some(json!(2))));
    }
}

// ---- while a pull is running

// ts: ChunkedPullIngest › emits one ingest event per transferred page and advances the index during the pull
// ts: ChunkedPullIngest › lets an activated summary fill up while the pull is still transferring
// ts: ChunkedPullIngest › converges when a document's entries are split across pages
#[test]
fn page_by_page() {
    let a = tenant();
    let b = second_device(&a);
    let (db, other) = (a.open_db("crm").unwrap(), b.open_db("crm").unwrap());
    let docs = named(&db, "d", 12, 1);
    db.change(&mut db.get(&docs[0]).unwrap(), &[("name", json!("renamed")), ("amount", json!(999))]).unwrap();
    let summary = other.summary().unwrap();
    let sizes = Mutex::new(vec![]);
    let after_page = || {
        summary.update()?;
        sizes.lock().unwrap().push((feed(&other, 0).len(), summary.len()?));
        Ok(())
    };
    let pages = AtomicUsize::new(0);
    let progress = |p: &Progress| _ = (p.phase == Phase::Transferring).then(|| pages.fetch_max(p.page, SeqCst));
    let o = Options { page: 5, after_page: Some(&after_page), progress: Some(&progress), ..Default::default() };
    other.pull_from(&*db.peer(Kind::Docs).unwrap(), &o).unwrap();
    let sizes = sizes.into_inner().unwrap();
    assert_eq!((pages.into_inner(), sizes.len()), (5, 5));
    assert!(sizes.iter().any(|(docs, rows)| (1..12).contains(docs) && (1..12).contains(rows)), "{sizes:?}");
    summary.update().unwrap();
    assert_eq!((other.doc_ids(&[]).unwrap().len(), summary.len().unwrap()), (12, 12));
    for e in summary.entries().unwrap() {
        assert_eq!(other.get(&e.doc_id).unwrap().get("name").unwrap(), Some(e.fields["name"].clone()));
    }
    use mindoodb_core::expr::v;
    let found = other.query(&Query::of(v::eq(v::field("amount"), 999))).unwrap();
    assert_eq!(found.rows.iter().map(|r| r.doc_id.as_str()).collect::<Vec<_>>(), [&docs[0]]);
}

// ts: ChunkedPullIngest › handles one-entry pages
#[test]
fn one_entry_at_a_time() {
    let a = tenant();
    let b = second_device(&a);
    let (db, other) = (a.open_db("crm").unwrap(), b.open_db("crm").unwrap());
    named(&db, "d", 3, 1);
    let out = other.pull_from(&*db.peer(Kind::Docs).unwrap(), &Options { page: 1, ..Default::default() }).unwrap();
    assert_eq!((out.cancelled, out.transferred, other.doc_ids(&[]).unwrap().len()), (false, 6, 3));
}

// ts: ChunkedPullIngest › keeps buckets dirty that change while a flush is writing
// ts: ChunkedPullIngest › defers periodic flushes while an update runs, but not forced ones
#[test]
fn saved_while_it_grows() {
    let dir = Dir::new("grows");
    let late = {
        let t = open(&dir.0);
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let db = t.open_db("crm").unwrap();
        named(&db, "d", 6, 0);
        let summary = db.summary().unwrap();
        // In the middle of an update.
        let save = |_: mindoodb_core::summary::Progress| {
            t.save_caches().unwrap();
            true
        };
        assert!(summary.update_with(&UpdateOptions { batch: 2, progress: Some(&save), until: None }).unwrap());
        std::thread::scope(|s| {
            s.spawn(|| (0..10).for_each(|_| t.save_caches().unwrap()));
            named(&db, "during", 10, 0);
            summary.update().unwrap();
        });
        let late = named(&db, "late", 1, 0).remove(0);
        summary.update().unwrap();
        t.save_caches().unwrap();
        late
    };
    let t = open(&dir.0);
    let db = t.open_db("crm").unwrap();
    let summary = db.summary().unwrap();
    assert_eq!(payloads(&db, || summary.update().unwrap()), 0);
    assert_eq!((summary.len().unwrap(), &summary.get(&late).unwrap().unwrap().fields["name"]), (17, &json!("late0")));
}

// ---- caches that do not fit together

fn open(dir: &Path) -> Tenant {
    open_in(Some(dir.into()))
}
/// The names in a view that is kept between sessions.
fn names(t: &Tenant, db: &Db) -> Vec<String> {
    let view = View::of([Column::sorted("name", Order::Ascending)]).from(db);
    let mut view = view.stored(&t.views().unwrap(), "names", "v1").build().unwrap();
    view.update().unwrap();
    let mut nav = view.nav().documents_only();
    let out = nav.forward().map(|e| e.unwrap().values["name"].as_str().unwrap().to_string()).collect();
    out
}
fn expected(parts: &[(&str, usize)]) -> Vec<String> {
    parts.iter().flat_map(|(p, n)| (0..*n).map(move |i| format!("{p}{i}"))).collect()
}

// ts: ChangeFeedEpoch › control: both caches flushed together
// ts: ChangeFeedEpoch › crash: view state written after the db checkpoint
// ts: ChangeFeedEpoch › db cache lost, view cache kept
#[test]
fn a_view_and_a_summary_from_different_times() {
    for how in ["control", "old", "lost"] {
        let dir = Dir::new("epoch");
        let summary = dir.0.join("crm").join("summary.cache");
        {
            let t = open(&dir.0);
            t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
            let db = t.open_db("crm").unwrap();
            named(&db, "a", 5, 1);
            assert_eq!(names(&t, &db), expected(&[("a", 5)]));
            t.save_caches().unwrap();
        }
        let old = std::fs::read(&summary).unwrap();
        {
            let t = open(&dir.0);
            let db = t.open_db("crm").unwrap();
            named(&db, "b", 5, 3);
            assert_eq!(names(&t, &db), expected(&[("a", 5), ("b", 5)]));
            t.save_caches().unwrap();
        }
        match how {
            "old" => std::fs::write(&summary, old).unwrap(),
            "lost" => ["summary.cache", "documents.cache"].iter().for_each(|f| _ = std::fs::remove_file(dir.0.join("crm").join(f))),
            _ => {}
        }
        let t = open(&dir.0);
        let db = t.open_db("crm").unwrap();
        named(&db, "c", 3, 0);
        assert_eq!(names(&t, &db), expected(&[("a", 5), ("b", 5), ("c", 3)]), "{how}");
    }
}

// ts: ChangeFeedEpoch › a view cursor written before epochs reads the feed once from the start
#[test]
fn a_store_that_starts_over() {
    let dir = Dir::new("replaced");
    {
        let t = open(&dir.0);
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let db = t.open_db("crm").unwrap();
        named(&db, "a", 4, 2);
        assert_eq!(names(&t, &db), expected(&[("a", 4)]));
        t.save_caches().unwrap();
        db.store().clear().unwrap();
    }
    // Places in it mean something else now, and none of the documents is there.
    let t = open(&dir.0);
    let db = t.open_db("crm").unwrap();
    named(&db, "b", 6, 2);
    assert_eq!(names(&t, &db), expected(&[("b", 6)]));
    assert_eq!(db.summary().unwrap().entries().unwrap().iter().filter(|e| e.fields["name"] != Value::Null).count(), 6);
}
