//! Searching for words. Counterpart of the TypeScript suites DocumentFullTextIndex,
//! FulltextTable, FulltextSqlQuery and parts of others. What needs no database is with
//! the module's own tests.
mod common;
use common::*;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::Document;
use mindoodb_core::edit::RichTextPatch;
use mindoodb_core::expr::{v, Expr};
use mindoodb_core::files::{Extraction, ExtractionStatus, EXTRACTED_TEXT_MAX};
use mindoodb_core::fulltext::{ExtractionConfig, FullText, TextConfig, TextExtractor, TextSearch, ATTACHMENTS};
use mindoodb_core::lock::Mutex;
use mindoodb_core::query::{query_across, without_sql, Aggregate, Query, QueryError, QueryOptions, QueryResult, SortBy, SortKey, Source};
use mindoodb_core::summary::{Coverage, Progress, SummaryConfig, UpdateOptions};
use mindoodb_core::view::{Column, Order, View, ViewSource};
use mindoodb_core::Tenant;
use serde_json::{json, Map, Value};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

fn values(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}
fn create(db: &Db, v: Value) -> String {
    db.create_docs(&[NewDoc { values: values(v), ..Default::default() }]).unwrap().remove(0).id
}
fn create_as(db: &Db, docs: &[(&str, Value)]) {
    let new: Vec<NewDoc> = docs.iter().map(|(id, v)| NewDoc { id: Some(id), values: values(v.clone()), ..Default::default() }).collect();
    db.create_docs(&new).unwrap();
}
fn change(db: &Db, id: &str, v: Value) {
    let v: Vec<(&str, Value)> = v.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
    db.change(&mut db.get(id).unwrap(), &v).unwrap();
}
fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}
fn found(f: &FullText, s: impl Into<TextSearch>) -> Vec<String> {
    sorted(f.search(&s.into(), None).unwrap().hits.into_iter().map(|h| h.doc_id).collect())
}
fn hits(db: &Db, s: impl Into<TextSearch>) -> Vec<String> {
    found(&db.fulltext().unwrap(), s)
}
/// With the index switched on for everyone.
fn searched<'a>(t: &'a Tenant, id: &str) -> Db<'a> {
    let db = t.open_db(id).unwrap();
    db.set_text_setup(Some(&TextConfig::on())).unwrap();
    db
}
fn not_enabled<T>(r: anyhow::Result<T>) {
    let e = r.err().expect("an error").downcast::<QueryError>().expect("a query error");
    assert_eq!(e.code, Some("fulltext-not-enabled"));
    assert!(e.message.contains("not enabled"), "{e}");
}
fn open_dir(dir: &Dir) -> Tenant {
    open_in(Some(PathBuf::from(&dir.0)))
}
fn new_in(dir: &Dir) -> Tenant {
    let t = open_dir(dir);
    t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
    t
}
/// Brings the index up to date and tells how many documents were read for it.
fn read_by(f: &FullText) -> usize {
    let read = Cell::new(0);
    let progress = |p: Progress| {
        if p.what == "fulltext" {
            read.set(p.processed);
        }
        true
    };
    f.update_with(&UpdateOptions { progress: Some(&progress), ..Default::default() }).unwrap();
    read.get()
}

// ---- the index

// ts: DocumentFullTextIndex › stays empty while disabled (default config)
// ts: DocumentFullTextIndex › throws fulltext-not-enabled without an enabled index
// ts: DocumentFullTextIndex › propagates MindooQueryError code through db.query
// ts: DocumentFullTextIndex › throws fulltext-not-enabled when the view has a text clause without an enabled index
// ts: DocumentFullTextIndex › stays inactive at open when the setup document does not enable it
#[test]
fn only_if_someone_wants_it() {
    let t = tenant();
    let db = t.open_db("notes").unwrap();
    create(&db, json!({ "body": "searchable text" }));
    let f = db.fulltext().unwrap();
    f.update().unwrap();
    assert!(f.is_empty().unwrap() && !f.is_enabled().unwrap());
    not_enabled(f.search(&"searchable".into(), None));
    not_enabled(db.search("searchable"));
    not_enabled(db.query(&Query::default().text("searchable")));
    not_enabled(db.query_with(&Query::default().text("searchable"), &QueryOptions { full_scan: true, ..Default::default() }));
    not_enabled(db.aggregate(&Aggregate { group_by: vec!["body".into()], text: Some("searchable".into()), ..Default::default() }));
    let mut view = View::of([Column::sorted("body", Order::Ascending)]).from(ViewSource::from(&db).text("anything")).build().unwrap();
    not_enabled(view.update());
}

// ts: DocumentFullTextIndex › builds from the changefeed and maintains entries incrementally
// ts: DocumentFullTextIndex › removes deleted documents (tombstones) and purged documents
// ts: DocumentFullTextIndex › a search arriving during a run also sees documents written meanwhile
#[test]
fn follows_the_documents() {
    let t = tenant();
    let db = t.open_db("notes").unwrap();
    let one = create(&db, json!({ "title": "Invoice March", "body": "Total is 100 EUR" }));
    let two = create(&db, json!({ "title": "Meeting notes", "body": "Discussed the roadmap" }));
    let f = db.fulltext_with(TextConfig::on()).unwrap();
    let r = f.search(&"roadmap".into(), None).unwrap();
    assert_eq!((r.doc_ids(), r.coverage, f.len().unwrap()), (vec![two.as_str()], Coverage::Full, 2));
    change(&db, &one, json!({ "body": "Total is 200 EUR, roadmap attached" }));
    let three = create(&db, json!({ "title": "Roadmap 2027" }));
    assert_eq!(read_by(&f), 2);
    assert_eq!(found(&f, "roadmap"), sorted(vec![one.clone(), two.clone(), three.clone()]));
    assert_eq!(read_by(&f), 0);
    db.delete(&one).unwrap();
    assert_eq!(found(&f, "roadmap"), sorted(vec![two.clone(), three.clone()]));
    db.undelete(&one).unwrap();
    assert_eq!(found(&f, "200"), std::slice::from_ref(&one));
    db.delete(&one).unwrap();
    f.update().unwrap();
    f.remove(&two).unwrap();
    assert_eq!((f.len().unwrap(), found(&f, "discussed")), (1, vec![]));
    // Written while documents are read.
    f.reset().unwrap();
    let late = RefCell::new(None);
    let progress = |_: Progress| {
        late.borrow_mut().get_or_insert_with(|| create(&db, json!({ "body": "late roadmap" })));
        true
    };
    f.update_with(&UpdateOptions { batch: 1, progress: Some(&progress), until: None }).unwrap();
    assert_eq!(found(&f, "roadmap"), sorted(vec![two, three, late.take().unwrap()]));
}

