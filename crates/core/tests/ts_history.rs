//! Earlier states of a document and going back to them. Counterparts of the
//! TypeScript suites TimeTravel, DocumentCreationDates, RestoreDocumentToEntry and
//! ChangeAttribution.
mod common;
use automerge::{AutoCommit, ReadDoc};
use common::*;
use mindoodb_core::attribution::{Attribution, MESSAGE_KEY};
use mindoodb_core::clock;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::{Document, Snapshots};
use mindoodb_core::edit::{JsonPatch, RichSpan, RichTextPatch, SetAt, TextEdit, TextPatch};
use mindoodb_core::history::Revision;
use mindoodb_core::tenant::Kind;
use mindoodb_core::value::{atomic, counter, timestamp};
use mindoodb_core::{path, EntryMeta, Tenant};
use serde_json::{json, Map, Value};

const START: i64 = 1_800_000_000_000;

/// A clock that only moves when told to, for this test.
struct Clock(i64);
impl Clock {
    fn start() -> Self {
        let c = Self(START);
        clock::fix(Some(START));
        c
    }
    fn set(&mut self, at: i64) {
        self.0 = at;
        clock::fix(Some(at));
    }
    fn tick(&mut self) {
        self.set(self.0 + 10);
    }
}
impl Drop for Clock {
    fn drop(&mut self) {
        clock::fix(None);
    }
}

const ALWAYS: Snapshots = Snapshots { min_changes: 1, cooldown_ms: 0 };

fn values(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}
fn new_doc(db: &Db, v: Value) -> Document {
    db.create_doc(NewDoc { values: values(v), ..Default::default() }).unwrap()
}
fn set(db: &Db, doc: &mut Document, key: &str, v: impl Into<Value>) {
    db.change(doc, &[(key, v.into())]).unwrap();
}
fn field(doc: &Document, key: &str) -> Value {
    doc.get(key).unwrap().unwrap_or(Value::Null)
}
fn at(db: &Db, id: &str, t: i64) -> Document {
    db.get_at(id, t).unwrap().expect("a document")
}
fn history(db: &Db, id: &str) -> Vec<Revision> {
    db.history(id).unwrap().map(Result::unwrap).collect()
}
fn metas(db: &Db, id: &str) -> Vec<EntryMeta> {
    db.store().doc_metas(id).unwrap()
}
/// The newest entry of a document.
fn head(db: &Db, id: &str) -> String {
    metas(db, id).pop().unwrap().id
}

// ---- TimeTravel

// ts: TimeTravel › should retrieve document at different timestamps
#[test]
fn a_document_at_different_times() {
    let (t, mut clock) = (tenant(), Clock::start());
    let db = t.open_db("test-db").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    let mut times = vec![clock.0];
    for i in 1..=5 {
        clock.tick();
        db.change(&mut doc, &[("version", json!(i)), ("modifiedAt", json!(clock.0))]).unwrap();
        times.push(clock.0);
    }
    assert_eq!(field(&db.get(&doc.id).unwrap(), "version"), 5);
    assert_eq!(field(&at(&db, &doc.id, times[0]), "version"), Value::Null);
    for (i, t) in times.iter().enumerate().skip(1) {
        assert_eq!(field(&at(&db, &doc.id, *t), "version"), i);
    }
    assert!(db.get_at(&doc.id, times[0] - 1000).unwrap().is_none());
}

// ts: TimeTravel › should handle deleted documents correctly
#[test]
fn a_deleted_document_at_different_times() {
    let (t, mut clock) = (tenant(), Clock::start());
    let db = t.open_db("test-db").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    clock.tick();
    set(&db, &mut doc, "status", "active");
    let changed = clock.0;
    clock.tick();
    db.delete(&doc.id).unwrap();
    assert_eq!((db.doc_ids(&[]).unwrap(), db.deleted_doc_ids(&[]).unwrap()), (vec![], vec![doc.id.clone()]));
    let before = at(&db, &doc.id, changed);
    assert_eq!((field(&before, "status"), before.deleted), (json!("active"), false));
    assert!(at(&db, &doc.id, clock.0).deleted);
}

// ts: TimeTravel › should ignore attachment entries when reconstructing a historical document
#[test]
fn files_are_no_part_of_a_state() {
    let (t, mut clock) = (tenant(), Clock::start());
    let db = t.open_db("test-db").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    set(&db, &mut doc, "version", 1);
    let one = clock.0;
    clock.tick();
    db.edit(&mut doc, |d| d.add_attachment("history.bin", "application/octet-stream", &[1u8, 2, 3, 4][..]).map(|_| ())).unwrap();
    let old = at(&db, &doc.id, one);
    assert_eq!((field(&old, "version"), old.attachments().unwrap().len()), (json!(1), 0));
}

// ts: TimeTravel › should reconstruct history correctly when snapshots exist
#[test]
fn earlier_states_with_snapshots() {
    let (t, mut clock) = (tenant(), Clock::start());
    let db = t.open_db("time-travel-snapshots").unwrap().with_snapshots(ALWAYS);
    let mut doc = db.create(None, &[]).unwrap();
    let mut times = vec![];
    for i in 1..=3 {
        set(&db, &mut doc, "version", i);
        times.push(clock.0);
        clock.tick();
    }
    assert!(metas(&db, &doc.id).iter().any(|m| m.entry_type == "doc_snapshot"));
    for (i, t) in times.iter().enumerate() {
        assert_eq!(field(&at(&db, &doc.id, *t), "version"), i + 1);
    }
}

