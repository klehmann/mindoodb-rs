//! Erasing documents on this device and asking all others to do it. Ported from
//! DocHistoryPurgeLocal and DocHistoryPurgeAdminApi.
use mindoodb_core::copy::{CopyOptions, Target};
use mindoodb_core::db::Db;
use mindoodb_core::lock::Mutex;
use mindoodb_core::purge::PurgeRequest;
use mindoodb_core::tenant::Kind;
use mindoodb_core::transfer::{Class, Options, Outcome};
use mindoodb_core::{now_ms, EntryMeta, Store, Tenant};
use serde_json::json;
use std::collections::HashSet;
use std::io::Read;

mod common;
use common::*;

fn numbers(n: usize, by: usize) -> Vec<u8> {
    (0..n).map(|i| ((i * by + 13) % 256) as u8).collect()
}
/// The ids of a new document and of its file.
fn with_file(db: &Db, data: &[u8]) -> (String, String) {
    let mut doc = db.create(None, &[]).unwrap();
    db.edit(&mut doc, |d| d.add_attachment("payload.bin", "application/octet-stream", data).map(|_| ())).unwrap();
    let file = doc.attachments().unwrap().remove(0).attachment_id;
    (doc.id, file)
}
fn metas(db: &Db, kind: Kind, doc: &str) -> Vec<EntryMeta> {
    db.peer(kind).unwrap().lock().unwrap().doc_metas(doc).unwrap()
}
fn read(db: &Db, doc: &str, file: &str) -> Vec<u8> {
    db.read_attachment(&db.get(doc).unwrap(), file).unwrap()
}
fn contents(metas: &[EntryMeta]) -> HashSet<String> {
    metas.iter().map(|m| m.content_hash.clone()).collect()
}
fn copied(from: &Mutex<Store>) -> Mutex<Store> {
    let from = from.lock().unwrap();
    let mut to = Store::in_memory().unwrap();
    to.put(&from.get(&from.all_ids().unwrap()).unwrap()).unwrap();
    Mutex::new(to)
}

// ts: DocHistoryPurgeLocal › purges a document's own chunks and keeps content another document shares
// ts: DocHistoryPurgeLocal › releases the content blob when no other document uses it
// ts: DocHistoryPurgeLocal › keeps chunks an in-place copy's history still points at
#[test]
fn files_of_others_stay() {
    let t = tenant();
    let db = t.open_db("main").unwrap().with_chunk_bytes(128);
    let bytes = numbers(1000, 7);
    let (gone, kept) = (with_file(&db, &bytes), with_file(&db, &bytes));
    let (its, others) = (metas(&db, Kind::Attachments, &gone.0), metas(&db, Kind::Attachments, &kept.0));
    assert!(its.len() > 1 && contents(&its) == contents(&others));
    let p = db.purge(&gone.0).unwrap();
    assert!(p.entries > 0);
    assert_eq!((p.chunks, p.chunks_kept), (its.len(), 0));
    assert!(metas(&db, Kind::Docs, &gone.0).is_empty() && metas(&db, Kind::Attachments, &gone.0).is_empty());
    assert_eq!(read(&db, &kept.0, &kept.1), bytes);

    // A copy with its history has chunks of its own here; in TypeScript it uses those
    // of its source, which then stay.
    let history = CopyOptions { history: true, target: Target::New, ..Default::default() };
    let copy = db.copy_doc(&kept.0, &db, &history).unwrap().doc_id;
    db.purge(&kept.0).unwrap();
    let file = db.get(&copy).unwrap().attachments().unwrap().remove(0).attachment_id;
    assert_eq!(read(&db, &copy, &file), bytes);

    // Content that nobody uses any more leaves the disk.
    let dir = Dir::new("blobs");
    let t = open_in(Some(dir.0.clone()));
    t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
    let db = t.open_db("main").unwrap().with_chunk_bytes(20_000);
    let mut random = [vec![0; 60_000], vec![0; 60_000]];
    for r in &mut random {
        std::fs::File::open("/dev/urandom").unwrap().read_exact(r).unwrap();
    }
    let gone = with_file(&db, &random[0]);
    let kept = with_file(&db, &random[1]);
    let size = || db.peer(Kind::Attachments).unwrap().lock().unwrap().stats().unwrap().contents as usize;
    let left = contents(&metas(&db, Kind::Attachments, &kept.0)).len();
    assert!(size() > left);
    db.purge(&gone.0).unwrap();
    assert_eq!(size(), left);
    assert_eq!(read(&db, &kept.0, &kept.1), random[1]);
}

// ts: DocHistoryPurgeLocal › scrubs an open time-travel snapshot
// ts: DocHistoryPurgeLocal › is not allowed on a time-travel snapshot
#[test]
fn also_gone_from_the_past() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let doc = db.create(None, &[("title", json!("visible in the past"))]).unwrap();
    let other = db.create(None, &[]).unwrap();
    let past = t.open_db_at("main", now_ms() + 1).unwrap();
    assert_eq!(past.get(&doc.id).unwrap().get("title").unwrap(), Some(json!("visible in the past")));
    assert!(why(past.purge(&doc.id)).contains("time travel"));
    db.purge(&doc.id).unwrap();
    assert!(past.find(&doc.id).unwrap().is_none() && db.find(&doc.id).unwrap().is_none());
    assert_eq!((past.doc_ids(&[]).unwrap(), db.doc_ids(&[]).unwrap()), (vec![other.id.clone()], vec![other.id]));
}

