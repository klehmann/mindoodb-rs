//! Feeds of what people did. Counterpart of the TypeScript suites ActivityIndex and
//! ActivityIndexMindooDB, and of one in Drafts.
mod common;
use common::*;
use mindoodb_core::activity::*;
use mindoodb_core::clock;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::store::{Cursor, Page};
use mindoodb_core::summary::SummaryConfig;
use mindoodb_core::EntryMeta;
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;

const MIN: i64 = 60_000;
/// 2026-12-04 09:00
const T0: i64 = 1_796_374_800_000;
const ANNA: &str = "anna";
const BERND: &str = "bernd";

fn rules(v: Value) -> ActivityRules {
    serde_json::from_value(v).unwrap()
}
fn word_and_deal() -> ActivityRules {
    rules(json!({
        "subjects": [
            { "id": "word", "match": { "type": "word" }, "fields": ["title"], "report": ["create", "edit", "delete", "comment"] },
            {
                "id": "deal", "match": { "type": "deal" }, "fields": ["title", "stage", "amount"],
                "events": [
                    { "id": "won", "when": { "field": "stage", "to": "won" }, "highlight": true },
                    { "id": "lost", "when": { "field": "stage", "to": "lost" } },
                ],
            },
        ],
        "parts": [
            { "match": { "type": "wordChunk" }, "subject": "parentId" },
            { "match": { "type": "wordComment" }, "subject": "parentId", "as": "comment" },
        ],
    }))
}

// ---- without a database

#[derive(Default)]
struct Fake {
    entries: Vec<EntryMeta>,
    epoch: String,
    fields: HashMap<String, Map<String, Value>>,
    keys: Vec<String>,
    order: i64,
}
#[derive(Clone, Default)]
struct Source(Rc<RefCell<Fake>>);
impl Source {
    fn new() -> Self {
        let s = Self::default();
        {
            let mut f = s.0.borrow_mut();
            (f.keys, f.epoch) = (vec!["default".into()], "e1".into());
        }
        clock::fix(Some(T0 + 24 * 60 * MIN));
        s
    }
    fn with(&self, id: &str, doc: &str, kind: &str, at: i64, change: impl FnOnce(&mut EntryMeta)) {
        let mut f = self.0.borrow_mut();
        f.order += 1;
        let mut m: EntryMeta = serde_json::from_value(json!({
            "id": id, "docId": doc, "entryType": kind, "contentHash": id, "dependencyIds": [], "createdAt": at, "receiptOrder": f.order,
            "createdByPublicKey": ANNA, "decryptionKeyId": "default", "signature": "", "originalSize": 1, "encryptedSize": 1,
        }))
        .unwrap();
        change(&mut m);
        f.entries.push(m);
    }
    fn add(&self, id: &str, doc: &str, kind: &str, at: i64, deps: &[&str]) {
        self.with(id, doc, kind, at, |m| m.dependency_ids = deps.iter().map(|d| d.to_string()).collect());
    }
    fn edit(&self, id: &str, doc: &str, at: i64, deps: &[&str]) {
        self.add(id, doc, "doc_change", at, deps);
    }
    fn edit_by(&self, who: &str, id: &str, doc: &str, at: i64) {
        self.with(id, doc, "doc_change", at, |m| m.created_by_public_key = who.into());
    }
    fn received(&self, id: &str, at: i64) {
        let mut f = self.0.borrow_mut();
        f.order += 1;
        let i = f.entries.iter().position(|e| e.id == id).unwrap();
        let mut m = f.entries.remove(i);
        (m.received_at, m.receipt_order) = (Some(at), Some(f.order));
        f.entries.push(m);
    }
    fn set(&self, id: &str, v: Value) {
        self.0.borrow_mut().fields.insert(id.into(), v.as_object().unwrap().clone());
    }
    fn gone(&self, id: &str) {
        self.0.borrow_mut().fields.remove(id);
    }
    fn renumbered(&self) {
        self.0.borrow_mut().epoch = "e2".into();
    }
    /// With three chunks.
    fn word(&self, id: &str, title: &str) {
        self.set(id, json!({ "type": "word", "title": title }));
        (1..4).for_each(|i| self.set(&format!("{id}-c{i}"), json!({ "type": "wordChunk", "parentId": id })));
    }
}
impl ActivitySource for Source {
    fn scan(&self, after: Option<&Cursor>, limit: usize) -> anyhow::Result<Page> {
        let f = self.0.borrow();
        let left: Vec<&EntryMeta> = f.entries.iter().filter(|e| after.is_none_or(|a| e.receipt_order.unwrap() > a.receipt_order)).collect();
        let entries: Vec<EntryMeta> = left.iter().take(limit).map(|e| (*e).clone()).collect();
        let last = entries.last().map(|e| Cursor { receipt_order: e.receipt_order.unwrap(), id: e.id.clone() });
        Ok(Page { next: last.or(after.cloned()), more: left.len() > limit, entries })
    }
    fn epoch(&self) -> anyhow::Result<Option<String>> {
        Ok(Some(self.0.borrow().epoch.clone()))
    }
    fn has_key(&self, key: &str) -> anyhow::Result<bool> {
        Ok(self.0.borrow().keys.iter().any(|k| k == key))
    }
    fn fields(&self, ids: &[String]) -> anyhow::Result<HashMap<String, Map<String, Value>>> {
        let f = self.0.borrow();
        Ok(ids.iter().filter_map(|id| Some((id.clone(), f.fields.get(id)?.clone()))).collect())
    }
}
fn index(s: &Source, r: ActivityRules) -> ActivityIndex<'static> {
    ActivityIndex { page_size: 3, ..ActivityIndex::new("t1/crm", s.clone(), r, &Arc::default()) }
}
fn events(i: &ActivityIndex) -> Vec<ActivityEvent> {
    i.update().unwrap();
    i.query(&ActivityQuery::default()).unwrap().events
}