#[test]
fn stops_and_goes_on() {
    let t = tenant();
    let db = t.open_db("notes").unwrap();
    (0..10).for_each(|i| _ = create(&db, json!({ "body": format!("note {i}") })));
    let f = db.fulltext_with(TextConfig::on()).unwrap();
    let stop = |p: Progress| p.what != "fulltext" || p.processed < 4;
    assert!(!f.update_with(&UpdateOptions { batch: 2, progress: Some(&stop), until: None }).unwrap());
    assert_eq!((f.len().unwrap(), f.coverage()), (4, Coverage::Rebuilding));
    assert_eq!(read_by(&f), 6);
    assert_eq!((f.len().unwrap(), f.coverage()), (10, Coverage::Full));
}

// ts: DocumentFullTextIndex › persists to cache and restores without reprocessing the feed
// ts: DocumentFullTextIndex › schedules a rebuild on restore when the config fingerprint differs
// ts: DocumentFullTextIndex › rejects payloads with a different language
// ts: FulltextHtml › does not trust a stored position without its content
#[test]
fn is_there_after_a_restart() {
    let dir = Dir::new("text-restart");
    let file = dir.0.join("notes/fulltext.cache");
    let one = {
        let t = new_in(&dir);
        let db = t.open_db("notes").unwrap();
        let one = create(&db, json!({ "body": "persistent content" }));
        create(&db, json!({ "body": "more persistent words" }));
        assert_eq!(read_by(&db.fulltext_with(TextConfig::on()).unwrap()), 2);
        t.save_caches().unwrap();
        let sealed = std::fs::read(&file).unwrap();
        assert!(!sealed.windows(10).any(|w| w == b"persistent"));
        one
    };
    let again = |c: TextConfig| {
        let t = open_dir(&dir);
        let db = t.open_db("notes").unwrap();
        let f = db.fulltext_with(c).unwrap();
        let read = read_by(&f);
        assert_eq!((f.len().unwrap(), f.coverage()), (2, Coverage::Full));
        assert_eq!(found(&f, "content"), std::slice::from_ref(&one));
        read
    };
    assert_eq!(again(TextConfig::on()), 0);
    assert_eq!(again(TextConfig { language: "de".into(), ..TextConfig::on() }), 2);
    // Without the summary it does not know what it has.
    let summary = dir.0.join("notes/summary.cache");
    let kept = std::fs::read(&summary).unwrap();
    std::fs::remove_file(&summary).unwrap();
    assert_eq!(again(TextConfig::on()), 2);
    std::fs::write(&summary, kept).unwrap();
    std::fs::write(&file, b"broken").unwrap();
    assert_eq!(again(TextConfig::on()), 2);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(again(TextConfig::on()), 2);
}

// ts: DocumentFullTextIndex › keeps changes made during a flush dirty for the next flush
#[test]
fn written_while_it_is_saved() {
    let dir = Dir::new("text-saving");
    {
        let t = new_in(&dir);
        let db = t.open_db("notes").unwrap();
        let f = db.fulltext_with(TextConfig::on()).unwrap();
        create(&db, json!({ "body": "word start" }));
        f.update().unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            let saving = s.spawn(|| {
                let mut times = 0;
                while !done.load(std::sync::atomic::Ordering::SeqCst) {
                    f.save().unwrap();
                    times += 1;
                }
                times
            });
            for i in 0..40 {
                create(&db, json!({ "body": format!("word number{i}") }));
                f.update().unwrap();
            }
            done.store(true, std::sync::atomic::Ordering::SeqCst);
            assert!(saving.join().unwrap() > 0);
        });
        f.save().unwrap();
    }
    let t = open_dir(&dir);
    let f = t.open_db("notes").unwrap().fulltext_with(TextConfig::on()).unwrap();
    assert_eq!(read_by(&f), 0);
    assert_eq!((found(&f, "word").len(), found(&f, "number39").len()), (41, 1));
}

// ts: DocumentFullTextIndex › re-indexes after a runtime config change (backfill)
// ts: DocumentFullTextIndex › a config change during a backfill restarts it, so earlier documents are re-indexed
// ts: FulltextTable › indexes everything again after a configuration change
#[test]
fn another_configuration() {
    let t = tenant();
    let db = t.open_db("notes").unwrap();
    let ids: Vec<String> = ["first", "second", "third"]
        .iter()
        .map(|n| create(&db, json!({ "title": format!("{n} title"), "body": format!("kiwi {n}") })))
        .collect();
    let f = db.fulltext_with(TextConfig::on()).unwrap();
    assert_eq!(found(&f, "kiwi"), sorted(ids.clone()));
    f.set_config(TextConfig::on().including(&["title"]));
    assert_eq!((found(&f, "kiwi"), found(&f, "title").len(), f.coverage()), (vec![], 3, Coverage::Full));
    f.reset().unwrap();
    let progress = |p: Progress| {
        if p.what == "fulltext" && p.processed == 1 {
            f.set_config(TextConfig::on().including(&["body"]));
        }
        true
    };
    f.update_with(&UpdateOptions { batch: 1, progress: Some(&progress), until: None }).unwrap();
    assert_eq!((found(&f, "kiwi"), found(&f, "title"), f.coverage()), (sorted(ids), vec![], Coverage::Full));
}

// ts: DocumentFullTextIndex › extracts rich-text field content (Automerge spans)
#[test]
fn formatted_text() {
    let t = tenant();
    let db = searched(&t, "notes");
    let mut doc = db.create(None, &[("title", json!("Rich text doc"))]).unwrap();
    let patch = json!({ "path": ["content"], "spans": [
        { "type": "block", "value": { "type": { "type": "immutableString", "value": "paragraph" } } },
        { "type": "text", "value": "The quick brown fox jumps over the lazy dog." },
        { "type": "block", "value": { "type": { "type": "immutableString", "value": "paragraph" } } },
        { "type": "text", "value": "Next", "marks": { "bold": true } },
    ] });
    db.update(&mut doc, serde_json::from_value::<RichTextPatch>(patch).unwrap()).unwrap();
    for q in ["quick fox", "dog next"] {
        assert_eq!(hits(&db, q), [doc.id.clone()]);
    }
    assert_eq!(hits(&db, "paragraph"), Vec::<String>::new());
    // A date is no text.
    create(&db, json!({ "at": mindoodb_core::value::timestamp(1_800_000_000_000), "n": 2027 }));
    assert_eq!(hits(&db, "2027"), Vec::<String>::new());
}

