//! Files of documents. Counterparts of `Attachments.test.ts` and of the attachment
//! parts of other TypeScript suites.
mod common;
use common::*;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::Document;
use mindoodb_core::files::{Attachment, Extraction, ExtractionStatus, NewFile, CHUNK_BYTES, EXTRACTED_TEXT_MAX};
use mindoodb_core::store::{MissingDependency, Store};
use mindoodb_core::tenant::Kind;
use mindoodb_core::{Entry, EntryMeta, Tenant};
use serde_json::json;
use std::io::{self, Read};

const BIN: &str = "application/octet-stream";

/// Small chunks, so that little data makes many.
fn main_db(t: &Tenant) -> Db<'_> {
    t.open_db("main").unwrap().with_chunk_bytes(128)
}
fn numbers(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 256) as u8).collect()
}
fn add(db: &Db, doc: &mut Document, name: &str, data: &[u8]) -> Attachment {
    db.edit(doc, |d| d.add_attachment(name, BIN, data).map(|_| ())).unwrap();
    doc.attachments().unwrap().pop().unwrap()
}
fn with_file(db: &Db, data: &[u8]) -> (Document, Attachment) {
    let mut doc = db.create(None, &[]).unwrap();
    let file = add(db, &mut doc, "test.bin", data);
    (db.get(&doc.id).unwrap(), file)
}
fn chunks(t: &Tenant) -> Vec<Entry> {
    let store = t.store("main", Kind::Attachments).unwrap();
    let store = store.lock().unwrap();
    store.get(&store.all_ids().unwrap()).unwrap()
}
fn chain(t: &Tenant, last: &str) -> Vec<String> {
    t.store("main", Kind::Attachments).unwrap().lock().unwrap().resolve(last, None, None).unwrap()
}
fn lose(t: &Tenant, ids: &[String]) {
    assert_eq!(t.store("main", Kind::Attachments).unwrap().lock().unwrap().delete(ids).unwrap(), ids.len());
}
fn newest(db: &Db, id: &str) -> EntryMeta {
    db.store().doc_metas(id).unwrap().into_iter().max_by_key(|m| m.receipt_order).unwrap()
}
fn refs(m: &EntryMeta) -> Vec<(String, String, i64)> {
    m.attachment_refs.iter().flatten().map(|r| (r.attachment_id.clone(), r.last_chunk_id.clone(), r.size)).collect()
}
fn names(doc: &Document) -> Vec<String> {
    let mut v: Vec<String> = doc.attachments().unwrap().into_iter().map(|a| a.file_name).collect();
    v.sort();
    v
}

// ts: Attachments › should add attachment within changeDoc
// ts: Attachments › should add multiple attachments in one changeDoc call
// ts: Attachments › should return empty array for document without attachments
// ts: Attachments › should return all attachments
// ts: Attachments › should reflect pending changes inside changeDoc
#[test]
fn adding() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = db.create(None, &[]).unwrap();
    assert_eq!(doc.attachments().unwrap(), []);
    let file = add(&db, &mut doc, "test.bin", &numbers(10));
    assert_eq!((file.file_name.as_str(), file.mime_type.as_str(), file.size), ("test.bin", BIN, 10));
    assert_eq!((file.decryption_key_id.as_str(), &file.created_by), ("default", &t.user().user_signing_public_key));
    assert_eq!(db.get(&doc.id).unwrap().attachments().unwrap(), [file]);

    db.edit(&mut doc, |d| {
        assert_eq!(d.attachments()?.len(), 1);
        d.add_attachment("file1.txt", "text/plain", &[1, 2, 3][..])?;
        d.add_attachment("file2.txt", "text/plain", &[4, 5, 6][..])?;
        assert_eq!(d.attachments()?.len(), 3);
        Ok(())
    })
    .unwrap();
    assert_eq!(names(&db.get(&doc.id).unwrap()), ["file1.txt", "file2.txt", "test.bin"]);
}