// ts: TimeTravel › should traverse document history from origin to latest
// ts: TimeTravel › should yield independent document clones
// ts: TimeTravel › should include change metadata (timestamp and author)
#[test]
fn from_the_first_state_to_the_last() {
    let (t, mut clock) = (tenant(), Clock::start());
    let db = t.open_db("test-db").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    for i in 1..=5 {
        clock.tick();
        db.change(&mut doc, &[("version", json!(i)), ("data", json!(format!("change-{i}")))]).unwrap();
    }
    let all = history(&db, &doc.id);
    assert_eq!(
        all.iter().map(|r| field(&r.doc, "version")).collect::<Vec<_>>(),
        [json!(null), json!(1), json!(2), json!(3), json!(4), json!(5)]
    );
    for (i, r) in all.iter().enumerate() {
        let when = START + 10 * i as i64;
        assert_eq!((r.entry.created_at, r.doc.last_modified, r.doc.created_at), (when, when, START));
        assert_eq!(r.entry.created_by_public_key, t.user().user_signing_public_key);
    }
}

// ts: TimeTravel › should include delete entries in history
#[test]
fn a_deletion_is_part_of_the_history() {
    let t = tenant();
    let db = t.open_db("test-db").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    set(&db, &mut doc, "status", "active");
    db.delete(&doc.id).unwrap();
    let all = history(&db, &doc.id);
    assert_eq!(all.iter().map(|r| r.doc.deleted).collect::<Vec<_>>(), [false, false, true]);
    assert_eq!(field(&all[1].doc, "status"), "active");
}

// ts: TimeTravel › should page history metadata without materializing every version
#[test]
fn pages_of_the_history() {
    let (t, mut clock) = (tenant(), Clock::start());
    let db = t.open_db("test-db").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    for i in 1..=5 {
        clock.tick();
        set(&db, &mut doc, "version", i);
    }
    let one = db.history_page(&doc.id, 0, 3, false).unwrap();
    assert_eq!(one.events.iter().map(|e| e.entry.entry_type.as_str()).collect::<Vec<_>>(), ["doc_create", "doc_change", "doc_change"]);
    let two = db.history_page(&doc.id, one.next.unwrap(), 3, false).unwrap();
    assert_eq!((two.events.len(), two.next), (3, None));
    assert!(two.events[0].entry.created_at > one.events[2].entry.created_at);
    assert!(db.history_page(&doc.id, 99, 3, false).unwrap().events.is_empty());
}

// ts: TimeTravel › should return documents that existed at timestamp
// ts: TimeTravel › should return empty array for timestamp before any documents
#[test]
fn the_documents_at_a_time() {
    let (t, mut clock) = (tenant(), Clock::start());
    let db = t.open_db("test-db").unwrap();
    let ids: Vec<String> = (0..3)
        .map(|_| {
            let id = db.create(None, &[]).unwrap().id.clone();
            clock.tick();
            id
        })
        .collect();
    for i in 0..3 {
        assert_eq!(db.doc_ids_at(START + 10 * i as i64).unwrap(), ids[..=i]);
    }
    assert!(db.doc_ids_at(START - 1000).unwrap().is_empty());
}

// ts: TimeTravel › should exclude deleted documents after deletion timestamp
// ts: TimeTravel › should include documents again after undelete timestamp
// ts: TimeTravel › should handle documents with multiple creates and deletes
#[test]
fn deleted_documents_at_a_time() {
    let (t, mut clock) = (tenant(), Clock::start());
    let db = t.open_db("test-db").unwrap();
    let id = db.create(None, &[]).unwrap().id.clone();
    clock.tick();
    db.delete(&id).unwrap();
    let deleted = clock.0;
    clock.tick();
    db.undelete(&id).unwrap();
    let there = |t| db.doc_ids_at(t).unwrap() == [id.clone()];
    assert!(there(START) && there(START + 5) && there(clock.0));
    assert!(!there(deleted) && !there(deleted + 5));
    clock.tick();
    db.delete(&id).unwrap();
    assert!(!there(clock.0) && !there(clock.0 + 1000));
}

// ts: TimeTravel › same-instant delete→undelete resolves causally: undelete wins
// ts: TimeTravel › same-instant change→delete resolves causally: delete wins
#[test]
fn what_happens_at_one_instant_keeps_its_order() {
    let (t, _clock) = (tenant(), Clock::start());
    let db = t.open_db("test-db").unwrap();
    let mut alive = vec![];
    // Several, so that chance cannot get them all right.
    for _ in 0..3 {
        let id = db.create(None, &[]).unwrap().id.clone();
        db.delete(&id).unwrap();
        db.undelete(&id).unwrap();
        assert!(!at(&db, &id, START).deleted);
        alive.push(id);
        let mut doc = db.create(None, &[]).unwrap();
        set(&db, &mut doc, "status", "active");
        db.delete(&doc.id).unwrap();
        assert!(at(&db, &doc.id, START).deleted);
    }
    alive.sort();
    assert_eq!(db.doc_ids_at(START).unwrap(), alive);
}