// ---- files

fn with_file(db: &Db, content: &str, name: &str, mime: &str) -> (Document, String) {
    let mut doc = db.create(None, &[("title", json!("Doc with attachment"))]).unwrap();
    let mut id = String::new();
    db.edit(&mut doc, |d| {
        id = d.add_attachment(name, mime, content.as_bytes())?.attachment_id;
        Ok(())
    })
    .unwrap();
    (doc, id)
}
fn extracted(db: &Db, (doc, id): &(Document, String), e: Extraction) {
    db.edit(&mut db.get(&doc.id).unwrap(), |d| d.set_extracted_text(id, e.clone())).unwrap();
}
fn text(s: &str) -> Extraction {
    Extraction { text: Some(s.into()), ..Default::default() }
}
/// Reads text files, and remembers what it read.
#[derive(Default)]
struct Texts(Mutex<Vec<String>>);
impl TextExtractor for Texts {
    fn supports(&self, mime_type: &str, _: &str) -> bool {
        mime_type == "text/plain"
    }
    fn extract(&self, bytes: &[u8], _: &str, name: &str) -> anyhow::Result<Option<String>> {
        anyhow::ensure!(name != "broken.txt", "broken");
        let text = String::from_utf8(bytes.to_vec())?;
        self.0.lock().unwrap().push(text.clone());
        Ok(Some(text))
    }
}

// ts: DocumentFullTextIndex › indexes attachment text through registered extractors
// ts: DocumentFullTextIndex › suppresses extractor runs for attachments with a persisted result or marker
#[test]
fn text_from_files() {
    let t = tenant();
    let db = t.open_db("files").unwrap();
    let plain = "text/plain";
    let stored = with_file(&db, "payload one", "a.txt", plain);
    let failed = with_file(&db, "payload two", "b.txt", plain);
    let new = with_file(&db, "extractor should read this cucumber", "c.txt", plain);
    with_file(&db, "cucumber", "broken.txt", plain);
    with_file(&db, "cucumber", "image.png", "image/png");
    extracted(&db, &stored, text("persisted mango text"));
    extracted(&db, &failed, Extraction { status: Some(ExtractionStatus::Failed), ..Default::default() });
    let texts = Arc::new(Texts::default());
    db.add_text_extractor(texts.clone()).unwrap();
    let f = db.fulltext_with(TextConfig::on()).unwrap();
    assert_eq!((found(&f, "mango"), found(&f, "cucumber")), (vec![stored.0.id.clone()], vec![]));
    f.set_config(TextConfig { attachments: true, ..TextConfig::on() });
    assert_eq!((found(&f, "mango"), found(&f, "cucumber")), (vec![stored.0.id.clone()], vec![new.0.id.clone()]));
    assert_eq!(found(&f, "payload"), Vec::<String>::new());
    assert_eq!(*texts.0.lock().unwrap(), ["extractor should read this cucumber"]);
    assert_eq!(found(&f, TextSearch::of("cucumber").fields(&[ATTACHMENTS])), std::slice::from_ref(&new.0.id));
    assert_eq!(found(&f, TextSearch::of("cucumber").fields(&["title"])), Vec::<String>::new());
}

/// Files that no extractor in here can read are for the app, once each.
#[test]
fn text_from_the_app() {
    let t = tenant();
    let db = t.open_db("files").unwrap();
    let plain = "text/plain";
    let scan = with_file(&db, "bytes one", "a.pdf", "application/pdf");
    let photo = with_file(&db, "bytes two", "b.png", "image/png");
    with_file(&db, "cucumber", "c.txt", plain);
    let stored = with_file(&db, "bytes three", "d.pdf", "application/pdf");
    extracted(&db, &stored, text("persisted mango text"));
    db.add_text_extractor(Arc::new(Texts::default())).unwrap();
    let f = db.fulltext_with(TextConfig::on()).unwrap();
    let unread =
        |after: &str, limit| -> Vec<String> { f.unread_files(after, limit).unwrap().into_iter().map(|u| u.attachment_id).collect() };
    assert_eq!(unread("", 9), Vec::<String>::new());
    f.set_config(TextConfig { attachments: true, ..TextConfig::on() });
    let mut both = [scan.1.clone(), photo.1.clone()];
    both.sort();
    assert_eq!(unread("", 9), both);
    assert_eq!((unread("", 1), unread(&both[0], 1), unread(&both[1], 1)), (vec![both[0].clone()], vec![both[1].clone()], vec![]));

    f.take_file_text(&scan.1, Some("a zucchini in a scan")).unwrap();
    f.take_file_text(&photo.1, None).unwrap();
    f.take_file_text("nothing", Some("lost")).unwrap();
    assert_eq!(unread("", 9), Vec::<String>::new());
    let of = |field: &str| found(&f, TextSearch::of("zucchini").fields(&[field]));
    assert_eq!((of(ATTACHMENTS), of("title")), (vec![scan.0.id.clone()], vec![]));

    // It stays when something else in the document changes, and is gone with the file.
    db.edit(&mut db.get(&scan.0.id).unwrap(), |d| d.set("title", "Changed")).unwrap();
    assert_eq!((found(&f, "changed"), found(&f, "zucchini")), (vec![scan.0.id.clone()], vec![scan.0.id.clone()]));
    db.edit(&mut db.get(&scan.0.id).unwrap(), |d| d.remove_attachment(&scan.1)).unwrap();
    assert_eq!((found(&f, "changed"), found(&f, "zucchini")), (vec![scan.0.id.clone()], vec![]));
    // A new index starts from the beginning.
    f.reset().unwrap();
    assert_eq!(unread("", 9), [photo.1]);
}