// ts: Attachments › should throw error when getData() is modified outside changeDoc
// Here a document hands out copies; there is nothing to write to.
#[test]
fn read_values_are_copies() {
    let t = tenant();
    let db = main_db(&t);
    let doc = db.create(None, &[("title", json!("Initial title")), ("nested", json!({ "value": 42 }))]).unwrap();
    let mut copy = doc.to_json().unwrap();
    copy["title"] = json!("Modified title");
    copy["nested"]["value"] = json!(100);
    for d in [&doc, &db.get(&doc.id).unwrap()] {
        assert_eq!(d.get("title").unwrap(), Some(json!("Initial title")));
        assert_eq!(d.get("nested").unwrap(), Some(json!({ "value": 42 })));
    }
}

// ts: Attachments › should retrieve attachment data correctly
// ts: Attachments › reloads the document when attachment reads outlive the document cache
// ts: Attachments › should throw error for non-existent attachment
#[test]
fn reading() {
    let t = tenant();
    let db = main_db(&t);
    let (old, file) = with_file(&db, &numbers(10));
    assert_eq!(db.read_attachment(&old, &file.attachment_id).unwrap(), numbers(10));
    // The document changed meanwhile, and another handle reads.
    db.change(&mut db.get(&old.id).unwrap(), &[("n", json!(1))]).unwrap();
    assert_eq!(t.open_db("main").unwrap().read_attachment(&old, &file.attachment_id).unwrap(), numbers(10));
    assert!(why(db.read_attachment(&old, "non-existent-id")).contains("Attachment non-existent-id not found"));
}

// ts: Attachments › should retrieve byte range correctly
// ts: Attachments › should throw error for invalid range
// ts: Attachments › keeps range reads correct when chunkSizeBytes changes between write and read
// ts: Attachments › keeps offset streams correct when chunkSizeBytes changes between write and read
#[test]
fn ranges() {
    let t = tenant();
    let db = main_db(&t);
    let data = numbers(1000);
    let (doc, file) = with_file(&db, &data);
    let id = &file.attachment_id;
    let other = t.open_db("main").unwrap().with_chunk_bytes(512);
    for (a, b) in [(100, 200), (0, 1000), (127, 129), (128, 256), (100, 820), (999, 1000)] {
        for db in [&db, &other] {
            assert_eq!(db.read_attachment_range(&doc, id, a, b).unwrap(), data[a as usize..b as usize], "{a}..{b}");
        }
    }
    let rest: Vec<u8> = other.stream_attachment(&doc, id, 500).unwrap().flat_map(|p| p.unwrap()).collect();
    assert_eq!(rest, data[500..]);
    assert!(why(db.read_attachment_range(&doc, id, 0, 1001)).contains("End byte 1001 exceeds attachment size 1000"));
    assert!(why(db.read_attachment_range(&doc, id, 5, 3)).contains("Invalid byte range"));
    assert!(why(db.read_attachment_range(&doc, id, 5, 5)).contains("Invalid byte range"));
}

// ts: Attachments › uses metadata traversal instead of full dependency resolution for partial reads
// ts: Attachments › uses metadata traversal instead of full dependency resolution for offset streams
#[test]
fn partial_reads_touch_only_what_they_need() {
    let t = tenant();
    let db = main_db(&t);
    let data = numbers(1000);
    let (doc, file) = with_file(&db, &data);
    let id = &file.attachment_id;
    // Resolving the whole chain would fail now.
    lose(&t, &chain(&t, &file.last_chunk_id)[..5]);
    assert_eq!(db.read_attachment_range(&doc, id, 820, 960).unwrap(), data[820..960]);
    let rest: Vec<u8> = db.stream_attachment(&doc, id, 820).unwrap().flat_map(|p| p.unwrap()).collect();
    assert_eq!(rest, data[820..]);
    assert!(db.read_attachment(&doc, id).is_err());
}