// ts: TimeTravel › prunes entries whose causal parents lie outside the timestamp slice
// ts: TimeTravel › returns null when only ungrounded entries fall inside the slice
#[test]
fn a_clock_that_runs_behind() {
    let (t, mut clock) = (tenant(), Clock::start());
    let db = t.open_db("test-db").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    clock.set(START + 2000);
    set(&db, &mut doc, "status", "active");
    // The deletion follows the change but claims to be older.
    clock.set(START + 1000);
    db.delete(&doc.id).unwrap();
    assert!(!at(&db, &doc.id, START + 1500).deleted);
    assert_eq!(db.doc_ids_at(START + 1500).unwrap(), [doc.id.clone()]);
    assert!(at(&db, &doc.id, START + 2000).deleted);
    assert!(db.doc_ids_at(START + 2000).unwrap().is_empty());

    clock.set(START + 5000);
    let mut doc = db.create(None, &[]).unwrap();
    clock.set(START + 3000);
    set(&db, &mut doc, "status", "active");
    assert!(db.get_at(&doc.id, START + 4000).unwrap().is_none());
    assert!(db.doc_ids_at(START + 4000).unwrap().is_empty());
    assert_eq!(field(&at(&db, &doc.id, START + 5000), "status"), "active");
}

// ts: TimeTravel › history iteration and paging use causal order for same-instant entries
#[test]
fn history_of_one_instant() {
    let (t, _clock) = (tenant(), Clock::start());
    let db = t.open_db("test-db").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    for i in 0..5 {
        set(&db, &mut doc, "step", i);
    }
    db.delete(&doc.id).unwrap();
    let states: Vec<_> = history(&db, &doc.id).into_iter().map(|r| (r.entry.id, r.doc.deleted)).collect();
    let page = db.history_page(&doc.id, 0, 10, false).unwrap().events;
    assert_eq!(states, page.iter().map(|e| (e.entry.id.clone(), e.deleted)).collect::<Vec<_>>());
    assert_eq!(states.iter().map(|s| s.1).collect::<Vec<_>>(), [false, false, false, false, false, false, true]);
    assert_eq!((page[0].entry.entry_type.as_str(), page[6].entry.entry_type.as_str()), ("doc_create", "doc_delete"));
}

// ---- DocumentCreationDates

fn note(db: &Db, clock: &mut Clock, title: &str) -> String {
    let mut doc = db.create_doc(NewDoc { id_prefix: Some("note"), ..Default::default() }).unwrap();
    set(db, &mut doc, "title", title);
    clock.tick();
    doc.id
}
fn notes(db: &Db) -> Vec<(String, bool)> {
    db.list(&["note"]).unwrap().into_iter().map(|d| (d.id, d.deleted)).collect()
}

// ts: DocumentCreationDates › orders documents by creation date in both directions
// ts: DocumentCreationDates › dates a document by its creation, not by its last change
// ts: DocumentCreationDates › narrows to an id prefix
// ts: DocumentCreationDates › separates deleted from existing documents and keeps their creation date
// ts: DocumentCreationDates › lists an undeleted document as existing again
#[test]
fn documents_by_creation() {
    let (t, mut clock) = (tenant(), Clock::start());
    let db = t.open_db("creation-dates-db").unwrap();
    let [a, b, c] = ["first", "second", "third"].map(|n| note(&db, &mut clock, n));
    let task = db.create_doc(NewDoc { id_prefix: Some("task"), ..Default::default() }).unwrap().id.clone();
    db.change(&mut db.get(&a).unwrap(), &[("title", json!("first, edited"))]).unwrap();
    let dates = |db: &Db| db.list(&["note"]).unwrap().iter().map(|d| d.created_at).collect::<Vec<_>>();
    assert_eq!(dates(&db), [START, START + 10, START + 20]);
    assert_eq!(notes(&db), [(a.clone(), false), (b.clone(), false), (c.clone(), false)]);
    assert_eq!(db.list(&[]).unwrap().last().unwrap().id, task);

    clock.tick();
    db.delete(&b).unwrap();
    assert_eq!(dates(&db), [START, START + 10, START + 20]);
    assert_eq!(notes(&db), [(a.clone(), false), (b.clone(), true), (c.clone(), false)]);
    assert_eq!((db.doc_ids(&["note"]).unwrap(), db.deleted_doc_ids(&["note"]).unwrap()), (vec![a.clone(), c.clone()], vec![b.clone()]));
    db.undelete(&b).unwrap();
    assert_eq!((db.doc_ids(&["note"]).unwrap(), db.deleted_doc_ids(&["note"]).unwrap()), (vec![a, b, c], vec![]));
}

// ts: DocumentCreationDates › evaluates existence and deletion at a time-travel cutoff
// ts: DocumentCreationDates › lists a document deleted before the cutoff as deleted there
#[test]
fn documents_by_creation_as_of_a_time() {
    let (t, mut clock) = (tenant(), Clock::start());
    let db = t.open_db("creation-dates-db").unwrap();
    let (a, b) = (note(&db, &mut clock, "first"), note(&db, &mut clock, "second"));
    let cutoff = clock.0;
    clock.tick();
    let c = note(&db, &mut clock, "third");
    db.delete(&b).unwrap();
    assert_eq!(notes(&db), [(a.clone(), false), (b.clone(), true), (c.clone(), false)]);
    assert_eq!(notes(&t.open_db_at("creation-dates-db", cutoff + 1).unwrap()), [(a.clone(), false), (b.clone(), false)]);

    let cutoff = clock.0;
    clock.tick();
    db.undelete(&b).unwrap();
    assert_eq!(notes(&db), [(a.clone(), false), (b.clone(), false), (c.clone(), false)]);
    assert_eq!(notes(&t.open_db_at("creation-dates-db", cutoff + 1).unwrap()), [(a, false), (b, true), (c, false)]);
}