// ts: DocumentFullTextIndex › persists the result at the attachment entry and indexes it without extractors
// ts: DocumentFullTextIndex › clears a persisted result with text: null
// ts: DocumentFullTextIndex › caps persisted text and validates the attachment id and callback context
// ts: DocumentFullTextIndex › projects hasExtractedText (but never the text) into the summary attachment info
#[test]
fn text_stored_with_files() {
    let t = tenant();
    let db = searched(&t, "files");
    let file = with_file(&db, "binary image bytes", "scan.png", "image/png");
    let read = || db.get(&file.0.id).unwrap().attachments().unwrap().remove(0);
    let e = Extraction { engine: Some("test-ocr@1:deu+eng".into()), ..text("OCR found the word aardvark in this scan") };
    extracted(&db, &file, e);
    let a = read();
    assert_eq!(a.extracted_text.as_deref(), Some("OCR found the word aardvark in this scan"));
    assert_eq!((a.extraction_status, a.extraction_engine.as_deref()), (Some(ExtractionStatus::Done), Some("test-ocr@1:deu+eng")));
    assert!(a.extracted_at.is_some());
    assert_eq!(hits(&db, "aardvark"), std::slice::from_ref(&file.0.id));
    assert_eq!(hits(&db, TextSearch::of("aardvark").fields(&[ATTACHMENTS])).len(), 1);
    let row = db.query(&Query::default().text("aardvark")).unwrap().rows.remove(0);
    let info = &row.fields["_attachments"][0];
    assert_eq!((&info["hasExtractedText"], &info["extractedText"]), (&json!(true), &Value::Null));

    extracted(&db, &file, Extraction::default());
    let a = read();
    assert_eq!((a.extracted_text, a.extraction_status, a.extraction_engine, a.extracted_at), (None, None, None, None));
    assert_eq!(hits(&db, "aardvark"), Vec::<String>::new());

    extracted(&db, &file, text(&"x".repeat(EXTRACTED_TEXT_MAX + 500)));
    assert_eq!(read().extracted_text.unwrap().len(), EXTRACTED_TEXT_MAX);
    let wrong = db.edit(&mut db.get(&file.0.id).unwrap(), |d| d.set_extracted_text("no-such-attachment", text("y")));
    assert!(why(wrong).contains("not found"));
}

// ---- the setup document

// ts: DocumentFullTextIndex › roundtrips through the setup document, idempotently
// ts: DocumentFullTextIndex › sanitizes unknown fields and invalid values
#[test]
fn how_apps_read_files() {
    let t = tenant();
    let db = t.open_db("notes").unwrap();
    assert_eq!(db.extraction_setup().unwrap(), None);
    let c = ExtractionConfig { enabled: true, languages: vec!["deu".into(), "eng".into()], ..Default::default() };
    db.set_extraction_setup(Some(&c)).unwrap();
    assert_eq!(db.extraction_setup().unwrap().as_ref(), Some(&c));
    let entries = || db.store().doc_metas("dbsetup").unwrap().len();
    let before = entries();
    db.set_extraction_setup(Some(&c)).unwrap();
    assert_eq!(entries(), before);
    db.set_extraction_setup(None).unwrap();
    assert_eq!(db.extraction_setup().unwrap(), None);
    let v = json!({
        "enabled": true, "languages": ["deu", 42], "mimeTypes": ["image/", ""], "maxCharsPerAttachment": 5000.9, "bogus": "dropped",
    });
    db.change(&mut db.get("dbsetup").unwrap(), &[("extractionSetup", v)]).unwrap();
    let clean = json!({ "enabled": true, "languages": ["deu"], "mimeTypes": ["image/"], "maxCharsPerAttachment": 5000 });
    assert_eq!(serde_json::to_value(db.extraction_setup().unwrap()).unwrap(), clean);
}

// ts: DocumentFullTextIndex › round-trips the config via setFulltextSetup/getFulltextSetup
// ts: DocumentFullTextIndex › setFulltextSetup is a no-op write when the config is unchanged
// ts: DocumentFullTextIndex › seeds the config from the setup document when none is passed in code
// ts: DocumentFullTextIndex › applies setup-document changes through the changefeed with a rebuild
// ts: DocumentFullTextIndex › keeps the setup document itself out of the index
// ts: DocumentFullTextIndex › db.searchText() works end-to-end via getFullTextIndex
// ts: DocumentFullTextIndex › activates the index at open when the setup document enables it
// ts: DocumentFullTextIndex › stays inactive when the open disabled autoIndexing
#[test]
fn the_setup_document() {
    let t = tenant();
    let db = t.open_db("notes").unwrap();
    assert_eq!(db.text_setup().unwrap(), None);
    let german = TextConfig { language: "de".into(), ..TextConfig::on().including(&["body"]) };
    db.set_text_setup(Some(&german)).unwrap();
    assert_eq!(db.text_setup().unwrap().as_ref(), Some(&german));
    let entries = || db.store().doc_metas("dbsetup").unwrap().len();
    let before = entries();
    db.set_text_setup(Some(&german)).unwrap();
    assert_eq!(entries(), before);
    db.set_text_setup(Some(&TextConfig { language: "en".into(), ..german })).unwrap();
    assert_eq!(db.text_setup().unwrap().unwrap().language, "en");
    db.set_text_setup(None).unwrap();
    assert_eq!(db.text_setup().unwrap(), None);
    db.set_text_setup(None).unwrap();

    let one = create(&db, json!({ "title": "only title", "body": "searchable body" }));
    db.set_text_setup(Some(&TextConfig::on())).unwrap();
    let f = db.fulltext().unwrap();
    // Nothing is read before someone asks.
    assert!(f.is_empty().unwrap() && f.is_enabled().unwrap());
    let r = db.search("searchable").unwrap();
    assert_eq!((r.doc_ids(), r.coverage, f.len().unwrap()), (vec![one.as_str()], Coverage::Full, 1));
    assert_eq!(hits(&db, "enabled"), Vec::<String>::new());
    db.set_text_setup(Some(&TextConfig::on().including(&["title"]))).unwrap();
    assert_eq!((hits(&db, "searchable"), hits(&db, "title")), (vec![], vec![one]));
    db.delete("dbsetup").unwrap();
    not_enabled(db.search("title"));
    assert!(f.is_empty().unwrap());
}