// ts: Attachments › explains when attachment payload chunks are not synced locally yet
// ts: Attachments › throws instead of returning an empty or truncated file when chunks are missing
// ts: Attachments › throws when the store returns fewer chunks than the chain names
#[test]
fn missing_chunks() {
    let t = tenant();
    let db = main_db(&t);
    let (doc, file) = with_file(&db, &numbers(1000));
    let (id, last) = (&file.attachment_id, &file.last_chunk_id);
    let ids = chain(&t, last);
    let gap = |r: anyhow::Result<Vec<u8>>| {
        let e = r.unwrap_err();
        let m = e.downcast_ref::<MissingDependency>().expect("names the gap");
        (m.missing.clone(), m.referenced_by.clone(), e.to_string())
    };
    // They go after the plan was made.
    let mut reader = db.stream_attachment(&doc, id, 0).unwrap();
    lose(&t, &ids[3..4]);
    let e = why(reader.next().unwrap());
    assert!(e.contains("is incomplete: 3 of 4 chunks are here"), "{e}");
    assert!(reader.next().is_none());

    let (missing, by, _) = gap(db.read_attachment(&doc, id));
    assert_eq!((&missing, by.as_ref()), (&ids[3], Some(&ids[4])));
    lose(&t, std::slice::from_ref(last));
    let (missing, by, text) = gap(db.read_attachment(&doc, id));
    assert_eq!((&missing, by), (last, None));
    assert!(text.contains("attachment payload may not be synced locally yet"));
    assert!(why(db.read_attachment_range(&doc, id, 820, 960)).contains("may not be synced locally yet"));
}

// ts: Attachments › should remove attachment within changeDoc
// ts: Attachments › should throw error when removing non-existent attachment
#[test]
fn removing() {
    let t = tenant();
    let db = main_db(&t);
    let (mut doc, file) = with_file(&db, &numbers(500));
    db.edit(&mut doc, |d| d.remove_attachment(&file.attachment_id)).unwrap();
    assert_eq!(db.get(&doc.id).unwrap().attachments().unwrap(), []);
    // Older states still have it.
    assert_eq!(chunks(&t).len(), 4);
    assert!(why(db.edit(&mut doc, |d| d.remove_attachment("non-existent-id"))).contains("Attachment non-existent-id not found"));
    // One that no state ever had leaves nothing behind.
    db.edit(&mut doc, |d| {
        let new = d.add_attachment("a", BIN, &numbers(300)[..])?;
        d.append_to_attachment(&new.attachment_id, &numbers(300)[..])?;
        d.remove_attachment(&new.attachment_id)
    })
    .unwrap();
    assert_eq!(chunks(&t).len(), 4);
}
#[test]
fn removing_after_appending_keeps_the_old_chunks() {
    let t = tenant();
    let db = main_db(&t);
    let (mut doc, file) = with_file(&db, &numbers(100));
    let before = db.get(&doc.id).unwrap();
    db.edit(&mut doc, |d| {
        d.append_to_attachment(&file.attachment_id, &numbers(100)[..])?;
        d.remove_attachment(&file.attachment_id)
    })
    .unwrap();
    assert_eq!(db.read_attachment(&before, &file.attachment_id).unwrap(), numbers(100));
}