// ts: ActivityIndex › folds chunk edits of one sitting into one event of the Word document
#[test]
fn one_sitting() {
    let s = Source::new();
    s.word("doc1", "Konzept X");
    s.edit("e1", "doc1-c1", T0, &[]);
    s.edit("e2", "doc1-c1", T0 + 2 * MIN, &["e1"]);
    s.edit("e3", "doc1-c2", T0 + 5 * MIN, &[]);
    s.edit("e4", "doc1-c1", T0 + 19 * MIN, &["e2"]);
    let feed = index(&s, word_and_deal());
    let u = feed.update().unwrap();
    assert_eq!((u.scanned, u.added), (4, 4));
    let all = events(&feed);
    assert_eq!(all.len(), 1);
    let expected = json!({
        "id": "t1/crm|e1", "feedKey": "t1/crm", "subjectDocId": "doc1", "kind": "word", "verb": "edit", "actorKey": ANNA,
        "firstTime": T0, "lastTime": T0 + 19 * MIN, "entryCount": 4, "trusted": false, "untrusted": 4, "fields": { "title": "Konzept X" },
        "docs": [
            { "docId": "doc1-c1", "before": [], "after": ["e4"], "entryCount": 3 },
            { "docId": "doc1-c2", "before": [], "after": ["e3"], "entryCount": 1 },
        ],
    });
    assert_eq!(json!(all[0]), expected);
}

// ts: ActivityIndex › starts a new event after the session gap and for another author
#[test]
fn breaks_and_others() {
    let s = Source::new();
    s.word("doc1", "Konzept X");
    s.edit("e1", "doc1-c1", T0, &[]);
    s.edit("e2", "doc1-c1", T0 + 40 * MIN, &["e1"]);
    s.edit_by(BERND, "e3", "doc1-c2", T0 + 41 * MIN);
    let all = events(&index(&s, word_and_deal()));
    assert_eq!(all.iter().map(|e| (e.actor_key.as_str(), e.entry_count)).collect::<Vec<_>>(), [(BERND, 1), (ANNA, 1), (ANNA, 1)]);
    let later = &all[1].docs[0];
    assert_eq!((all[1].first_time, &later.before, &later.after), (T0 + 40 * MIN, &vec!["e1".to_string()], &vec!["e2".to_string()]));
}

// ts: ActivityIndex › keeps creating and the first edits as one 'create' event
#[test]
fn creating() {
    let s = Source::new();
    s.word("doc1", "Konzept X");
    s.add("e1", "doc1", "doc_create", T0, &[]);
    s.add("e2", "doc1-c1", "doc_create", T0 + MIN, &[]);
    s.edit("e3", "doc1-c1", T0 + 3 * MIN, &["e2"]);
    let all = events(&index(&s, word_and_deal()));
    assert_eq!((all.len(), all[0].verb.as_str(), all[0].entry_count), (1, "create", 3));
}