// ts: FulltextHtml › finds mail by its visible text through the setup document
#[test]
fn mail() {
    let t = tenant();
    let db = t.open_db("mail").unwrap();
    let c = TextConfig::on().including(&["subject", "htmlBody|textBody"]).html(&["htmlBody", "textBody"]);
    db.set_text_setup(Some(&c)).unwrap();
    let html = "<div style=\"display:none\">geheim</div><p>Unsere Listen<b>preise</b> steigen</p>";
    let one = create(&db, json!({ "subject": "Konditionen", "htmlBody": html, "textBody": "Alternative" }));
    for q in ["listenpreise steigen", "konditionen"] {
        assert_eq!(hits(&db, q), std::slice::from_ref(&one));
    }
    for q in ["geheim", "div", "alternative"] {
        assert_eq!(hits(&db, q), Vec::<String>::new());
    }
}

// ts: FulltextHtml › keeps no index in memory above the limit, and builds it below
#[test]
fn too_many_documents() {
    let t = tenant();
    let db = t.open_db("mail").unwrap();
    let limit = |max_memory_documents| {
        let c = TextConfig { max_memory_documents, ..TextConfig::on().including(&["subject"]) };
        db.set_text_setup(Some(&c)).unwrap();
    };
    limit(2);
    create(&db, json!({ "subject": "eins" }));
    assert_eq!(hits(&db, "eins").len(), 1);
    // The setup document counts.
    create(&db, json!({ "subject": "zwei" }));
    not_enabled(db.search("eins"));
    not_enabled(db.query(&Query::default().text("eins")));
    assert!(db.fulltext().unwrap().is_empty().unwrap());
    limit(10);
    assert_eq!((hits(&db, "eins").len(), hits(&db, "zwei").len()), (1, 1));
}

// ts: FulltextHtml › removes the persisted index as well
// ts: FulltextHtml › does not limit an index kept in SQLite
#[test]
fn a_file_has_room_for_all_until_nobody_wants_it() {
    let dir = Dir::new("text-limit");
    let file = dir.0.join("mail/fulltext.cache");
    let t = new_in(&dir);
    let db = t.open_db("mail").unwrap();
    let setup = |c: TextConfig| db.set_text_setup(Some(&c)).unwrap();
    let on = TextConfig { max_memory_documents: 2, ..TextConfig::on().including(&["subject"]) };
    setup(on.clone());
    for s in ["eins", "zwei", "drei"] {
        create(&db, json!({ "subject": s }));
    }
    assert_eq!((hits(&db, "eins").len(), hits(&db, "drei").len()), (1, 1));
    assert!(file.exists());
    setup(TextConfig { enabled: false, ..on.clone() });
    not_enabled(db.search("eins"));
    let left = || std::fs::read_dir(file.parent().unwrap()).unwrap().any(|e| e.unwrap().file_name().to_str().unwrap().contains("fulltext"));
    assert!(db.fulltext().unwrap().is_empty().unwrap() && !left());
    t.save_caches().unwrap();
    assert!(!left());
    setup(on);
    assert_eq!((hits(&db, "eins").len(), hits(&db, "zwei").len()), (1, 1));
    assert!(file.exists());
}

/// Damage inside of the file is found when that part is read. It is built again.
#[test]
fn a_damaged_file_is_built_again() {
    let dir = Dir::new("text-damaged");
    let file = dir.0.join("notes/fulltext.cache");
    {
        let t = new_in(&dir);
        let db = t.open_db("notes").unwrap();
        let docs: Vec<_> = (0..500)
            .map(|i| json!({ "body": format!("note number{i} {}", (0..20).map(|w| format!("w{i}x{w} ")).collect::<String>()) }))
            .collect();
        docs.into_iter().for_each(|d| _ = create(&db, d));
        db.fulltext_with(TextConfig::on()).unwrap().update().unwrap();
        t.save_caches().unwrap();
    }
    damage(&file);
    let t = open_dir(&dir);
    let db = t.open_db("notes").unwrap();
    let f = db.fulltext_with(TextConfig::on()).unwrap();
    if f.search(&"note".into(), None).is_err() {
        f.update().unwrap();
    }
    assert_eq!((f.len().unwrap(), found(&f, "note").len(), found(&f, "number77").len()), (500, 500, 1));
}

// ts: FulltextTable › indexes, searches, follows changes and restores without indexing again
#[test]
fn a_mailbox() {
    let dir = Dir::new("text-mailbox");
    let expected = ["d1", "d4", "d7"];
    {
        let t = new_in(&dir);
        let db = searched(&t, "mail");
        create_as(
            &db,
            &[
                ("d1", json!({ "subject": "Quarterly report draft", "body": "Revenue grew in the north region. Müller signs off." })),
                ("d2", json!({ "subject": "Lunch on Friday", "body": "Pizza or sushi? The report can wait." })),
                ("d3", json!({ "subject": "Straße und Brücke", "body": "Die Brücke über die Straße wird gesperrt." })),
                ("d4", json!({ "subject": "東京の会議", "body": "会議は明日です。Report attached." })),
                ("d5", json!({ "subject": "C++ build fails", "body": "The build of c++ module fails on ARM." })),
                ("d6", json!({ "subject": "RE: Quarterly report", "body": "Approved. MÜLLER" })),
                ("d7", json!({ "title": "Only a title field", "body": "nothing about reports here" })),
            ],
        );
        assert_eq!(hits(&db, "report"), ["d1", "d2", "d4", "d6", "d7"]);
        change(&db, "d2", json!({ "body": "Pizza only." }));
        db.delete("d6").unwrap();
        assert_eq!(hits(&db, "report"), expected);
        assert_eq!(db.query(&Query::default().text("brücke")).unwrap().doc_ids(), ["d3"]);
        t.save_caches().unwrap();
    }
    let t = open_dir(&dir);
    let db = t.open_db("mail").unwrap();
    let f = db.fulltext().unwrap();
    assert_eq!(read_by(&f), 0);
    assert_eq!((found(&f, "report"), f.len().unwrap()), (expected.map(String::from).to_vec(), 6));
}

// ---- queries

fn is(field: &str, value: &str) -> Expr {
    v::eq(v::field(field), value)
}
fn by_score(descending: bool) -> SortKey {
    SortKey { by: SortBy::TextScore, descending }
}