// ts: DocHistoryPurgeLocal › refuses the purged document's entries, docs and attachments alike
#[test]
fn does_not_come_back() {
    let t = tenant();
    let db = t.open_db("main").unwrap().with_chunk_bytes(128);
    let gone = with_file(&db, &numbers(700, 7)).0;
    let kept = with_file(&db, &numbers(300, 9)).0;
    // Someone who has not erased it yet.
    let stale = [Kind::Docs, Kind::Attachments].map(|k| copied(&db.peer(k).unwrap()));
    t.request_purge(&people().admin_key, &PurgeRequest::new("req", "main", &[&gone])).unwrap();
    assert_eq!(t.purged_docs("main").unwrap(), HashSet::from([gone.clone()]));
    assert!(t.purged_docs("directory").unwrap().is_empty());
    db.purge(&gone).unwrap();
    let first = db.pull_from(&stale[0], &Options::default()).unwrap();
    assert!(!first.rejected.is_empty() && first.rejected.iter().all(|r| r.class == Class::Purged));
    assert_eq!(db.pull_from(&stale[0], &Options::default()).unwrap(), Outcome::default());
    // Its files as well, which come through the other store.
    let files = db.pull_from(&Files(&stale[1]), &Options::default()).unwrap();
    assert!(!files.rejected.is_empty() && files.transferred == 0);
    assert!(metas(&db, Kind::Docs, &gone).is_empty() && metas(&db, Kind::Attachments, &gone).is_empty());
    assert_eq!(db.doc_ids(&[]).unwrap(), [kept]);
}
use mindoodb_core::transfer::{Ack, Head, Peer, Scan};
/// Says that it holds the attachments of `main`, as a server's client does.
struct Files<'a>(&'a Mutex<Store>);
impl Peer for Files<'_> {
    fn identity(&self) -> anyhow::Result<String> {
        self.0.identity()
    }
    fn holds(&self) -> Option<(String, Kind)> {
        Some(("main".into(), Kind::Attachments))
    }
    fn head(&self) -> anyhow::Result<Head> {
        self.0.head()
    }
    fn scan(&self, cursor: Option<&mindoodb_core::store::Cursor>, limit: usize) -> anyhow::Result<Scan> {
        Peer::scan(self.0, cursor, limit)
    }
    fn bloom(&self) -> anyhow::Result<mindoodb_core::bloom::BloomSummary> {
        self.0.bloom()
    }
    fn has(&self, ids: &[String]) -> anyhow::Result<HashSet<String>> {
        self.0.has(ids)
    }
    fn get(&self, metas: &[EntryMeta]) -> anyhow::Result<Vec<mindoodb_core::Entry>> {
        Peer::get(self.0, metas)
    }
    fn put(&self, entries: Vec<mindoodb_core::Entry>) -> anyhow::Result<Ack> {
        Peer::put(self.0, entries)
    }
}

// ts: DocHistoryPurgeAdminApi › publishes a purge request; list decrypts reason and carries cleartext routing
// ts: DocHistoryPurgeAdminApi › exposes dbId + docIds to a $publicinfos-only principal but hides the reason
// ts: DocHistoryPurgeAdminApi › deletes a pending purge request
// ts: DocHistoryPurgeAdminApi › rejects an empty docIds list
// ts: DocHistoryPurgeAdminApi › round-trips through an mdb:// request URI
#[test]
fn asking_for_it() {
    let (t, admin) = (tenant(), &people().admin_key);
    let me = &people().me.user_signing_key_pair.public_key;
    let ask = PurgeRequest {
        reason: Some("GDPR erasure".into()),
        prepared_by_public_key: me.clone(),
        ..PurgeRequest::new("req-1", "main", &["doc-1", "doc-2"])
    };
    t.request_purge(admin, &ask).unwrap();
    let all = t.purge_requests().unwrap();
    assert_eq!((all.len(), &all[0].request), (1, &ask));
    // A server can carry it out and does not learn why.
    let of_server = |s: Tenant| s.purge_requests().unwrap().remove(0).request;
    assert_eq!(of_server(server_of(&t)), PurgeRequest { reason: None, ..ask.clone() });
    // Without a reason the old one goes away.
    t.request_purge(admin, &PurgeRequest { reason: None, ..ask.clone() }).unwrap();
    assert_eq!(t.purge_requests().unwrap()[0].request.reason, None);
    t.delete_purge_request(admin, "req-1").unwrap();
    t.delete_purge_request(admin, "req-1").unwrap();
    assert!(t.purge_requests().unwrap().is_empty());
    assert!(why(t.request_purge(admin, &PurgeRequest::new("req-2", "main", &[]))).contains("docIds"));

    let link = ask.to_uri().unwrap();
    assert!(link.starts_with("mdb://doc-history-purge/"));
    assert_eq!(PurgeRequest::from_uri(&link).unwrap(), ask);
}