// ts: ActivityIndex › follows parts of parts, uses the part's verb and reports only listed verbs
#[test]
fn parts_of_parts() {
    let s = Source::new();
    s.word("doc1", "Konzept X");
    s.set("note1", json!({ "type": "wordComment", "parentId": "doc1-c2" }));
    // In a circle, and too deep.
    s.set("a", json!({ "type": "wordChunk", "parentId": "b" }));
    s.set("b", json!({ "type": "wordChunk", "parentId": "a" }));
    for (id, of) in [("d1", "doc1"), ("d2", "d1"), ("d3", "d2"), ("d4", "d3")] {
        s.set(id, json!({ "type": "wordChunk", "parentId": of }));
    }
    for (i, id) in ["note1", "a", "b", "d3", "d4"].iter().enumerate() {
        s.add(&format!("e{i}"), id, "doc_create", T0, &[]);
    }
    let all = events(&index(&s, word_and_deal()));
    let verbs: Vec<_> = all.iter().map(|e| (e.subject_doc_id.as_str(), e.verb.as_str(), e.docs[0].doc_id.as_str())).collect();
    assert_eq!(verbs, [("doc1", "edit", "d3"), ("doc1", "comment", "note1")]);
    let mut only_edits = word_and_deal();
    only_edits.subjects[0].report = Some(vec!["edit".into()]);
    assert_eq!(events(&index(&s, only_edits)).len(), 1);
}

// ts: ActivityIndex › keeps the fields of changed parts, so a line can name the nodes
#[test]
fn parts_with_names() {
    let s = Source::new();
    let node =
        |parent: &str, subject: &str| json!({ "form": "veganode", "nodeparentid": parent, "noderootid": "map1", "subject": subject });
    s.set("map1", json!({ "form": "veganode", "nodeparentid": "", "subject": "Projekt X" }));
    s.set("n1", node("map1", "Budget"));
    s.set("n2", node("n1", "Termine"));
    s.edit("e1", "n1", T0, &[]);
    s.edit("e2", "n2", T0 + MIN, &[]);
    let feed = index(
        &s,
        rules(json!({
            "subjects": [{ "id": "map", "match": { "form": "veganode", "nodeparentid": ["", null] }, "fields": ["subject"] }],
            "parts": [{ "match": { "form": "veganode" }, "subject": "noderootid", "fields": ["subject"] }],
        })),
    );
    let names =
        |e: &ActivityEvent| e.docs.iter().map(|d| (d.doc_id.clone(), d.fields.as_ref().unwrap()["subject"].clone())).collect::<Vec<_>>();
    let all = events(&feed);
    assert_eq!((all[0].subject_doc_id.as_str(), json!(all[0].fields)), ("map1", json!({ "subject": "Projekt X" })));
    assert_eq!(names(&all[0]), [("n1".into(), json!("Budget")), ("n2".into(), json!("Termine"))]);
    s.set("n1", node("map1", "Budget 2027"));
    s.gone("n2");
    s.edit("e3", "n1", T0 + 2 * MIN, &["e1"]);
    s.add("e4", "n2", "doc_delete", T0 + 3 * MIN, &["e2"]);
    assert_eq!(names(&events(&feed)[0]), [("n1".into(), json!("Budget 2027")), ("n2".into(), json!("Termine"))]);
}

// ts: ActivityIndex › leaves out what the reader cannot decrypt, technical documents and documents without a rule
#[test]
fn what_is_left_out() {
    let s = Source::new();
    s.word("doc1", "Konzept X");
    s.set("set1", json!({ "type": "settings" }));
    s.with("e1", "doc1-c1", "doc_change", T0, |m| m.decryption_key_id = "secret-key".into());
    s.edit("e2", "dbsetup", T0, &[]);
    s.edit("e3", "$sealed:doc9", T0, &[]);
    s.edit("e4", "set1", T0, &[]);
    s.add("e5", "doc1-c1", "doc_snapshot", T0, &[]);
    let feed = index(&s, word_and_deal());
    let u = feed.update().unwrap();
    assert_eq!((u.scanned, u.added, events(&feed).len()), (5, 0, 0));
    // Once the key is here it comes in.
    s.0.borrow_mut().keys.push("secret-key".into());
    assert_eq!(events(&feed).len(), 1);
    assert_eq!(feed.update().unwrap().scanned, 0);
}