// ts: DocumentFullTextIndex › combines text clause and filter, sorted by textScore by default
// ts: DocumentFullTextIndex › supports explicit textScore sort keys and field-restricted matching
#[test]
fn queries() {
    let t = tenant();
    let db = searched(&t, "articles");
    let one = create(&db, json!({ "type": "article", "body": "solar power and solar panels, solar everywhere" }));
    let two = create(&db, json!({ "type": "article", "body": "a single mention of solar" }));
    create(&db, json!({ "type": "note", "body": "solar solar solar" }));
    create(&db, json!({ "type": "article", "body": "wind energy only" }));
    let q = Query::of(is("type", "article")).text("solar");
    let r = db.query(&q).unwrap();
    assert_eq!((r.doc_ids(), r.total), (vec![one.as_str(), two.as_str()], 2));
    assert!(r.rows[0].text_score.unwrap() > r.rows[1].text_score.unwrap() && r.rows[1].text_score.unwrap() > 0.0);
    let up = db.query(&q.clone().sorted([by_score(false)])).unwrap();
    assert_eq!(up.doc_ids(), [two.as_str(), one.as_str()]);
    // The documents themselves give the same rows.
    let scan = db.query_with(&q, &QueryOptions { full_scan: true, ..Default::default() }).unwrap();
    let scores = |r: &QueryResult| r.rows.iter().map(|r| (r.doc_id.clone(), r.text_score)).collect::<Vec<_>>();
    assert_eq!((scores(&scan), scan.coverage), (scores(&r), Coverage::FullScan));

    let a = Aggregate { group_by: vec!["type".into()], text: Some("solar".into()), ..Default::default() };
    let r = db.aggregate(&a).unwrap();
    assert_eq!((r.total, r.groups.iter().map(|g| g.count).collect::<Vec<_>>()), (3, vec![2, 1]));

    let one = create(&db, json!({ "title": "budget report", "body": "nothing here" }));
    let two = create(&db, json!({ "title": "unrelated", "body": "budget budget budget" }));
    assert_eq!(db.query(&Query::default().text(TextSearch::of("budget").fields(&["title"]))).unwrap().doc_ids(), [one.as_str()]);
    let both = db.query(&Query::default().text("budget")).unwrap();
    assert_eq!(sorted(both.doc_ids().iter().map(|i| i.to_string()).collect()), sorted(vec![one, two]));
}

#[test]
fn queries_from_json() {
    let t = tenant();
    let db = searched(&t, "articles");
    create_as(
        &db,
        &[("a", json!({ "body": "invoice", "n": 1 })), ("b", json!({ "body": "offer", "n": 1 })), ("c", json!({ "body": "x" }))],
    );
    let ask = |v: Value| db.query(&Query::from_json(&v, &|_| Ok(db.clone())).unwrap()).unwrap().doc_ids().join(" ");
    assert_eq!(ask(json!({ "text": { "query": "inv" } })), "a");
    assert_eq!(ask(json!({ "text": { "query": "inv", "prefix": false } })), "");
    assert_eq!(ask(json!({ "text": { "query": "invoise", "fuzzy": true, "fields": ["body"] } })), "a");
    assert_eq!(ask(json!({ "text": { "query": "invoise", "fuzzy": 1 } })), "a");
    assert_eq!(ask(json!({ "text": { "query": "invoise", "fuzzy": false } })), "");
    assert_eq!(ask(json!({ "text": { "query": "invoice offer", "combineWith": "OR" }, "sortBy": [{ "field": "n" }] })), "a b");
    let a = json!({ "groupBy": ["n"], "text": { "query": "invoice offer", "combineWith": "OR" } });
    assert_eq!(db.aggregate(&Aggregate::from_json(&a).unwrap()).unwrap().total, 2);
    for wrong in [json!({ "text": {} }), json!({ "text": { "query": "a", "combineWith": "XOR" } }), json!({ "text": { "query": 1 } })] {
        assert!(Query::from_json(&wrong, &|_| Ok(db.clone())).is_err(), "{wrong}");
    }
}

// ts: DocumentFullTextIndex › delivers live query updates when new documents match the text clause
#[test]
fn live() {
    let t = tenant();
    let db = searched(&t, "articles");
    create(&db, json!({ "body": "first matching quasar" }));
    let mut live = db.query_live(Query::default().text("quasar"));
    let soon = Duration::from_secs(20);
    assert_eq!(live.next(soon).unwrap().unwrap().total, 1);
    create(&db, json!({ "body": "something else" }));
    assert!(live.next(Duration::from_millis(50)).unwrap().is_none());
    create(&db, json!({ "body": "second quasar sighting" }));
    assert_eq!(live.next(soon).unwrap().unwrap().total, 2);
}

#[test]
fn several_databases() {
    let t = tenant();
    let (a, b) = (searched(&t, "one"), searched(&t, "two"));
    create_as(&a, &[("a1", json!({ "body": "apple" })), ("a2", json!({ "body": "pear" }))]);
    create_as(&b, &[("b1", json!({ "body": "apple pie" })), ("b2", json!({ "body": "pear" }))]);
    let q = Query::default().text("apple").sorted([SortKey::up("body")]);
    let ask = |other: Option<TextSearch>| {
        let sources = [Source::from(&a), Source { text: other, ..Source::from(&b) }];
        let r = query_across(&sources, &q, &UpdateOptions::default()).unwrap();
        assert!(r.rows.iter().all(|r| r.text_score.is_some()));
        r.doc_ids().join(" ")
    };
    assert_eq!((ask(None), ask(Some("pear".into()))), ("a1 b1".into(), "a1 b2".into()));
}