// ts: Attachments › should append data to existing attachment
#[test]
fn appending() {
    let t = tenant();
    let db = main_db(&t);
    let (mut doc, file) = with_file(&db, &[1, 2, 3, 4, 5]);
    let id = &file.attachment_id;
    db.edit(&mut doc, |d| d.append_to_attachment(id, &[6, 7, 8, 9, 10][..])).unwrap();
    let doc2 = db.get(&doc.id).unwrap();
    assert_eq!((doc2.attachments().unwrap().len(), doc2.attachments().unwrap()[0].size), (1, 10));
    assert_eq!(db.read_attachment(&doc2, id).unwrap(), [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    // Twice in one change, and to one added there.
    let mut new = String::new();
    db.edit(&mut doc, |d| {
        d.append_to_attachment(id, &[11][..])?;
        d.append_to_attachment(id, &[12][..])?;
        new = d.add_attachment("log", BIN, io::empty())?.attachment_id;
        d.append_to_attachment(&new, &numbers(200)[..])
    })
    .unwrap();
    assert_eq!(db.read_attachment(&doc, id).unwrap(), (1..=12).collect::<Vec<u8>>());
    assert_eq!(db.read_attachment(&doc, &new).unwrap(), numbers(200));
    assert!(why(db.edit(&mut doc, |d| d.append_to_attachment("nope", &[1][..]))).contains("not found"));
}

// ts: Attachments › should stream all chunks from start
// ts: Attachments › should stream from offset
// ts: Attachments › should support early break in streaming
// ts: Attachments › batches attachment chunk fetches while preserving stream order
#[test]
fn streaming() {
    let t = tenant();
    let db = main_db(&t);
    let data = numbers(1000);
    let (doc, file) = with_file(&db, &data);
    let id = &file.attachment_id;
    let read = |from| -> Vec<u8> { db.stream_attachment(&doc, id, from).unwrap().flat_map(|p| p.unwrap()).collect() };
    assert_eq!(read(0), data);
    assert_eq!(read(500), data[500..]);
    assert!(read(1000).is_empty());
    assert!(why(db.stream_attachment(&doc, id, 1001)).contains("Invalid stream offset"));
    assert_eq!(db.stream_attachment(&doc, id, 0).unwrap().take(1).count(), 1);
    // Four chunks at a time: once it began, the first four need no store any more.
    let mut reader = db.stream_attachment(&doc, id, 0).unwrap();
    let mut got = reader.next().unwrap().unwrap();
    lose(&t, &chain(&t, &file.last_chunk_id));
    for _ in 0..3 {
        got.extend(reader.next().unwrap().unwrap());
    }
    assert_eq!(got, data[..512]);
    assert!(reader.next().unwrap().is_err());
}

// ts: Attachments › should produce same contentHash for identical content
#[test]
fn the_same_file_is_stored_once() {
    let t = tenant();
    let db = main_db(&t);
    with_file(&db, &numbers(10));
    with_file(&db, &numbers(10));
    let all = chunks(&t);
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].meta.content_hash, all[1].meta.content_hash);
    assert_eq!(t.store("main", Kind::Attachments).unwrap().lock().unwrap().stats().unwrap().contents, 1);
}

/// Delivers at most `n` bytes per call, like a slow connection.
struct Drip(Vec<u8>, usize);
impl Read for Drip {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.1.min(out.len()).min(self.0.len());
        out[..n].copy_from_slice(&self.0[..n]);
        self.0.drain(..n);
        Ok(n)
    }
}

// ts: Attachments › should handle attachments larger than chunk size
// ts: Attachments › should add attachment from stream within changeDoc
// ts: Attachments › should handle large streaming attachment larger than chunk size
// ts: Attachments › should handle stream chunks larger than storage chunk size
// ts: Attachments › should handle single-byte stream chunks
// ts: Attachments › should work with ReadableStream via async iteration
// ts: Attachments › should produce same result as addAttachment for same data
#[test]
fn from_a_stream() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    for (size, piece) in [(10, 3), (1 << 20, 64 << 10), (512 << 10, 300 << 10), (5, 1), (100 << 10, 10 << 10)] {
        let data = numbers(size);
        let (mut a, mut b) = (None, None);
        db.edit(&mut doc, |d| {
            a = Some(d.add_attachment("streamed.bin", BIN, Drip(data.clone(), piece))?);
            b = Some(d.add_attachment("regular.bin", BIN, &data[..])?);
            Ok(())
        })
        .unwrap();
        let doc = db.get(&doc.id).unwrap();
        let hashes = |a: Attachment| {
            assert_eq!(a.size, size as u64);
            assert!(db.read_attachment(&doc, &a.attachment_id).unwrap() == data);
            let ids = chain(&t, &a.last_chunk_id);
            assert_eq!(ids.len(), size.div_ceil(CHUNK_BYTES));
            let store = t.store("main", Kind::Attachments).unwrap();
            let all = store.lock().unwrap().get(&ids).unwrap();
            all.into_iter().map(|e| e.meta.content_hash).collect::<Vec<_>>()
        };
        assert_eq!(hashes(a.unwrap()), hashes(b.unwrap()));
    }
}