// ts: ActivityIndex › marks an event trusted once every entry is witnessed, without counting entries twice
#[test]
fn received_by_servers() {
    let s = Source::new();
    s.word("doc1", "Konzept X");
    s.edit("e1", "doc1-c1", T0, &[]);
    s.edit("e2", "doc1-c1", T0 + MIN, &["e1"]);
    let feed = index(&s, word_and_deal());
    let state = || events(&feed).iter().map(|e| (e.trusted, e.untrusted, e.entry_count)).collect::<Vec<_>>();
    assert_eq!(state(), [(false, 2, 2)]);
    s.received("e1", T0 + 10);
    assert_eq!(state(), [(false, 1, 2)]);
    s.received("e2", T0 + MIN + 10);
    assert_eq!(state(), [(true, 0, 2)]);
}

// ts: ActivityIndex › reports a deal that was won as a highlighted event of its own
#[test]
fn a_deal_is_won() {
    let s = Source::new();
    let deal = |stage: &str| s.set("deal1", json!({ "type": "deal", "title": "Müller GmbH", "stage": stage, "amount": 12000 }));
    deal("offer");
    s.add("e1", "deal1", "doc_create", T0, &[]);
    let feed = index(&s, word_and_deal());
    feed.update().unwrap();
    deal("won");
    s.edit_by(BERND, "e2", "deal1", T0 + 60 * MIN);
    let all = events(&feed);
    let mut verbs: Vec<&str> = all.iter().map(|e| e.verb.as_str()).collect();
    verbs.sort();
    assert_eq!(verbs, ["create", "edit", "won"]);
    let won = all.iter().find(|e| e.verb == "won").unwrap();
    assert_eq!((won.subject_doc_id.as_str(), won.actor_key.as_str(), won.highlight), ("deal1", BERND, true));
    assert_eq!(json!(won.fields), json!({ "title": "Müller GmbH", "stage": "won", "amount": 12000 }));
    assert_eq!(won.id, "t1/crm|e2#won");
}

// ts: ActivityIndex › names a deleted document by its last known title
#[test]
fn a_deleted_document_has_a_name() {
    let s = Source::new();
    s.word("doc1", "Konzept X");
    s.add("e1", "doc1", "doc_create", T0, &[]);
    let feed = index(&s, word_and_deal());
    feed.update().unwrap();
    s.gone("doc1");
    s.add("e2", "doc1", "doc_delete", T0 + 60 * MIN, &["e1"]);
    let all = events(&feed);
    assert_eq!((all[0].verb.as_str(), json!(all[0].fields)), ("delete", json!({ "title": "Konzept X" })));
}

// ts: ActivityIndex › skips entries older than the initial window and pruned events
#[test]
fn what_is_too_old() {
    let s = Source::new();
    s.word("doc1", "Konzept X");
    s.edit("old", "doc1-c1", T0 - 40 * 24 * 60 * MIN, &[]);
    s.edit("e1", "doc1-c1", T0, &[]);
    s.edit("e2", "doc1-c2", T0 + 120 * MIN, &[]);
    let feed = index(&s, word_and_deal());
    assert_eq!(events(&feed).len(), 2);
    assert_eq!(feed.prune(T0 + 60 * MIN).unwrap(), 1);
    s.renumbered();
    assert_eq!(events(&feed).iter().map(|e| e.first_time).collect::<Vec<_>>(), [T0 + 120 * MIN]);
}

// ts: ActivityIndex › rescans after a store epoch change without counting entries twice
#[test]
fn other_places() {
    let s = Source::new();
    s.word("doc1", "Konzept X");
    s.edit("e1", "doc1-c1", T0, &[]);
    s.edit("e2", "doc1-c1", T0 + MIN, &["e1"]);
    let feed = index(&s, word_and_deal());
    feed.update().unwrap();
    s.renumbered();
    let u = feed.update().unwrap();
    assert_eq!((u.scanned, u.added, events(&feed)[0].entry_count), (2, 0, 2));
}