fn mails(t: &Tenant, count: usize) -> Db<'_> {
    const WORDS: [&str; 10] = ["report", "budget", "meeting", "Müller", "Straße", "invoice", "lunch", "travel", "Rechnung", "Bericht"];
    const FOLDERS: [&str; 5] = ["Inbox", "Archiv", "Ärger", "Zebra", ""];
    let db = searched(t, "mail");
    let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let indexes = vec![list(&["folder", "amount"]), list(&["subject"]), list(&["amount"]), list(&["_lastModified"])];
    db.summary_with(SummaryConfig { indexes, ..Default::default() }).unwrap();
    let mail = |i: usize| {
        let more = if i.is_multiple_of(4) { "report report" } else { "" };
        json!({
            "subject": format!("{} {}", WORDS[(i * 5) % 10], i % 13),
            "body": format!("{} {} {} {more} note {i}", WORDS[i % 10], WORDS[(i * 7) % 10], WORDS[(i * 3 + 1) % 10]),
            "folder": FOLDERS[i % 5],
            "amount": (i * 37) % 101,
        })
    };
    let ids: Vec<String> = (0..count).map(|i| format!("{}_{i:04}", if i.is_multiple_of(2) { "a" } else { "b" })).collect();
    create_as(&db, &ids.iter().enumerate().map(|(i, id)| (id.as_str(), mail(i))).collect::<Vec<_>>());
    db
}
/// The answer of SQL, after it was compared with the one that was evaluated.
fn asked(db: &Db, q: &Query) -> QueryResult {
    without_sql(true);
    let evaluated = db.query_with(&q.clone(), &QueryOptions::default());
    without_sql(false);
    let sql = db.query_with(q, &QueryOptions::default()).unwrap();
    assert_eq!(sql, evaluated.unwrap(), "{q:?}");
    sql
}
// ts: FulltextSqlQuery › answers text queries like the JavaScript path, paged and unpaged, and in SQL
#[test]
fn pages_of_text_queries() {
    let t = tenant();
    let db = mails(&t, 300);
    let q = |s: TextSearch| Query::default().text(s);
    let of = TextSearch::of;
    let folder = |name: &str| Query::of(is("folder", name)).text("report");
    let queries = [
        q(of("report")),
        q(of("report")).sorted([SortKey::down("amount")]),
        folder("Inbox"),
        folder("Archiv").sorted([SortKey::up("subject")]),
        q(of("report budget")),
        q(of("report budget").any()).sorted([by_score(false), SortKey::up("amount")]),
        q(of("rep")),
        q(of("report").whole_words()),
        q(of("müller")).sorted([SortKey::down("_lastModified")]),
        q(of("report").fields(&["subject"])),
        q(of("report").fields(&["unknown"])),
        q(of("   ")),
        q(of("nothingmatches")),
        Query::of(v::contains(v::field("subject"), "eet")).text("report").sorted([SortKey::up("amount")]),
        q(of("report")).sorted([SortKey::by(v::field("amount"))]),
        Query { id_prefixes: vec!["a".into()], ..q(of("invoice")).sorted([SortKey::up("subject")]) },
    ];
    let mut totals = vec![];
    for q in queries {
        let all = asked(&db, &q);
        totals.push(all.total);
        for (limit, offset) in [(1, 0), (7, 0), (5, 3), (50, 0), (0, 0)] {
            let page = asked(&db, &Query { limit: Some(limit), offset, ..q.clone() });
            assert_eq!((page.rows, page.total), (all.rows.iter().skip(offset).take(limit).cloned().collect(), all.total), "{q:?}");
        }
        let (mut after, mut rows) = (None, vec![]);
        for _ in 0..8 {
            let page = asked(&db, &Query { limit: Some(11), after, ..q.clone() });
            rows.extend(page.rows);
            after = page.next_cursor;
            if after.is_none() {
                break;
            }
        }
        assert_eq!(rows[..], all.rows[..rows.len()]);
        assert!(after.is_some() || rows.len() == all.rows.len());
    }
    assert!(totals[0] > 50 && totals[10..13] == [0, 0, 0] && totals.iter().filter(|n| **n > 0).count() >= 12, "{totals:?}");
}
// ts: FulltextSqlQuery › follows changes and deletions
#[test]
fn text_queries_after_changes() {
    let t = tenant();
    let db = mails(&t, 120);
    asked(&db, &Query::default().text("report"));
    change(&db, "a_0002", json!({ "body": "report report report report", "subject": "report" }));
    change(&db, "a_0004", json!({ "body": "nothing here", "subject": "nothing" }));
    db.delete("a_0008").unwrap();
    for q in [Query::default().text("report"), Query::default().text("report").sorted([SortKey::up("subject")])] {
        let ids = asked(&db, &q);
        assert!(!ids.doc_ids().contains(&"a_0004") && !ids.doc_ids().contains(&"a_0008"));
    }
    assert_eq!(asked(&db, &Query::default().text("report").limit(1)).doc_ids(), ["a_0002"]);
}

// ---- views

fn name() -> Column {
    Column::sorted("name", Order::Ascending)
}
fn column(v: &View, name: &str) -> Vec<Value> {
    let mut n = v.nav().documents_only();
    n.expand_all();
    let all = n.forward().map(|e| e.unwrap().values.get(name).cloned().unwrap_or(Value::Null)).collect();
    all
}
fn view<'a>(source: ViewSource<'a>, columns: impl Into<Vec<Column>>) -> View<'a> {
    let mut v = View::of(columns).from(source).summary_only().build().unwrap();
    v.update().unwrap();
    v
}

// ts: DocumentFullTextIndex › pre-filters the view source with a text clause (AND with the filter)
// ts: DocumentFullTextIndex › keeps the text pre-filter up to date on incremental updates
// ts: DocumentFullTextIndex › supports changing the text clause via resort()
#[test]
fn views() {
    let t = tenant();
    let db = searched(&t, "articles");
    create(&db, json!({ "type": "article", "name": "match1", "body": "solar power plants" }));
    create(&db, json!({ "type": "article", "name": "match2", "body": "more solar farms" }));
    create(&db, json!({ "type": "article", "name": "nomatch", "body": "wind energy only" }));
    create(&db, json!({ "type": "note", "name": "wrongtype", "body": "solar notes" }));
    let mut v = view(ViewSource::from(&db).text("solar").filter(is("type", "article")), [name()]);
    let mut slow =
        View::of([name()]).from(ViewSource::from(&db).text("solar").filter(is("type", "article")).full_documents()).build().unwrap();
    let mut show = |v: &mut View| {
        v.update().unwrap();
        slow.update().unwrap();
        let names = column(v, "name");
        assert_eq!(column(&slow, "name"), names);
        names
    };
    assert_eq!(show(&mut v), ["match1", "match2"]);
    let third = create(&db, json!({ "type": "article", "name": "match3", "body": "another solar thing" }));
    assert_eq!(show(&mut v), ["match1", "match2", "match3"]);
    change(&db, &third, json!({ "body": "no more celestial bodies" }));
    assert_eq!(show(&mut v), ["match1", "match2"]);
    change(&db, &third, json!({ "body": "solar again" }));
    db.delete(&third).unwrap();
    assert_eq!(show(&mut v), ["match1", "match2"]);
    v.search(Some("wind".into())).unwrap();
    assert_eq!(column(&v, "name"), ["nomatch"]);
    v.search(None).unwrap();
    assert_eq!(column(&v, "name"), ["match1", "match2", "nomatch"]);
}