// ts: DocumentCreationDates › reads creation dates from entry metadata alone
#[test]
fn creation_dates_need_no_content() {
    let t = tenant();
    let db = t.open_db("creation-dates-db").unwrap();
    let id = db.create(None, &[]).unwrap().id.clone();
    // Content that cannot be read, properly signed.
    let first = head(&db, &id);
    let mut e = db.store().get(&[first]).unwrap().pop().unwrap();
    e.data = vec![7; 64];
    e.meta.content_hash = mindoodb_core::crypto::sha256_hex(&e.data);
    e.sign(&people().me.unlock(PW).unwrap()).unwrap();
    db.store().delete(&[e.meta.id.clone()]).unwrap();
    db.store().put(&[e]).unwrap();
    assert!(db.get(&id).is_err());
    assert_eq!(db.doc_ids(&[]).unwrap(), [id]);
}

// ---- RestoreDocumentToEntry

fn read(db: &Db, id: &str) -> Value {
    let mut v = db.get(id).unwrap().to_json().unwrap();
    v.as_object_mut().unwrap().retain(|k, _| !k.starts_with('_'));
    v
}

// ts: RestoreDocumentToEntry › puts changed, added and removed fields back and keeps the history
// ts: RestoreDocumentToEntry › keeps a counter a counter
#[test]
fn going_back_restores_fields() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let first = json!({
        "title": "Quarterly plan", "owner": "alice",
        "nested": { "goals": ["ship", "hire"], "done": false }, "stats": { "views": counter(5) },
    });
    let mut doc = new_doc(&db, first);
    let (id, good) = (doc.id.clone(), head(&db, &doc.id));
    db.edit(&mut doc, |d| {
        d.set("title", "lol")?;
        d.set("spam", "buy now")?;
        d.remove("owner")?;
        d.set("nested", json!({ "goals": [] }))
    })
    .unwrap();
    let before = metas(&db, &id).len();
    let r = db.restore(&id, &good).unwrap();
    assert_eq!((r.undeleted, r.changed, r.removed), (false, vec!["nested".into(), "owner".into(), "title".into()], vec!["spam".into()]));
    let plan = json!({
        "title": "Quarterly plan", "owner": "alice",
        "nested": { "goals": ["ship", "hire"], "done": false }, "stats": { "views": 5 },
    });
    assert_eq!(read(&db, &id), plan);
    assert_eq!(metas(&db, &id).len(), before + 1);

    set(&db, &mut doc, "stats", json!({ "views": 0 }));
    db.restore(&id, &good).unwrap();
    db.edit(&mut doc, |d| d.increment(path!["stats", "views"], 2)).unwrap();
    assert_eq!(read(&db, &id)["stats"], json!({ "views": 7 }));
}

fn rich(db: &Db, doc: &mut Document, spans: Value) {
    let spans: Vec<RichSpan> = serde_json::from_value(spans).unwrap();
    db.update(doc, RichTextPatch { path: "body".into(), spans: Some(spans), ..Default::default() }).unwrap();
}
fn splice(db: &Db, doc: &mut Document, p: impl Into<mindoodb_core::edit::Path>, delete: usize, insert: &str) -> anyhow::Result<()> {
    let edits = vec![TextEdit { index: 0, delete_count: delete, insert: Some(insert.into()) }];
    db.update(doc, TextPatch { path: p.into(), base_heads: None, edits })
}

// ts: RestoreDocumentToEntry › restores rich text with its marks and blocks, plain text, dates and atomic strings
// ts: RestoreDocumentToEntry › restores formatting that was the only thing changed
#[test]
fn going_back_restores_types_and_formatting() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let mut doc = new_doc(
        &db,
        json!({
            "due": timestamp(1_767_323_045_000), "code": atomic("ABC-1"),
            "note": "plain collaborative text", "meta": { "inner": "nested text" }, "list": ["a", atomic("b"), { "n": counter(1) }],
        }),
    );
    let block = |kind: &str, attrs: Value| json!({ "type": "block", "value": { "type": kind, "parents": [], "attrs": attrs } });
    rich(
        &db,
        &mut doc,
        json!([
            block("paragraph", json!({})), { "type": "text", "value": "Hello " },
            { "type": "text", "value": "bold", "marks": { "bold": true } }, { "type": "text", "value": " world" },
        ]),
    );
    splice(&db, &mut doc, path!["meta", "inner"], 0, ">> ").unwrap();
    let (id, good) = (doc.id.clone(), head(&db, &doc.id));
    let (spans, state) = (doc.spans("body").unwrap(), read(&db, &id));

    rich(&db, &mut doc, json!([block("heading", json!({ "level": 1 })), { "type": "text", "value": "Hello bold world" }]));
    splice(&db, &mut doc, "note", 5, "spam").unwrap();
    db.edit(&mut doc, |d| {
        d.set("due", "tomorrow")?;
        d.set("code", "abc-1")?;
        d.set("list", json!([1]))?;
        d.set("meta", json!({ "inner": "gone" }))
    })
    .unwrap();
    let r = db.restore(&id, &good).unwrap();
    assert_eq!(r.changed, ["body", "code", "due", "list", "meta", "note"]);
    let mut doc = db.get(&id).unwrap();
    assert_eq!((doc.spans("body").unwrap(), read(&db, &id)), (spans.clone(), state));
    let kind = |p: mindoodb_core::edit::Path| format!("{:?}", doc.field_type(p).unwrap().unwrap());
    assert_eq!(kind("due".into()), "Timestamp");
    assert_eq!(
        (kind(path!["list", 0usize]), kind(path!["list", 1usize]), kind(path!["list", 2usize, "n"])),
        ("Text".into(), "Atomic".into(), "Counter".into())
    );
    splice(&db, &mut doc, "note", 0, "a ").unwrap();
    assert_eq!(read(&db, &id)["note"], "a plain collaborative text");
    assert!(splice(&db, &mut doc, "code", 0, "x").is_err());

    rich(&db, &mut doc, json!([{ "type": "text", "value": "important", "marks": { "bold": true } }]));
    let (good, spans) = (head(&db, &id), doc.spans("body").unwrap());
    rich(&db, &mut doc, json!([{ "type": "text", "value": "important" }]));
    assert_eq!(db.restore(&id, &good).unwrap().changed, ["body"]);
    assert_eq!(db.get(&id).unwrap().spans("body").unwrap(), spans);
}