// ts: ActivityIndex › pages feeds of several databases newest first
#[test]
fn several_databases() {
    let s = Source::new();
    for i in 0..5 {
        s.set(&format!("d{i}"), json!({ "type": "word", "title": format!("Doc {i}") }));
        s.add(&format!("e{i}"), &format!("d{i}"), "doc_create", T0 + i * MIN, &[]);
    }
    let table: Arc<Activities> = Arc::default();
    for key in ["t1/a", "t2/b"] {
        ActivityIndex::new(key, s.clone(), word_and_deal(), &table).update().unwrap();
    }
    let mut seen = vec![];
    let mut q = ActivityQuery { feed_keys: Some(vec!["t1/a".into(), "t2/b".into()]), limit: Some(3), ..Default::default() };
    loop {
        let page = table.query(&q).unwrap();
        seen.extend(page.events.iter().map(|e| format!("{}:{}", e.feed_key, e.subject_doc_id)));
        q.after = page.next_cursor;
        if q.after.is_none() {
            break;
        }
    }
    let expected: Vec<String> = (0..5).rev().flat_map(|i| [format!("t2/b:d{i}"), format!("t1/a:d{i}")]).collect();
    assert_eq!(seen, expected);
    let q = json!({ "feedKeys": ["t1/a"], "excludeActorKeys": [ANNA] });
    assert_eq!(table.query(&serde_json::from_value(q).unwrap()).unwrap().events, []);
}

// ts: ActivityIndex › classifies again when the rules change
#[test]
fn other_rules() {
    let s = Source::new();
    s.set("set1", json!({ "type": "settings" }));
    s.edit("e1", "set1", T0, &[]);
    let mut feed = index(&s, word_and_deal());
    assert_eq!(events(&feed), []);
    s.edit("e2", "set1", T0 + 60 * MIN, &["e1"]);
    feed.rules =
        ActivityRules::merge(&[&feed.rules, &rules(json!({ "subjects": [{ "id": "settings", "match": { "type": "settings" } }] }))]);
    assert_eq!(events(&feed).iter().map(|e| e.kind.as_str()).collect::<Vec<_>>(), ["settings"]);
}

// ts: ActivityIndex › exports and imports one feed
#[test]
fn copied() {
    let s = Source::new();
    s.word("doc1", "Konzept X");
    s.add("e1", "doc1", "doc_create", T0, &[]);
    let feed = index(&s, word_and_deal());
    let all = events(&feed);
    let json = serde_json::to_string(&feed.table.export("t1/crm").unwrap().unwrap()).unwrap();
    let copy = Activities::default();
    copy.import("t1/crm", serde_json::from_str(&json).unwrap()).unwrap();
    assert_eq!(copy.query(&ActivityQuery::default()).unwrap().events, all);
    assert_eq!((copy.export("t1/crm").unwrap(), copy.export("unknown").unwrap()), (feed.table.export("t1/crm").unwrap(), None));
    copy.clear("t1/crm").unwrap();
    assert!(copy.keys().is_empty());
}

// ---- of a database

fn create(db: &Db, v: Value) -> String {
    db.create_docs(&[NewDoc { values: v.as_object().unwrap().clone(), ..Default::default() }]).unwrap().remove(0).id
}
fn text_and_chunks() -> ActivityRules {
    rules(json!({
        "subjects": [{ "id": "word", "match": { "type": "word" }, "fields": ["title"] }],
        "parts": [{ "match": { "type": "wordChunk" }, "subject": "parentId" }],
    }))
}
fn pause() {
    std::thread::sleep(std::time::Duration::from_millis(5));
}
fn verbs(i: &ActivityIndex) -> Vec<String> {
    let mut all: Vec<String> = i.query(&ActivityQuery::default()).unwrap().events.into_iter().map(|e| e.verb).collect();
    all.sort();
    all
}