// ts: DocumentFullTextIndex › exposes normalized and raw scores to column and category formulas
// ts: DocumentFullTextIndex › re-evaluates unchanged documents when a new top hit shifts their normalized score
// ts: DocumentFullTextIndex › rejects _textScore references when the view has no text clause
#[test]
fn scores_in_views() {
    let t = tenant();
    let db = searched(&t, "articles");
    let score = || Column::display("score").by(v::field("_textScore"));
    create(&db, json!({ "name": "top", "body": "solar power for solar homes: solar panels, solar storage and solar grids" }));
    let weak = "a report that briefly mentions solar energy among wind, hydro and geothermal sources";
    create(&db, json!({ "name": "weak", "body": weak }));
    let good = v::if_else(v::gte(v::field("_textScore"), 0.8), "very good", "not so good");
    let columns = [Column::category("quality").by(good), name(), score(), Column::display("raw").by(v::field("_textScoreRaw"))];
    let v = view(ViewSource::from(&db).text("solar"), columns);
    assert_eq!(
        (column(&v, "name"), column(&v, "quality")),
        (vec![json!("weak"), json!("top")], vec![json!("not so good"), json!("very good")])
    );
    let numbers = |v: &View, name: &str| column(v, name).iter().map(|n| n.as_f64().unwrap()).collect::<Vec<_>>();
    let (scores, raw) = (numbers(&v, "score"), numbers(&v, "raw"));
    assert!(scores[1] == 1.0 && scores[0] > 0.0 && scores[0] < 1.0 && raw[1] > raw[0], "{scores:?} {raw:?}");

    let long = "we saw a meteor shower tonight over the hills and it was a beautiful sight to behold";
    create(&db, json!({ "name": "first", "body": long }));
    let mut v = view(ViewSource::from(&db).text("meteor"), [name(), score()]);
    assert_eq!(numbers(&v, "score"), [1.0]);
    create(
        &db,
        json!({ "name": "second", "body": "meteor observation log: the meteor camera recorded one meteor fragment and a second meteor trail" }),
    );
    v.update().unwrap();
    let scores = numbers(&v, "score");
    assert!(scores[0] < 1.0 && scores[1] == 1.0, "{scores:?}");

    for b in [View::of([score()]).from(&db), View::of([score()]).from(&db).summary_only()] {
        let e = b.build().err().unwrap().downcast::<QueryError>().unwrap().message;
        assert!(e.contains("\"_textScore\"") && e.contains("no 'text' clause"), "{e}");
    }
    assert!(why(v.search(None)).contains("no 'text' clause"));
    assert_eq!(numbers(&v, "score").len(), 2);
}

#[test]
fn stored_views() {
    let dir = Dir::new("text-views");
    let build = |t: &Tenant, words: &str| {
        let db = t.open_db("articles").unwrap();
        let columns = [name(), Column::display("score").by(v::field("_textScore"))];
        let mut v = View::of(columns).from(ViewSource::from(&db).text(words)).stored(&t.views().unwrap(), "found", "").build().unwrap();
        let changed = v.update().unwrap();
        (changed.added, column(&v, "name"))
    };
    {
        let t = new_in(&dir);
        let db = searched(&t, "articles");
        (0..5).for_each(|i| _ = create(&db, json!({ "name": format!("name {i}"), "body": "solar" })));
        create(&db, json!({ "name": "other", "body": "wind" }));
        assert_eq!(build(&t, "solar").1.len(), 5);
        t.save_caches().unwrap();
    }
    let t = open_dir(&dir);
    assert_eq!(build(&t, "solar").0, 0);
    assert_eq!(build(&t, "wind"), (1, vec![json!("other")]));
}

// ---- where else words must be found, or must not

#[test]
fn a_summary_of_some_documents() {
    let t = tenant();
    let db = searched(&t, "notes");
    db.summary_with(SummaryConfig { id_prefixes: vec!["a".into()], ..Default::default() }).unwrap();
    create_as(&db, &[("a_1", json!({ "body": "apple" })), ("b_1", json!({ "body": "apple" }))]);
    assert_eq!(hits(&db, "apple"), ["a_1", "b_1"]);
    create_as(&db, &[("b_2", json!({ "body": "apple" }))]);
    assert_eq!(hits(&db, "apple"), ["a_1", "b_1", "b_2"]);
}

// ts: DocHistoryPurgeLocal › removes the document from listings, views of the index and full-text search
#[test]
fn what_is_purged() {
    let dir = Dir::new("text-purge");
    let t = new_in(&dir);
    let db = searched(&t, "notes");
    let gone = create(&db, json!({ "body": "zebracorn secret" }));
    let other = create(&db, json!({ "body": "harmless secret" }));
    assert_eq!(hits(&db, "secret").len(), 2);
    t.save_caches().unwrap();
    db.purge(&gone).unwrap();
    assert_eq!((hits(&db, "zebracorn"), hits(&db, "secret")), (vec![], vec![other.clone()]));
    assert_eq!(db.doc_ids(&[]).unwrap().into_iter().filter(|id| *id == gone || *id == other).collect::<Vec<_>>(), [other]);
    assert!(db.get(&gone).is_err());
    assert!(db.changes_since(0).unwrap().all(|c| c.unwrap().doc_id != gone));
    // An app that ends now has nothing of it on disk either.
    drop(t);
    let t = open_dir(&dir);
    let f = t.open_db("notes").unwrap().fulltext().unwrap();
    assert!(f.len().unwrap() < 2);
}

#[test]
fn the_past() {
    let t = tenant();
    let db = searched(&t, "notes");
    let one = create(&db, json!({ "body": "old words" }));
    std::thread::sleep(Duration::from_millis(5));
    let then = mindoodb_core::now_ms();
    std::thread::sleep(Duration::from_millis(5));
    change(&db, &one, json!({ "body": "new words" }));
    let past = t.open_db_at("notes", then).unwrap();
    assert_eq!((hits(&past, "old"), hits(&past, "new")), (vec![one.clone()], vec![]));
    assert_eq!((hits(&db, "old"), hits(&db, "new")), (vec![], vec![one]));
}