// ts: Attachments › should handle empty stream
#[test]
fn an_empty_file() {
    let t = tenant();
    let db = main_db(&t);
    let (doc, file) = with_file(&db, &[]);
    assert_eq!((file.size, file.last_chunk_id.as_str()), (0, ""));
    assert!(db.read_attachment(&doc, &file.attachment_id).unwrap().is_empty());
    assert_eq!(db.stream_attachment(&doc, &file.attachment_id, 0).unwrap().count(), 0);
}

// ts: Attachments › records the full attachment set on the change entry
// ts: Attachments › is sorted by attachmentId for canonical signing order
// ts: Attachments › reflects removals in a later revision
// ts: Attachments › updates lastChunkId and size after appendToAttachment
// ts: Attachments › writes an empty set on doc_delete
#[test]
fn entries_name_the_files() {
    let t = tenant();
    let db = main_db(&t);
    let (mut doc, a) = with_file(&db, &[1, 2, 3]);
    assert_eq!(refs(&newest(&db, &doc.id)), [(a.attachment_id.clone(), a.last_chunk_id.clone(), 3)]);
    // Also on an entry that has nothing to do with files.
    db.change(&mut doc, &[("n", json!(1))]).unwrap();
    assert_eq!(refs(&newest(&db, &doc.id)).len(), 1);

    db.edit(&mut doc, |d| d.append_to_attachment(&a.attachment_id, &[4, 5, 6, 7][..])).unwrap();
    let now = refs(&newest(&db, &doc.id));
    assert_eq!((now.len(), &now[0].0, now[0].2), (1, &a.attachment_id, 7));
    assert_ne!(now[0].1, a.last_chunk_id);

    add(&db, &mut doc, "b.bin", &[2]);
    add(&db, &mut doc, "c.bin", &[3]);
    let ids: Vec<String> = refs(&newest(&db, &doc.id)).into_iter().map(|r| r.0).collect();
    assert!(ids.len() == 3 && ids.is_sorted());
    // The signature covers them.
    let last = newest(&db, &doc.id).id;
    let mut e = db.store().get(&[last]).unwrap().remove(0);
    e.verify().unwrap();
    e.meta.attachment_refs.as_mut().unwrap()[0].size += 1;
    assert!(e.verify().is_err());

    db.edit(&mut doc, |d| ids.iter().try_for_each(|id| d.remove_attachment(id))).unwrap();
    assert_eq!(newest(&db, &doc.id).attachment_refs.map(|r| r.len()), None);

    add(&db, &mut doc, "d.bin", &[4]);
    db.delete(&doc.id).unwrap();
    let last = newest(&db, &doc.id);
    assert_eq!((last.entry_type.as_str(), refs(&last).len()), ("doc_delete", 0));
    db.undelete(&doc.id).unwrap();
    assert_eq!(refs(&newest(&db, &doc.id)).len(), 1);
}

// ts: ChangeDocOptions › does not attach an attachment uploaded before the callback threw
#[test]
fn a_failed_change_leaves_nothing() {
    let t = tenant();
    let db = main_db(&t);
    let (mut doc, file) = with_file(&db, &numbers(10));
    let before = db.store().all_ids().unwrap();
    let e = db.edit(&mut doc, |d| {
        d.add_attachment("a.bin", BIN, &numbers(1000)[..])?;
        d.append_to_attachment(&file.attachment_id, &numbers(1000)[..])?;
        anyhow::bail!("boom after upload")
    });
    assert_eq!(why(e), "boom after upload");
    // The source of the data can fail as well.
    struct Broken;
    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("connection lost"))
        }
    }
    let e = db.edit(&mut doc, |d| d.add_attachment("a.bin", BIN, numbers(1000).chain(Broken)).map(|_| ()));
    assert_eq!(why(e), "connection lost");
    assert_eq!(db.get(&doc.id).unwrap().attachments().unwrap(), std::slice::from_ref(&file));
    assert_eq!(db.store().all_ids().unwrap(), before);
    assert_eq!(chunks(&t).len(), 1);
    assert_eq!(db.reclaim_uploads(0).unwrap(), Default::default());
}