// ts: ActivityIndexMindooDB › reports chunk edits as edits of the Word document and leads back to the paragraph text
#[test]
fn a_text() {
    let t = tenant();
    let db = t.open_db("crm").unwrap();
    assert_eq!(text_and_chunks().fields(), ["parentId", "title", "type"]);
    let word = create(&db, json!({ "type": "word", "title": "Angebot Müller" }));
    let chunk = create(&db, json!({ "type": "wordChunk", "parentId": word, "text": "Absatz eins" }));
    let write = |text: &str| db.change(&mut db.get(&chunk).unwrap(), &[("text", json!(text))]).unwrap();
    write("Absatz eins, überarbeitet");
    create(&db, json!({ "type": "settings", "theme": "dark" }));
    let mut feed = db.activity(text_and_chunks()).unwrap();
    assert_eq!(feed.update().unwrap().added, 3);
    let all = events(&feed);
    assert_eq!(all.len(), 1);
    let e = &all[0];
    assert_eq!((e.subject_doc_id.as_str(), e.kind.as_str(), e.verb.as_str(), e.entry_count), (word.as_str(), "word", "create", 3));
    assert_eq!((e.actor_key.as_str(), json!(e.fields)), (t.user().user_signing_public_key.as_str(), json!({ "title": "Angebot Müller" })));
    let first = e.docs.iter().find(|d| d.doc_id == chunk).unwrap().clone();
    let text = |heads: &[String]| {
        let heads: Vec<&str> = heads.iter().map(String::as_str).collect();
        db.get_at_heads(&chunk, &heads).unwrap().unwrap().get("text").unwrap().unwrap()
    };
    assert_eq!((first.before.len(), text(&first.after)), (0, json!("Absatz eins, überarbeitet")));

    feed.session_gap_ms = 0;
    pause();
    write("Absatz eins, final");
    feed.update().unwrap();
    let edits = feed.query(&ActivityQuery { verbs: Some(vec!["edit".into()]), ..Default::default() }).unwrap().events;
    let d = &edits[0].docs[0];
    assert_eq!(d.before, first.after);
    assert_eq!((text(&d.before), text(&d.after)), (json!("Absatz eins, überarbeitet"), json!("Absatz eins, final")));
}

// ts: ActivityIndexMindooDB › leaves out documents encrypted with a key the reader does not hold
#[test]
fn without_a_key() {
    let t = tenant();
    let b = second_device(&t);
    t.keys().create(T, "board-only", None).unwrap();
    let (db, other) = (t.open_db("board").unwrap(), b.open_db("board").unwrap());
    let values = |title: &str| json!({ "type": "word", "title": title }).as_object().unwrap().clone();
    db.create_docs(&[NewDoc { key_id: Some("board-only"), values: values("Vorstand"), ..Default::default() }]).unwrap();
    db.create_docs(&[NewDoc { values: values("Alle"), ..Default::default() }]).unwrap();
    pull(&other, &db);
    let titles = |db: &Db| {
        let mut all: Vec<Value> =
            events(&db.activity(text_and_chunks()).unwrap()).into_iter().map(|e| e.fields.unwrap()["title"].clone()).collect();
        all.sort_by_key(|t| t.to_string());
        all
    };
    assert_eq!(titles(&other), [json!("Alle")]);
    assert_eq!(titles(&db), [json!("Alle"), json!("Vorstand")]);
}

// ts: ActivityIndexMindooDB › matches and fires field events on nested fields the summary includes
#[test]
fn fields_in_fields() {
    let t = tenant();
    let db = t.open_db("deals").unwrap();
    db.set_summary_setup(Some(&SummaryConfig::from_json(&json!({ "include": ["deal.status"] })).unwrap())).unwrap();
    let when = |v: Value| {
        let mut w = json!({ "field": "deal.status" });
        w.as_object_mut().unwrap().extend(v.as_object().unwrap().clone());
        w
    };
    let r = rules(json!({ "subjects": [{
        "id": "deal", "match": { "form": "deal" }, "fields": ["subject", "deal.status"],
        "events": [
            { "id": "won", "when": when(json!({ "to": "won" })), "highlight": true },
            { "id": "qualified", "when": when(json!({ "from": "lead", "to": "open" })) },
            { "id": "reopened", "when": when(json!({ "from": "won", "to": "open" })) },
        ],
    }] }));
    let feed = ActivityIndex { session_gap_ms: 0, ..db.activity(r).unwrap() };
    let deal = create(&db, json!({ "form": "deal", "subject": "Rollout", "deal": { "status": "open" } }));
    feed.update().unwrap();
    for status in ["won", "open"] {
        pause();
        db.change(&mut db.get(&deal).unwrap(), &[("deal", json!({ "status": status }))]).unwrap();
        feed.update().unwrap();
    }
    assert_eq!(verbs(&feed), ["create", "edit", "edit", "reopened", "won"]);
    let all = feed.query(&ActivityQuery::default()).unwrap().events;
    let won = all.iter().find(|e| e.verb == "won").unwrap();
    assert_eq!((won.highlight, json!(won.fields)), (true, json!({ "subject": "Rollout", "deal.status": "won" })));
}