// ts: RestoreDocumentToEntry › puts the attachment set back without re-uploading
#[test]
fn going_back_restores_files() {
    let t = tenant();
    let db = t.open_db("main").unwrap().with_chunk_bytes(128);
    let bytes: Vec<u8> = (0..700).map(|i| (i * 7) as u8).collect();
    let chunks = || t.store("main", Kind::Attachments).unwrap().lock().unwrap().count().unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    let (mut kept, mut added) = (String::new(), String::new());
    db.edit(&mut doc, |d| {
        d.set("title", "with file")?;
        kept = d.add_attachment("keep.bin", "application/octet-stream", &bytes[..])?.attachment_id;
        Ok(())
    })
    .unwrap();
    let good = head(&db, &doc.id);
    db.edit(&mut doc, |d| {
        d.remove_attachment(&kept)?;
        added = d.add_attachment("junk.bin", "application/octet-stream", &bytes[..200])?.attachment_id;
        Ok(())
    })
    .unwrap();
    let before = chunks();
    let r = db.restore(&doc.id, &good).unwrap();
    assert_eq!((r.files_restored, r.files_removed), (vec![kept.clone()], vec![added]));
    let doc = db.get(&doc.id).unwrap();
    assert_eq!(doc.attachments().unwrap().iter().map(|a| a.attachment_id.as_str()).collect::<Vec<_>>(), [kept.as_str()]);
    assert_eq!(db.read_attachment(&doc, &kept).unwrap(), bytes);
    assert_eq!(chunks(), before);

    // Without its chunks a file cannot come back, and nothing changes.
    let good = head(&db, &doc.id);
    db.edit(&mut db.get(&doc.id).unwrap(), |d| d.remove_attachment(&kept)).unwrap();
    t.store("main", Kind::Attachments).unwrap().lock().unwrap().clear().unwrap();
    let n = metas(&db, &doc.id).len();
    assert!(why(db.restore(&doc.id, &good)).contains("no longer stored"));
    assert_eq!(metas(&db, &doc.id).len(), n);
}

// ts: RestoreDocumentToEntry › undeletes a document that was deleted after that state
// ts: RestoreDocumentToEntry › writes nothing when the document already has that state
// ts: RestoreDocumentToEntry › refuses a deleted state and an unknown entry
// ts: RestoreDocumentToEntry › is not allowed on a time-travel snapshot
#[test]
fn going_back_past_a_deletion() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let id = new_doc(&db, json!({ "title": "keep me" })).id.clone();
    let good = head(&db, &id);
    assert_eq!(db.restore(&id, &good).unwrap(), Default::default());
    assert_eq!(metas(&db, &id).len(), 1);

    db.delete(&id).unwrap();
    let deleted = head(&db, &id);
    assert!(why(db.restore(&id, &deleted)).contains("is deleted at entry"));
    assert!(why(db.restore(&id, "no-such-entry")).contains("no state of"));
    let past = t.open_db_at("main", mindoodb_core::now_ms() + 1).unwrap();
    assert!(why(past.restore(&id, &good)).contains("time travel"));

    assert!(db.restore(&id, &good).unwrap().undeleted);
    assert_eq!(read(&db, &id), json!({ "title": "keep me" }));
}

// ---- ChangeAttribution

fn agent() -> Attribution {
    let some = |s: &str| Some(s.to_string());
    Attribution {
        app: some("todos"),
        tool: some("todo_create"),
        model: some("claude-test"),
        run_id: some("run-1"),
        confirmed: true,
        ..Attribution::agent("haven-assistant")
    }
}
fn made_by(db: &Db, id: &str) -> Vec<Option<Attribution>> {
    history(db, id).into_iter().map(|r| r.attribution).collect()
}

// ts: ChangeAttribution › round-trips through the change message
// ts: ChangeAttribution › rejects a malformed attribution instead of writing an unattributed change
// ts: ChangeAttribution › trims labels, caps their length and drops empty ones
#[test]
fn attribution_as_a_message() {
    let message = agent().encode().unwrap();
    let expected = json!({
        "v": 1, "kind": "agent", "via": "haven-assistant", "app": "todos", "tool": "todo_create",
        "model": "claude-test", "runId": "run-1", "confirmed": true,
    });
    assert_eq!(serde_json::from_str::<Value>(&message).unwrap(), json!({ MESSAGE_KEY: expected }));
    assert_eq!(Attribution::decode(&message), Some(agent()));

    for bad in [Attribution::agent("  "), Attribution { kind: "robot".into(), ..Attribution::agent("mcp") }] {
        assert!(why(bad.encode()).contains("Invalid change attribution"));
    }
    let long = Attribution { tool: Some("x".repeat(500)), model: Some("".into()), ..Attribution::agent(" mcp ") };
    let cut = Attribution { tool: Some("x".repeat(128)), ..Attribution::agent("mcp") };
    assert_eq!(Attribution::decode(&long.encode().unwrap()), Some(cut));
}