/// What a crash leaves: chunks with a mark and no document that names them.
#[test]
fn interrupted_uploads_are_cleaned_up() {
    let t = tenant();
    let db = main_db(&t);
    let (mut doc, file) = with_file(&db, &numbers(300));
    let store = || t.store("main", Kind::Attachments).unwrap();
    let mark = |e: &Entry, touched: i64| {
        let att = mindoodb_core::ids::parse_chunk_id(&e.meta.id).unwrap().attachment_id.to_string();
        let info = json!({ "docId": e.meta.doc_id, "at": e.meta.created_at, "touched": touched });
        store().lock().unwrap().set_meta(&format!("upload:{att}:{}", e.meta.created_at), &info.to_string()).unwrap();
    };
    // An append whose document was written, and one whose document was not.
    std::thread::sleep(std::time::Duration::from_millis(3));
    db.edit(&mut doc, |d| d.append_to_attachment(&file.attachment_id, &numbers(200)[..])).unwrap();
    let mut lost = store().lock().unwrap().get(&[doc.attachments().unwrap()[0].last_chunk_id.clone()]).unwrap().remove(0);
    mark(&lost, 0);
    lost.meta.dependency_ids = vec![lost.meta.id.clone()];
    lost.meta.id = mindoodb_core::ids::chunk_id(&doc.id, &file.attachment_id, "0123456789abcdef01234567");
    lost.meta.created_at += 1;
    store().lock().unwrap().put(std::slice::from_ref(&lost)).unwrap();
    mark(&lost, 0);
    let before = chunks(&t).len();
    let done = db.reclaim_uploads(5 * 60 * 1000).unwrap();
    assert_eq!((done.uploads, done.chunks, done.kept, done.recent), (1, 1, 1, 0));
    assert_eq!(chunks(&t).len(), before - 1);
    assert_eq!(db.read_attachment(&doc, &file.attachment_id).unwrap().len(), 500);
    assert_eq!(db.reclaim_uploads(0).unwrap(), Default::default());
    // One that may still be running.
    mark(&lost, mindoodb_core::now_ms());
    assert_eq!(db.reclaim_uploads(5 * 60 * 1000).unwrap().recent, 1);
}

#[test]
fn in_a_new_document() {
    let t = tenant();
    let db = main_db(&t);
    let data = numbers(300);
    let file = NewFile { name: "a.bin", mime_type: BIN, data: &data };
    let doc = db.create_doc(NewDoc { attachments: vec![file, file], ..Default::default() }).unwrap();
    let doc = db.get(&doc.id).unwrap();
    assert_eq!(db.store().replay_ids(&doc.id).unwrap().len(), 1);
    assert_eq!(refs(&newest(&db, &doc.id)).len(), 2);
    assert_eq!(db.read_attachment(&doc, &doc.attachments().unwrap()[1].attachment_id).unwrap(), data);
    let named = NewDoc { id: Some("named"), attachments: vec![file], ..Default::default() };
    assert!(why(db.create_doc(named.clone())).contains("attachments are not supported together with a custom id"));
    db.create_doc(NewDoc { assume_unique_id: true, ..named }).unwrap();
    assert_eq!(db.reclaim_uploads(0).unwrap(), Default::default());
}

/// Chunks of a stranger, or changed on the way, are not read.
#[test]
fn chunks_are_checked() {
    let t = tenant();
    let db = main_db(&t);
    let (doc, file) = with_file(&db, &numbers(10));
    let good = chunks(&t).remove(0);
    let swap = |e: Entry| {
        let store = t.store("main", Kind::Attachments).unwrap();
        let mut store = store.lock().unwrap();
        store.delete(std::slice::from_ref(&e.meta.id)).unwrap();
        store.put(&[e]).unwrap();
    };
    let read = || db.read_attachment(&doc, &file.attachment_id);
    let mut e = good.clone();
    e.data[20] ^= 1;
    swap(e);
    assert!(why(read()).contains("Invalid signature for chunk"));
    let mut e = good.clone();
    e.meta.created_by_public_key = people().other.user_signing_key_pair.public_key.clone();
    e.sign(&people().other.unlock(PW).unwrap()).unwrap();
    swap(e);
    assert!(why(read()).contains("does not count"));
    swap(good);
    assert_eq!(read().unwrap(), numbers(10));
}