// ts: Drafts › lists the draft's changes as an activity feed with the app's rules
#[test]
fn of_a_draft() {
    let t = tenant();
    let live = t.open_db("crm").unwrap();
    let ids: Vec<String> =
        (0..6).map(|i| create(&live, json!({ "type": "deal", "title": format!("Deal {i}"), "stage": "lead", "amount": 10 * i }))).collect();
    let draft = t.create_draft(None).unwrap();
    let db = draft.open_db("crm").unwrap();
    for id in &ids[..2] {
        db.change(&mut db.get(id).unwrap(), &[("stage", json!("won"))]).unwrap();
    }
    let new = create(&db, json!({ "type": "deal", "title": "Draft deal", "stage": "lead", "amount": 1 }));
    let all = events(&db.activity(word_and_deal()).unwrap());
    // Only what the draft changed.
    let subjects: BTreeSet<&String> = all.iter().map(|e| &e.subject_doc_id).collect();
    assert_eq!(subjects, [&new, &ids[0], &ids[1]].into());
    let won: Vec<&ActivityEvent> = all.iter().filter(|e| e.verb == "won").collect();
    assert_eq!(won.iter().map(|e| &e.subject_doc_id).collect::<BTreeSet<_>>(), [&ids[0], &ids[1]].into());
    assert!(won.iter().all(|e| e.highlight && e.fields.as_ref().unwrap()["stage"] == "won"));
    assert_eq!(all.iter().find(|e| e.subject_doc_id == new).unwrap().verb, "create");
    assert_eq!(events(&live.activity(word_and_deal()).unwrap()).len(), 6);
}

#[test]
fn stays_on_disk() {
    let dir = Dir::new("activity");
    let open = || open_in(Some(dir.0.clone()));
    let file = dir.0.join("crm").join("activity.cache");
    let (word, before);
    {
        let t = open();
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let db = t.open_db("crm").unwrap();
        word = create(&db, json!({ "type": "word", "title": "swordfish" }));
        create(&db, json!({ "type": "word", "title": "other" }));
        before = events(&db.activity(text_and_chunks()).unwrap());
        t.save_caches().unwrap();
        assert!(!std::fs::read(&file).unwrap().windows(9).any(|w| w == b"swordfish"));
    }
    let t = open();
    let db = t.open_db("crm").unwrap();
    let feed = db.activity(text_and_chunks()).unwrap();
    assert_eq!(feed.query(&ActivityQuery::default()).unwrap().events, before);
    assert_eq!(feed.update().unwrap(), ActivityUpdate::default());
    // Gone for good, also here.
    db.purge(&word).unwrap();
    drop(feed);
    drop(t);
    let t = open();
    let left = t.open_db("crm").unwrap().activity(text_and_chunks()).unwrap().query(&ActivityQuery::default()).unwrap().events;
    assert_eq!((before.len(), left.len()), (2, 1));
    assert!(left[0].subject_doc_id != word);
}

#[test]
fn a_damaged_file_is_built_again() {
    let dir = Dir::new("activity-damaged");
    let open = || open_in(Some(dir.0.clone()));
    let before = {
        let t = open();
        t.register_user(&people().admin_key, &people().me.to_public(), None).unwrap();
        let db = t.open_db("crm").unwrap();
        for i in 0..100 {
            create(&db, json!({ "type": "word", "title": format!("Document {i}") }));
        }
        let all = ActivityQuery { limit: Some(500), ..Default::default() };
        let feed = db.activity(text_and_chunks()).unwrap();
        feed.update().unwrap();
        let before = feed.query(&all).unwrap().events;
        t.save_caches().unwrap();
        before
    };
    assert_eq!(before.len(), 100);
    damage(&dir.0.join("crm/activity.cache"));
    let t = open();
    let db = t.open_db("crm").unwrap();
    create(&db, json!({ "type": "word", "title": "one more" }));
    let feed = db.activity(text_and_chunks()).unwrap();
    feed.update().unwrap();
    let all = ActivityQuery { limit: Some(500), ..Default::default() };
    if feed.query(&all).is_err() {
        feed.update().unwrap();
    }
    assert_eq!(feed.query(&all).unwrap().events.len(), 101);
}