// ts: ChangeAttribution › ignores foreign, broken and oversized messages
// ts: ChangeAttribution › reads unknown fields and newer versions tolerantly
#[test]
fn messages_about_something_else() {
    let big = json!({ MESSAGE_KEY: { "kind": "agent", "via": "mcp", "pad": "x".repeat(2000) } }).to_string();
    let other = [
        "",
        "Fix typo",
        r#"{"mindoo.attribution": "#,
        r#"{"author":"someone"}"#,
        r#"["mindoo.attribution"]"#,
        r#"{"mindoo.attribution":{"kind":"human","via":"x"}}"#,
        &big,
    ];
    for m in other {
        assert_eq!(Attribution::decode(m), None, "{m}");
    }
    let newer = json!({ "other": 1, MESSAGE_KEY: { "v": 2, "kind": "agent", "via": "webmcp", "future": { "a": 1 }, "confirmed": "yes" } });
    assert_eq!(Attribution::decode(&newer.to_string()), Some(Attribution { v: 2, ..Attribution::agent("webmcp") }));
}

// ts: ChangeAttribution › marks doc_create, doc_change, doc_delete and doc_undelete entries
#[test]
fn every_kind_of_change_is_marked() {
    let t = tenant();
    let db = t.open_db("attribution-db").unwrap();
    let (mine, mcp) = (db.attributed(&agent()).unwrap(), db.attributed(&Attribution::agent("mcp")).unwrap());
    let rename = Attribution { app: Some("todos".into()), tool: Some("todo_rename".into()), ..Attribution::agent("webmcp") };
    let mut doc = new_doc(&mine, json!({ "title": "A" }));
    set(&db.attributed(&rename).unwrap(), &mut doc, "title", "B");
    mine.delete(&doc.id).unwrap();
    mcp.undelete(&doc.id).unwrap();
    assert_eq!(made_by(&db, &doc.id), [Some(agent()), Some(rename), Some(agent()), Some(Attribution::agent("mcp"))]);
    let public = serde_json::to_string(&metas(&db, &doc.id)).unwrap();
    assert!(!public.contains("haven-assistant") && !public.contains("todo_create"));
}

// ts: ChangeAttribution › writes nothing for an absent attribution
// ts: ChangeAttribution › leaves ordinary changes unmarked
// ts: ChangeAttribution › reports the attribution on history pages only when asked
#[test]
fn other_changes_are_not_marked() {
    let t = tenant();
    let db = t.open_db("attribution-db").unwrap();
    let mut doc = new_doc(&db, json!({ "title": "A" }));
    set(&db, &mut doc, "title", "user");
    set(&db.attributed(&agent()).unwrap(), &mut doc, "title", "agent");
    set(&db, &mut doc, "title", "user again");
    let expected = [None, None, Some(agent()), None];
    assert_eq!(made_by(&db, &doc.id), expected);
    assert!(db.get(&doc.id).unwrap().am.get_changes(&[]).iter().filter(|c| c.message().is_some()).count() == 1);
    let page = |with| db.history_page(&doc.id, 0, 10, with).unwrap().events.into_iter().map(|e| e.attribution).collect::<Vec<_>>();
    assert_eq!(page(true), expected);
    assert_eq!(page(false), [None, None, None, None]);
}

// ts: ChangeAttribution › marks the patch methods, also when they rebase onto older heads
#[test]
fn patches_are_marked() {
    let t = tenant();
    let db = t.open_db("attribution-db").unwrap();
    let mine = db.attributed(&agent()).unwrap();
    let mut doc = new_doc(&db, json!({ "title": "Hello", "body": "" }));
    let old = Some(doc.heads());
    let edit = |s: &str| vec![TextEdit { index: 0, delete_count: 0, insert: Some(s.into()) }];
    set(&mine, &mut doc, "title", "Update");
    mine.update(&mut doc, JsonPatch { set: vec![SetAt { path: "n".into(), value: json!(1) }], ..Default::default() }).unwrap();
    mine.update(&mut doc, TextPatch { path: "title".into(), base_heads: old.clone(), edits: edit(">") }).unwrap();
    let spans = Some(vec![RichSpan::Text { value: "rich".into(), marks: None }]);
    mine.update(&mut doc, RichTextPatch { path: "body".into(), base_heads: old.clone(), spans, ..Default::default() }).unwrap();
    mine.update(&mut doc, TextPatch { path: "title".into(), base_heads: old, edits: edit("#") }).unwrap();
    set(&db, &mut doc, "plain", true);
    let marked = made_by(&db, &doc.id).iter().map(Option::is_some).collect::<Vec<_>>();
    assert_eq!(marked, [false, true, true, true, true, true, false]);
}

// ts: ChangeAttribution › rejects a malformed attribution before anything is written
#[test]
fn malformed_attribution_writes_nothing() {
    let t = tenant();
    let db = t.open_db("attribution-db").unwrap();
    // There is no database to write with.
    assert!(why(db.attributed(&Attribution::agent("")).map(|_| ())).contains("Invalid change attribution"));
    assert_eq!(db.store().count().unwrap(), 0);
}