/// Whoever writes a chunk chooses what it follows, and whoever asks says how large the file is.
// ts: AttachmentReadPlanner › plans the chunks of a range
// ts: AttachmentReadPlanner › refuses a chunk that names itself as the one before
// ts: AttachmentReadPlanner › refuses chunks that go round in a circle
#[test]
fn chunks_in_a_circle() {
    let t = tenant();
    let db = main_db(&t);
    with_file(&db, &numbers(10));
    let (good, me) = (chunks(&t).remove(0), people().me.unlock(PW).unwrap());
    // Chunks with their size and the one before.
    let plan = |all: &[(&str, i64, Option<&str>)], last: &str, size: u64, start: u64, end: u64| {
        let mut store = Store::in_memory().unwrap();
        for (id, original_size, before) in all {
            let mut e = good.clone();
            e.meta.id = id.to_string();
            e.meta.original_size = *original_size;
            e.meta.dependency_ids = before.iter().map(|b| b.to_string()).collect();
            e.sign(&me).unwrap();
            store.put(&[e]).unwrap();
        }
        let (last, (tx, rx)) = (last.to_string(), std::sync::mpsc::channel());
        std::thread::spawn(move || {
            let _ = tx.send(mindoodb_core::files::read_plan(&store, &last, size, start, end).map_err(|e| e.to_string()));
        });
        rx.recv_timeout(std::time::Duration::from_secs(10)).expect("goes on forever")
    };
    let p = plan(&[("a", 10, None), ("b", 10, Some("a")), ("c", 5, Some("b"))], "c", 25, 12, 22).unwrap();
    assert_eq!(p.chunk_plans.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["b", "c"]);
    assert_eq!(p.offset_in_first_chunk, 2);
    let e = plan(&[("a", 1, Some("a"))], "a", 1 << 50, 0, 1 << 50).err().unwrap();
    assert!(e.contains("chunk a follows itself"), "{e}");
    let e = plan(&[("a", 1, Some("c")), ("b", 1, Some("a")), ("c", 1, Some("b"))], "c", 1 << 50, 0, 1 << 50).err().unwrap();
    assert!(e.contains("chunk c follows itself"), "{e}");
}

// ts: DBCache › should merge concurrent attachment additions across sync and restore merged attachments from cache
// ts: DBCache › should discover pulled backfilled attachment changes older than the processed cursor
#[test]
fn two_devices_add_files() {
    let a = tenant();
    let b = second_device(&a);
    let (da, db) = (main_db(&a), main_db(&b));
    let mut mine = da.create(None, &[("title", json!("Shared attachment doc"))]).unwrap();
    pull(&db, &da);
    let mut theirs = db.get(&mine.id).unwrap();
    // The remote change is the older one.
    let remote = add(&db, &mut theirs, "remote.bin", &[9, 8, 7, 6, 5]);
    std::thread::sleep(std::time::Duration::from_millis(5));
    let local = add(&da, &mut mine, "local.bin", &[1, 2, 3, 4]);
    pull(&da, &db);
    // The document is here, the file is not yet.
    let merged = da.get(&mine.id).unwrap();
    assert!(why(da.read_attachment(&merged, &remote.attachment_id)).contains("may not be synced locally yet"));
    pull(&db, &da);
    pull_files(&b, &a, "main");
    pull_files(&a, &b, "main");
    for d in [&da, &db] {
        let doc = d.get(&mine.id).unwrap();
        assert_eq!(names(&doc), ["local.bin", "remote.bin"]);
        assert_eq!(doc.attachments().unwrap(), merged.attachments().unwrap());
        assert_eq!(d.read_attachment(&doc, &local.attachment_id).unwrap(), [1, 2, 3, 4]);
        assert_eq!(d.read_attachment(&doc, &remote.attachment_id).unwrap(), [9, 8, 7, 6, 5]);
    }
}