// ts: ChangeAttribution › marks bulk creates and deletes
// ts: ChangeAttribution › marks the undelete of an idempotent custom-id create
#[test]
fn many_documents_are_marked() {
    let t = tenant();
    let db = t.open_db("attribution-db").unwrap();
    let mine = db.attributed(&agent()).unwrap();
    let one = |id, n| NewDoc { id, values: values(json!({ "n": n })), ..Default::default() };
    let docs = mine.create_docs(&[one(None, 1), one(Some("fixed_settings"), 2)]).unwrap();
    let ids = [docs[0].id.as_str(), docs[1].id.as_str()];
    // Its first change is the same for everyone.
    assert_eq!((made_by(&db, ids[0]), made_by(&db, ids[1])), (vec![Some(agent())], vec![None, Some(agent())]));
    mine.delete_all(&ids).unwrap();
    assert_eq!(made_by(&db, ids[0]), [Some(agent()), Some(agent())]);
    assert_eq!(made_by(&db, ids[1]), [None, Some(agent()), Some(agent())]);

    let main = || NewDoc { id: Some("settings_main"), ..Default::default() };
    db.create_doc(main()).unwrap();
    db.delete("settings_main").unwrap();
    mine.create_doc(main()).unwrap();
    assert_eq!(made_by(&db, "settings_main"), [None, None, Some(agent())]);
}

// ts: ChangeAttribution › reads whatever message raw Automerge changes carry
#[test]
fn changes_from_elsewhere_keep_their_message() {
    use automerge::transaction::{CommitOptions, Transactable};
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let mut doc = new_doc(&db, json!({ "a": "x" }));
    let mut theirs = automerge::AutoCommit::load(&doc.to_automerge()).unwrap();
    let base = theirs.get_heads();
    for (i, message) in ["a plain commit message".to_string(), agent().encode().unwrap()].into_iter().enumerate() {
        theirs.put(automerge::ROOT, "b", i as i64).unwrap();
        theirs.commit_with(CommitOptions::default().with_message(message));
    }
    let changes: Vec<Vec<u8>> = theirs.get_changes(&base).iter().map(|c| c.raw_bytes().to_vec()).collect();
    db.merge(&mut doc, &changes).unwrap();
    let page = db.history_page(&doc.id, 0, 10, true).unwrap();
    assert_eq!(page.events.iter().map(|e| e.attribution.clone()).collect::<Vec<_>>(), [None, None, Some(agent())]);
}

// ts: ChangeAttribution › survives snapshots
#[test]
fn snapshots_keep_the_marks() {
    let t = tenant();
    let db = t.open_db("attribution-snapshots").unwrap().with_snapshots(ALWAYS);
    let mine = db.attributed(&agent()).unwrap();
    let mut doc = new_doc(&mine, json!({ "n": 0 }));
    for i in 1..=3 {
        set(if i == 2 { &mine } else { &db }, &mut doc, "n", i);
    }
    let last = metas(&db, &doc.id).into_iter().rfind(|m| m.entry_type == "doc_snapshot").unwrap();
    let data = db.store().get(&[last.id]).unwrap().pop().unwrap().data;
    let mut saved = AutoCommit::load(&t.decrypt(&data, &last.decryption_key_id).unwrap()).unwrap();
    let marks: Vec<_> = saved.get_changes(&[]).iter().map(|c| c.message().and_then(Attribution::decode)).collect();
    let expected = [Some(agent()), None, Some(agent()), None];
    assert_eq!(marks, expected);
    assert_eq!(made_by(&t.open_db("attribution-snapshots").unwrap(), &doc.id), expected);
}

// ---- snapshots

fn no_history(db: &Db, id: &str) {
    let gone: Vec<String> = metas(db, id).into_iter().filter(|m| m.entry_type != "doc_snapshot").map(|m| m.id).collect();
    db.store().delete(&gone).unwrap();
}
fn snapshots(db: &Db, id: &str) -> Vec<EntryMeta> {
    metas(db, id).into_iter().filter(|m| m.entry_type == "doc_snapshot").collect()
}
fn with_a_snapshot(t: &Tenant) -> (Db<'_>, Document) {
    let db = t.open_db("snap").unwrap().with_snapshots(ALWAYS);
    let mut doc = new_doc(&db, json!({ "n": 0 }));
    set(&db, &mut doc, "n", 1);
    (db, doc)
}

// ts: IterateChangesSince › writes a snapshot early enough for cold reopen loads to use it
#[test]
fn reading_starts_at_the_snapshot() {
    let t = tenant();
    let db = t.open_db("snap").unwrap().with_snapshots(Snapshots { min_changes: 2, cooldown_ms: 0 });
    let mut doc = db.create(None, &[]).unwrap();
    set(&db, &mut doc, "title", "snapshot-me");
    let snapshot = snapshots(&db, &doc.id).pop().unwrap();
    let doc = t.open_db("snap").unwrap().get(&doc.id).unwrap();
    assert_eq!((field(&doc, "title"), &doc.snapshot), (json!("snapshot-me"), &Some(snapshot.id)));
}