// ts: DocumentFullTextIndex › caps persisted text and validates the attachment id and callback context
#[test]
fn extracted_text() {
    let t = tenant();
    let db = main_db(&t);
    let (mut doc, file) = with_file(&db, b"binary image bytes");
    let id = &file.attachment_id;
    let mut set = |r: Extraction| db.edit(&mut doc, |d| d.set_extracted_text(id, r));
    let get = || db.get(&newest_doc(&db)).unwrap().attachments().unwrap().remove(0);
    let text = |s: &str| Extraction { text: Some(s.into()), ..Default::default() };
    set(Extraction { engine: Some("test-ocr@1:deu+eng".into()), ..text("an aardvark") }).unwrap();
    let got = get();
    assert_eq!((got.extracted_text.as_deref(), got.extraction_status), (Some("an aardvark"), Some(ExtractionStatus::Done)));
    assert_eq!(got.extraction_engine.as_deref(), Some("test-ocr@1:deu+eng"));
    assert!(got.extracted_at.is_some());
    set(Extraction { status: Some(ExtractionStatus::Failed), ..Default::default() }).unwrap();
    assert_eq!((get().extracted_text, get().extraction_status), (None, Some(ExtractionStatus::Failed)));
    set(Extraction::default()).unwrap();
    assert_eq!(get(), file);
    set(text(&"x".repeat(EXTRACTED_TEXT_MAX + 500))).unwrap();
    assert_eq!(get().extracted_text.unwrap().len(), EXTRACTED_TEXT_MAX);
    // Half of a surrogate pair is no text.
    set(text(&format!("x{}", "😀".repeat(EXTRACTED_TEXT_MAX)))).unwrap();
    assert_eq!(get().extracted_text.unwrap().encode_utf16().count(), EXTRACTED_TEXT_MAX - 1);
    assert!(why(db.edit(&mut doc, |d| d.set_extracted_text("no-such-attachment", text("y")))).contains("not found"));
}
fn newest_doc(db: &Db) -> String {
    db.doc_ids(&[]).unwrap().pop().unwrap()
}

// ts: Attachments › reads an empty attachment and starts its chunk chain with the first append
#[test]
fn an_empty_file_grows() {
    let t = tenant();
    let db = main_db(&t);
    let mut doc = db.create(None, &[]).unwrap();
    let files = [add(&db, &mut doc, "a.txt", &[]), add(&db, &mut doc, "b.txt", &[])];
    let read = |id: &str| db.read_attachment(&db.get(&doc.id).unwrap(), id).unwrap();
    assert!(files.iter().all(|f| read(&f.attachment_id).is_empty()));
    let (data, id) = (numbers(300), &files[0].attachment_id);
    let mut now = db.get(&doc.id).unwrap();
    db.edit(&mut now, |d| {
        d.append_to_attachment(id, &data[..200])?;
        d.append_to_attachment(id, &data[200..])
    })
    .unwrap();
    assert_eq!(read(id), data);
    assert!(read(&files[1].attachment_id).is_empty());
    let deps: Vec<Vec<String>> = chunks(&t).into_iter().map(|e| e.meta.dependency_ids).collect();
    assert_eq!(deps.iter().filter(|d| d.is_empty()).count(), 1);
    assert!(deps.iter().flatten().all(|d| !d.is_empty()));
}

// ts: Attachments › carries the live set onto a doc_snapshot
#[test]
fn a_snapshot_names_the_files() {
    let t = tenant();
    let db = main_db(&t).with_snapshots(mindoodb_core::doc::Snapshots { min_changes: 1, cooldown_ms: 0 });
    let (doc, file) = with_file(&db, &[1, 2, 3, 4]);
    let metas = db.store().doc_metas(&doc.id).unwrap();
    let snapshot = metas.iter().rfind(|m| m.entry_type == "doc_snapshot").unwrap();
    assert_eq!(refs(snapshot).iter().map(|r| r.0.as_str()).collect::<Vec<_>>(), [file.attachment_id]);
}