#[test]
fn snapshots_wait_for_changes_and_time() {
    let (t, mut clock) = (tenant(), Clock::start());
    let db = t.open_db("snap").unwrap().with_snapshots(Snapshots { min_changes: 3, cooldown_ms: 50 });
    let mut doc = db.create(None, &[]).unwrap();
    let mut seen = vec![];
    for i in 0..9 {
        clock.tick();
        // Counts the same for a copy that was just read.
        let doc = if i % 2 == 0 { &mut doc } else { &mut db.get(&doc.id).unwrap() };
        set(&db, doc, "n", i);
        seen.push(snapshots(&db, &doc.id).len());
    }
    // The third entry is the second change; then 50 ms have to pass.
    assert_eq!(seen, [0, 1, 1, 1, 1, 1, 2, 2, 2]);
}

#[test]
fn a_document_can_live_on_its_snapshot_alone() {
    let t = tenant();
    let (db, doc) = with_a_snapshot(&t);
    let created = db.get(&doc.id).unwrap().created_at;
    no_history(&db, &doc.id);
    let mut doc = db.get(&doc.id).unwrap();
    assert_eq!(field(&doc, "n"), 1);
    assert!(doc.created_at >= created);
    assert_eq!(db.doc_ids(&[]).unwrap(), [doc.id.clone()]);
    // What comes next builds on the snapshot.
    let snapshot = snapshots(&db, &doc.id).pop().unwrap().id;
    let quiet = t.open_db("snap").unwrap();
    set(&quiet, &mut doc, "n", 2);
    let last = metas(&db, &doc.id).pop().unwrap();
    assert_eq!((last.entry_type.as_str(), last.dependency_ids), ("doc_change", vec![snapshot.clone()]));
    assert_eq!(field(&db.get(&doc.id).unwrap(), "n"), 2);
    db.store().delete(&[snapshot]).unwrap();
    assert!(db.get(&doc.id).is_err() && db.doc_ids(&[]).unwrap().is_empty());
}

// The heads a snapshot names are not signed, and its author may be wrong.
#[test]
fn a_snapshot_that_lies_is_not_used() {
    let t = tenant();
    let (db, mut doc) = with_a_snapshot(&t);
    let good = snapshots(&db, &doc.id).pop().unwrap();
    let quiet = t.open_db("snap").unwrap();
    set(&quiet, &mut doc, "n", 2);
    let newest = head(&db, &doc.id);
    let hash = newest.rsplit_once('_').unwrap().1;
    let entry = db.store().get(std::slice::from_ref(&good.id)).unwrap().pop().unwrap();
    // It claims to hold the last change as well.
    for hashes in [json!([hash]), good.extra["snapshotHeadHashes"].clone(), json!([])] {
        let mut e = entry.clone();
        e.meta.extra.insert("snapshotHeadEntryIds".into(), json!([newest]));
        e.meta.extra.insert("snapshotHeadHashes".into(), hashes);
        db.store().delete(std::slice::from_ref(&good.id)).unwrap();
        db.store().put(&[e]).unwrap();
        let doc = db.get(&doc.id).unwrap();
        assert_eq!((field(&doc, "n"), doc.snapshot), (json!(2), None));
    }
    // One by somebody the tenant does not know does not count either.
    let mut e = entry.clone();
    e.meta.created_by_public_key = people().other.user_signing_key_pair.public_key.clone();
    e.sign(&people().other.unlock(PW).unwrap()).unwrap();
    db.store().delete(std::slice::from_ref(&good.id)).unwrap();
    db.store().put(&[e]).unwrap();
    assert_eq!(db.get(&doc.id).unwrap().snapshot, None);
}

// With access rules in force only those who may write snapshots do.
#[test]
fn rules_about_snapshots() {
    let t = tenant();
    t.set_policy(&people().admin_key, None, &[]).unwrap();
    let (db, doc) = with_a_snapshot(&t);
    assert_eq!(snapshots(&db, &doc.id).len(), 0);
    t.set_policy(&people().admin_key, None, &[("denyDocSnapshot", json!(false))]).unwrap();
    set(&db, &mut db.get(&doc.id).unwrap(), "n", 2);
    assert_eq!(snapshots(&db, &doc.id).len(), 1);
}

// ts: DocumentDagAnalysis › recovers missing dependency entry ids from store metadata before writing
// ts: DocumentDagAnalysis › fails writes instead of persisting broken dependency metadata when recovery cannot find parents
#[test]
fn changes_name_what_they_build_on() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    set(&db, &mut doc, "step", 1);
    let first = head(&db, &doc.id);
    set(&db, &mut db.get(&doc.id).unwrap(), "step", 2);
    let second = metas(&db, &doc.id).pop().unwrap();
    assert_eq!(second.dependency_ids, [first]);

    let mut doc = db.get(&doc.id).unwrap();
    db.store().delete(&[second.id]).unwrap();
    assert!(why(db.change(&mut doc, &[("step", json!(3))])).contains("Could not resolve automerge dependency hashes"));
    assert_eq!(metas(&db, &doc.id).len(), 2);
    assert!(doc.am.get(automerge::ROOT, "step").unwrap().is_some());
}

// ts: RestoreDocumentToEntry › puts an empty attachment back
#[test]
fn going_back_restores_an_empty_file() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    db.edit(&mut doc, |d| d.add_attachment("empty.txt", "text/plain", &[][..]).map(|_| ())).unwrap();
    let file = doc.attachments().unwrap().remove(0).attachment_id;
    let good = head(&db, &doc.id);
    db.edit(&mut doc, |d| d.remove_attachment(&file)).unwrap();
    assert_eq!(db.restore(&doc.id, &good).unwrap().files_restored, [file.as_str()]);
    assert!(db.read_attachment(&db.get(&doc.id).unwrap(), &file).unwrap().is_empty());
}
