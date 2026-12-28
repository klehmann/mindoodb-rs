//! Ported from Sync, SyncRejectionClasses, SyncFastPaths, SyncEpochChangeMidRun,
//! SyncPurgeRequestOrder, SyncReceiptOrderVisibilityRace and FirstSyncWitnessReceiptLoop.
use anyhow::{bail, Result};
use mindoodb_core::bloom::BloomSummary;
use mindoodb_core::crypto::Witness;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::Document;
use mindoodb_core::lock::Mutex;
use mindoodb_core::store::Cursor;
use mindoodb_core::tenant::Kind;
use mindoodb_core::transfer::{phases, place_key, sync, Ack, Class, Head, Options, Outcome, Peer, Phase, Places, Progress, Rejected, Scan};
use mindoodb_core::{Entry, EntryMeta, Identity, Store, Tenant};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

mod common;
use common::*;

fn me() -> &'static Identity {
    static ME: OnceLock<Identity> = OnceLock::new();
    ME.get_or_init(|| people().me.unlock(PW).unwrap())
}
/// Entries of as many documents.
fn entries(n: usize) -> Vec<Entry> {
    let ring = bag().ring(T);
    (0..n).map(|i| Document::create(&ring, me(), &[("n", json!(i))]).unwrap().1).collect()
}
fn ids(entries: &[Entry]) -> Vec<String> {
    entries.iter().map(|e| e.meta.id.clone()).collect()
}
fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

/// A store that says what it was asked, and can refuse, wait and sign.
struct Spy {
    store: Arc<Mutex<Store>>,
    calls: Mutex<Vec<&'static str>>,
    offered: Mutex<Vec<String>>,
    scans: Mutex<Vec<Option<i64>>>,
    refuse: Mutex<HashMap<String, Class>>,
    epoch: Mutex<Option<String>>,
    /// Milliseconds until `get` answers.
    wait: fn(&[EntryMeta]) -> u64,
    running: AtomicUsize,
    most: AtomicUsize,
    witness: Option<Witness>,
}
fn spy(store: Arc<Mutex<Store>>) -> Spy {
    Spy {
        store,
        calls: Mutex::default(),
        offered: Mutex::default(),
        scans: Mutex::default(),
        refuse: Mutex::default(),
        epoch: Mutex::default(),
        wait: |_| 0,
        running: AtomicUsize::new(0),
        most: AtomicUsize::new(0),
        witness: None,
    }
}
fn with(entries: &[Entry]) -> Spy {
    let mut s = Store::in_memory().unwrap();
    s.put(entries).unwrap();
    spy(Arc::new(Mutex::new(s)))
}
impl Spy {
    fn refusing(self, id: &str, class: Class) -> Self {
        self.refuse.lock().unwrap().insert(id.into(), class);
        self
    }
    fn called(&self, what: &'static str) {
        self.calls.lock().unwrap().push(what);
    }
    fn calls(&self) -> Vec<&'static str> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }
    fn times_offered(&self, id: &str) -> usize {
        self.offered.lock().unwrap().iter().filter(|i| *i == id).count()
    }
    fn ids(&self) -> Vec<String> {
        sorted(self.store.lock().unwrap().all_ids().unwrap())
    }
    fn add(&self, entries: &[Entry]) {
        self.store.lock().unwrap().put(entries).unwrap();
    }
}
impl Peer for Spy {
    fn identity(&self) -> Result<String> {
        self.store.identity()
    }
    fn head(&self) -> Result<Head> {
        self.called("head");
        let mut h = self.store.head()?;
        if let Some(e) = &*self.epoch.lock().unwrap() {
            h.epoch.clone_from(e);
        }
        Ok(h)
    }
    fn scan(&self, cursor: Option<&Cursor>, limit: usize) -> Result<Scan> {
        self.called("scan");
        self.scans.lock().unwrap().push(cursor.map(|c| c.receipt_order));
        let mut p = self.store.scan(cursor, limit)?;
        if let Some(e) = &*self.epoch.lock().unwrap() {
            p.epoch = Some(e.clone());
        }
        Ok(p)
    }
    fn bloom(&self) -> Result<BloomSummary> {
        self.called("bloom");
        self.store.bloom()
    }
    fn has(&self, ids: &[String]) -> Result<HashSet<String>> {
        self.called("has");
        self.store.has(ids)
    }
    fn get(&self, metas: &[EntryMeta]) -> Result<Vec<Entry>> {
        self.called("get");
        self.most.fetch_max(self.running.fetch_add(1, SeqCst) + 1, SeqCst);
        std::thread::sleep(Duration::from_millis((self.wait)(metas)));
        let r = self.store.get(metas);
        self.running.fetch_sub(1, SeqCst);
        r
    }
    fn put(&self, mut entries: Vec<Entry>) -> Result<Ack> {
        self.called("put");
        self.offered.lock().unwrap().extend(ids(&entries));
        let refuse = self.refuse.lock().unwrap();
        let mut rejected = vec![];
        entries.retain(|e| match refuse.get(&e.meta.id) {
            Some(class) => {
                rejected.push(Rejected { id: e.meta.id.clone(), reason: format!("refused {}", e.meta.id), class: *class });
                false
            }
            None => true,
        });
        let mut receipts: Vec<EntryMeta> = vec![];
        if let Some(w) = &self.witness {
            for e in &mut entries {
                w.stamp(&mut e.meta, "main", mindoodb_core::now_ms());
                receipts.push(e.meta.clone());
            }
        }
        self.store.put(entries)?;
        Ok(Ack { receipts, rejected })
    }
    fn receipts(&self, receipts: &[EntryMeta]) -> Result<()> {
        self.store.receipts(receipts)
    }
}
fn places() -> Mutex<Store> {
    Mutex::new(Store::in_memory().unwrap())
}
fn run(from: &dyn Peer, to: &dyn Peer, places: &dyn Places, o: Options) -> Outcome {
    sync(from, to, places, &o).unwrap()
}
fn hold(max: u32) -> Options<'static> {
    Options { hold: Some(max), ..Default::default() }
}

// ---- SyncRejectionClasses.test.ts

// ts: SyncRejectionClasses › an untrusted key holds the cursor, because the key is expected to arrive
// ts: SyncRejectionClasses › a %s rejection does not hold the cursor
// ts: SyncRejectionClasses › a policy rejection is offered once, not on every run forever
// ts: SyncRejectionClasses › the cursor reaches the end, so an idle run scans nothing
// ts: SyncRejectionClasses › a client never holds, whatever the class
#[test]
fn what_a_refusal_means_for_the_next_run() {
    let all = entries(3);
    let bad = &all[1].meta.id;
    let source = with(&all);
    let (target, p) = (with(&[]).refusing(bad, Class::UntrustedKey), places());
    assert!(run(&source, &target, &p, hold(20)).held);
    let second = run(&source, &target, &p, hold(20));
    assert!(second.held && second.abandoned.is_empty());
    assert_eq!(target.times_offered(bad), 2);
    // As soon as it is taken, all is well.
    target.refuse.lock().unwrap().clear();
    let third = run(&source, &target, &p, hold(20));
    assert_eq!((third.held, third.transferred, target.ids()), (false, 1, sorted(ids(&all))));

    for class in [Class::Policy, Class::Purged, Class::RevokedKey, Class::Signature, Class::Exists] {
        let (target, p) = (with(&[]).refusing(bad, class), places());
        let first = run(&source, &target, &p, hold(20));
        assert_eq!((first.rejected.len(), first.abandoned.len(), first.held, first.scanned), (1, 1, false, 3));
        assert_eq!(target.ids(), sorted(vec![all[0].meta.id.clone(), all[2].meta.id.clone()]));
        for _ in 0..4 {
            assert_eq!(run(&source, &target, &p, hold(20)), Outcome::default());
        }
        assert_eq!(target.times_offered(bad), 1);
    }
    let (target, p) = (with(&[]).refusing(bad, Class::UntrustedKey), places());
    for _ in 0..3 {
        assert!(!run(&source, &target, &p, Options::default()).held);
    }
    assert_eq!(target.times_offered(bad), 1);
}

// ts: SyncRejectionClasses › holds at the self-resolving rejection even when a final one comes first
// ts: SyncRejectionClasses › gives up on a self-resolving rejection that never resolves
// ts: SyncRejectionClasses › forgets the retry budget once the cursor moves on
// ts: SyncRejectionClasses › the retry budget restarts when the cursor waits on a different entry
#[test]
fn waiting_has_an_end() {
    let all = entries(3);
    let name = |i: usize| all[i].meta.id.clone();
    let source = with(&all);
    let target = with(&[]).refusing(&name(0), Class::Purged).refusing(&name(1), Class::UntrustedKey);
    let (p, key) = (places(), place_key(&source, &target).unwrap());
    let place = || p.place(&key).unwrap().unwrap();
    assert!(run(&source, &target, &p, hold(3)).held);
    assert_eq!((place().cursor.unwrap().id, place().hold), (name(0), Some((name(1), 1))));
    for _ in 0..2 {
        let r = run(&source, &target, &p, hold(3));
        assert!(r.held && r.abandoned.is_empty());
    }
    let last = run(&source, &target, &p, hold(3));
    assert_eq!((last.held, last.abandoned.iter().map(|r| r.id.clone()).collect::<Vec<_>>()), (false, vec![name(1)]));
    assert_eq!(place().hold, None);
    assert_eq!(run(&source, &target, &p, hold(3)), Outcome::default());

    // Each entry has attempts of its own; also the very first one.
    let target = with(&[]).refusing(&name(0), Class::UntrustedKey).refusing(&name(1), Class::UntrustedKey);
    let (p, key) = (places(), place_key(&source, &target).unwrap());
    let hold_now = || p.place(&key).unwrap().unwrap().hold;
    run(&source, &target, &p, hold(2));
    run(&source, &target, &p, hold(2));
    assert_eq!(hold_now(), Some((name(0), 2)));
    target.refuse.lock().unwrap().remove(&name(0));
    let third = run(&source, &target, &p, hold(2));
    assert!(third.held && third.abandoned.is_empty());
    assert_eq!(hold_now(), Some((name(1), 1)));
}

// ---- SyncFastPaths.test.ts

// ts: SyncFastPaths › an empty source ends the sync before touching the target
// ts: SyncFastPaths › an empty target is filled without bloom or existence checks
// ts: SyncFastPaths › a non-empty target still skips entries it already has
// ts: SyncFastPaths › a small delta into a large target asks for the ids instead of the bloom
#[test]
fn nothing_is_asked_in_vain() {
    let all = entries(5);
    let (source, target) = (with(&[]), with(&all[..1]));
    assert_eq!(run(&source, &target, &places(), Options::default()), Outcome::default());
    assert_eq!((source.calls(), target.calls()), (vec!["head"], vec![]));

    let (source, target) = (with(&all), with(&[]));
    assert_eq!(run(&source, &target, &places(), Options { page: 2, ..Default::default() }).transferred, 5);
    assert_eq!(target.ids(), sorted(ids(&all)));
    assert!(!target.calls().iter().any(|c| ["has", "bloom"].contains(c)) && !source.calls().contains(&"bloom"));

    let target = with(&all[1..2]);
    assert_eq!(run(&source, &target, &places(), Options::default()).transferred, 4);
    assert_eq!(target.times_offered(&all[1].meta.id), 0);

    let many = entries(500);
    let (source, target, p) = (with(&many), with(&many), places());
    assert_eq!(run(&source, &target, &p, Options::default()).transferred, 0);
    assert!(target.calls().contains(&"bloom"));
    source.add(&all[..1]);
    assert_eq!(run(&source, &target, &p, Options::default()).transferred, 1);
    let calls = target.calls();
    assert!(!calls.contains(&"bloom") && calls.contains(&"has"));
}

// ts: SyncFastPaths › the next page transfers while the previous one is processed
// ts: SyncFastPaths › a processing error fails the sync
#[test]
fn pages_are_processed_meanwhile() {
    let all = entries(4);
    let (source, target) = (with(&all), with(&[]));
    let events = Mutex::new(vec![]);
    let page = AtomicUsize::new(0);
    let after = || {
        let n = page.fetch_add(1, SeqCst) + 1;
        events.lock().unwrap().push((n, "start", target.ids().len()));
        std::thread::sleep(Duration::from_millis(60));
        events.lock().unwrap().push((n, "end", target.ids().len()));
        Ok(())
    };
    run(&source, &target, &places(), Options { page: 2, after_page: Some(&after), ..Default::default() });
    let events = events.into_inner().unwrap();
    // The second page is there before the first one is done with.
    assert_eq!(events.iter().map(|e| (e.0, e.1)).collect::<Vec<_>>(), [(1, "start"), (1, "end"), (2, "start"), (2, "end")]);
    assert_eq!(events[1].2, 4);

    let breaks = || bail!("index broke");
    let o = Options { page: 2, after_page: Some(&breaks), ..Default::default() };
    assert_eq!(why(sync(&source, &with(&[]), &places(), &o)), "index broke");
}

// ---- SyncEpochChangeMidRun.test.ts

/// Answers from `before` until its first page was read, then from `after`.
struct Moving {
    before: Spy,
    after: Spy,
    moved: AtomicBool,
    /// Older servers do not name the epoch of a page.
    tells: bool,
}
impl Moving {
    fn now(&self) -> &Spy {
        if self.moved.load(SeqCst) {
            &self.after
        } else {
            &self.before
        }
    }
}
impl Peer for Moving {
    fn identity(&self) -> Result<String> {
        Ok("server".into())
    }
    fn head(&self) -> Result<Head> {
        self.now().head()
    }
    fn scan(&self, cursor: Option<&Cursor>, limit: usize) -> Result<Scan> {
        let mut p = self.now().scan(cursor, limit)?;
        self.moved.store(true, SeqCst);
        p.epoch = p.epoch.filter(|_| self.tells);
        Ok(p)
    }
    fn bloom(&self) -> Result<BloomSummary> {
        self.now().bloom()
    }
    fn has(&self, ids: &[String]) -> Result<HashSet<String>> {
        self.now().has(ids)
    }
    fn get(&self, metas: &[EntryMeta]) -> Result<Vec<Entry>> {
        self.now().get(metas)
    }
    fn put(&self, entries: Vec<Entry>) -> Result<Ack> {
        self.now().put(entries)
    }
}

// ts: SyncEpochChangeMidRun › restarts with a full scan and transfers everything
// ts: SyncEpochChangeMidRun › without page epochs (older servers) the run misses entries until the next sync
#[test]
fn source_moves_meanwhile() {
    let all = entries(40);
    let pages = || Options { page: 10, ..Default::default() };
    let moving = |tells| {
        let after = with(&all[..10]);
        after.add(&all[10..]);
        Moving { before: with(&all[10..]), after, moved: AtomicBool::new(false), tells }
    };
    let (target, p) = (with(&[]), places());
    let r = run(&moving(true), &target, &p, pages());
    assert_eq!((r.cancelled, target.ids()), (false, sorted(ids(&all))));

    let (target, p, source) = (with(&[]), places(), moving(false));
    run(&source, &target, &p, pages());
    assert!(target.ids().len() < 40);
    run(&source, &target, &p, pages());
    assert_eq!(target.ids(), sorted(ids(&all)));
}

/// Says that there is more, but not where it goes on.
struct Endless(Spy, fn(Option<Cursor>) -> Option<Cursor>);
impl Peer for Endless {
    fn identity(&self) -> Result<String> {
        self.0.identity()
    }
    fn head(&self) -> Result<Head> {
        self.0.head()
    }
    fn scan(&self, cursor: Option<&Cursor>, limit: usize) -> Result<Scan> {
        let p = self.0.scan(cursor, limit)?;
        Ok(Scan { has_more: true, next_cursor: (self.1)(cursor.cloned().or(p.next_cursor)), ..p })
    }
    fn bloom(&self) -> Result<BloomSummary> {
        self.0.bloom()
    }
    fn has(&self, ids: &[String]) -> Result<HashSet<String>> {
        self.0.has(ids)
    }
    fn get(&self, metas: &[EntryMeta]) -> Result<Vec<Entry>> {
        self.0.get(metas)
    }
    fn put(&self, entries: Vec<Entry>) -> Result<Ack> {
        self.0.put(entries)
    }
}
#[test]
fn a_source_without_end() {
    for next in [|_| None, |c| c, |c: Option<Cursor>| c.map(|c| Cursor { receipt_order: c.receipt_order - 1, ..c })] {
        let e = sync(&Endless(with(&entries(3)), next), &with(&[]), &places(), &Options::default());
        assert!(e.err().unwrap().to_string().contains("but not where"));
    }
}

// ---- SyncPurgeRequestOrder.test.ts

// ts: SyncPurgeRequestOrder › keeps creates first and puts purge requests in a last phase of their own
// ts: SyncPurgeRequestOrder › is unchanged without purge requests
#[test]
fn order_within_a_page() {
    let sample = entries(1)[0].meta.clone();
    let order = |all: &[(&str, &str)]| {
        let metas = all.iter().map(|(id, kind)| EntryMeta { id: id.to_string(), entry_type: kind.to_string(), ..sample.clone() });
        phases(metas.collect()).into_iter().map(|p| p.into_iter().map(|m| m.id).collect::<Vec<_>>()).collect::<Vec<_>>()
    };
    let create = "doc_create";
    let all = [("a_d_1", create), ("a_d_2", "doc_delete"), ("purgereq_x_d_0", create), ("b_d_1", create)];
    assert_eq!(order(&all), [vec!["a_d_1", "b_d_1"], vec!["a_d_2"], vec!["purgereq_x_d_0"]]);
    assert_eq!(order(&[("a_d_1", create), ("a_d_2", "doc_change")]), [["a_d_1"], ["a_d_2"]]);
    assert_eq!(order(&[("c", "doc_change")]), [["c"]]);
}

// ---- FirstSyncWitnessReceiptLoop.test.ts

// ts: FirstSyncWitnessReceiptLoop › scans every source entry exactly once and transfers each entry exactly once
#[test]
fn receipts_do_not_prolong_the_first_push() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    contacts(&db, 6);
    let all = db.store().all_ids().unwrap();
    assert!(all.len() >= 12);
    let mut server = with(&[]);
    server.witness = Some(Witness::from_seed(&[7; 32]).unwrap());
    let most = AtomicUsize::new(0);
    let progress = |p: &Progress| _ = most.fetch_max(p.scanned, SeqCst);
    let push = || db.push_to(&server, &Options { page: 4, progress: Some(&progress), ..Default::default() }).unwrap();
    let r = push();
    assert_eq!((r.cancelled, r.transferred, r.scanned, most.load(SeqCst)), (false, all.len(), all.len(), all.len()));
    assert_eq!(server.ids(), sorted(all.clone()));
    assert!(db.store().get(&all).unwrap().iter().all(|e| e.meta.received_at.is_some()));
    assert_eq!((push().transferred, push().transferred), (0, 0));
}

// ---- Sync.test.ts

fn contacts(db: &Db, n: usize) {
    for i in 0..n {
        let mut d = db.create(None, &[]).unwrap();
        db.change(&mut d, &[("name", json!(format!("Contact {i}")))]).unwrap();
    }
}
/// What people wrote, without `_attachments` and `_lastModified`.
fn written(d: &Document) -> serde_json::Value {
    let mut v = d.to_json().unwrap();
    v.as_object_mut().unwrap().retain(|k, _| !k.starts_with('_'));
    v
}
/// Two people with stores of their own.
fn two() -> (Tenant, Tenant) {
    let a = tenant();
    a.register_user(&people().admin_key, &people().other.to_public(), Some("laptop")).unwrap();
    let b = Tenant::open(T, admin_pem(), &people().other, PW, bag(), None).unwrap();
    let directory = b.open_db("directory").unwrap();
    assert!(directory.doc_ids(&[]).unwrap().is_empty());
    directory.pull_from(&*a.open_db("directory").unwrap().peer(Kind::Docs).unwrap(), &Options::default()).unwrap();
    assert!(!directory.doc_ids(&[]).unwrap().is_empty());
    (a, b)
}
fn spied(t: &Tenant, db: &str) -> Spy {
    spy(t.open_db(db).unwrap().peer(Kind::Docs).unwrap())
}

// ts: Sync › should sync data from first user to second user using pullChangesFrom
// ts: Sync › pullChangesFrom should return SyncResult with transferred count
// ts: Sync › should accept a MindooDB instance instead of a store
// ts: Sync › pullChangesFrom should emit progress callbacks
#[test]
fn from_one_person_to_another() {
    let (a, b) = two();
    let (mine, theirs) = (a.open_db("contacts").unwrap(), b.open_db("contacts").unwrap());
    let doc = mine.create(None, &[]).unwrap();
    mine.change(&mut mine.get(&doc.id).unwrap(), &[("name", json!("John Doe")), ("phone", json!("+1234567890"))]).unwrap();
    let store = mine.peer(Kind::Docs).unwrap();
    let seen = Mutex::new(vec![]);
    let progress = |p: &Progress| seen.lock().unwrap().push(p.clone());
    let first = theirs.pull_from(&*store, &Options { progress: Some(&progress), ..Default::default() }).unwrap();
    assert!(first.transferred > 0 && first.payload_bytes > 0 && !first.cancelled);
    let seen = seen.into_inner().unwrap();
    assert!(seen.iter().any(|p| p.phase == Phase::Transferring));
    let last = seen.last().unwrap();
    assert_eq!((last.phase, last.transferred, last.bytes), (Phase::Complete, first.transferred, first.payload_bytes));
    assert_eq!(theirs.pull_from(&*store, &Options::default()).unwrap(), Outcome::default());

    assert_eq!(theirs.doc_ids(&[]).unwrap(), std::slice::from_ref(&doc.id));
    let mut d = theirs.get(&doc.id).unwrap();
    assert_eq!(written(&d), json!({ "name": "John Doe", "phone": "+1234567890" }));
    theirs.change(&mut d, &[("name", json!("John Smith")), ("address", json!("123 Main St"))]).unwrap();
    theirs.push_to(&*store, &Options::default()).unwrap();
    let d = mine.get(&doc.id).unwrap();
    assert_eq!(written(&d), json!({ "name": "John Smith", "phone": "+1234567890", "address": "123 Main St" }));
    assert!(d.last_modified >= doc.last_modified);
}

// ts: Sync › should sync encrypted document through intermediate user who does not have the decryption key
#[test]
fn through_someone_without_the_key() {
    let (a, b) = two();
    let c = Tenant::open(T, admin_pem(), &people().me, PW, bag(), None).unwrap();
    for t in [&a, &c] {
        t.keys().set(T, "secret-project-key", vec![9; 32], None).unwrap();
    }
    let pull = |to: &Tenant, from: &Tenant, db: &str| {
        let store = from.open_db(db).unwrap().peer(Kind::Docs).unwrap();
        to.open_db(db).unwrap().pull_from(&*store, &Options::default()).unwrap()
    };
    let secret = a.open_db("secrets").unwrap();
    let values = json!({ "title": "Project Alpha", "createdBy": "user1" }).as_object().unwrap().clone();
    let doc = secret.create_doc(NewDoc { key_id: Some("secret-project-key"), values, ..Default::default() }).unwrap();
    assert!(pull(&b, &a, "secrets").transferred > 0);
    let between = b.open_db("secrets").unwrap();
    assert!(between.list(&[]).unwrap().is_empty() && !between.store().all_ids().unwrap().is_empty());
    pull(&c, &b, "directory");
    pull(&c, &b, "secrets");
    let theirs = c.open_db("secrets").unwrap();
    let mut d = theirs.get(&doc.id).unwrap();
    assert_eq!(d.get("title").unwrap(), Some(json!("Project Alpha")));
    theirs.change(&mut d, &[("modifiedBy", json!("user3"))]).unwrap();
    theirs.push_to(&*between.peer(Kind::Docs).unwrap(), &Options::default()).unwrap();
    between.push_to(&*secret.peer(Kind::Docs).unwrap(), &Options::default()).unwrap();
    let end = json!({ "title": "Project Alpha", "createdBy": "user1", "modifiedBy": "user3" });
    assert_eq!(written(&secret.get(&doc.id).unwrap()), end);
}

// ts: Sync › idle re-sync skips the metadata scan entirely (0 scan pages)
// ts: Sync › resumes the scan from the persisted cursor when the source has new entries
// ts: Sync › epoch change on the source discards the cursor and forces a full re-scan
// ts: Sync › forceFullScan bypasses the persisted cursor
// ts: Sync › in-memory stores expose a store head that rotates on clearAllLocalData
#[test]
fn continues_where_it_stopped() {
    let (a, b) = two();
    let (mine, theirs) = (a.open_db("contacts").unwrap(), b.open_db("contacts").unwrap());
    contacts(&mine, 1);
    let source = spied(&a, "contacts");
    let pull = |o: Options| {
        source.scans.lock().unwrap().clear();
        let r = theirs.pull_from(&source, &o).unwrap();
        (r.transferred, source.scans.lock().unwrap().clone())
    };
    assert!(pull(Options::default()).0 > 0);
    assert_eq!(pull(Options::default()), (0, vec![]));
    let before = source.head().unwrap();
    contacts(&mine, 1);
    let (n, scans) = pull(Options::default());
    assert_eq!((n > 0, scans), (true, vec![Some(before.max_receipt_order)]));
    assert_eq!(theirs.doc_ids(&[]).unwrap().len(), 2);
    assert_eq!(pull(Options { everything: true, ..Default::default() }), (0, vec![None]));
    *source.epoch.lock().unwrap() = Some("another".into());
    assert_eq!(pull(Options::default()), (0, vec![None]));
    *source.epoch.lock().unwrap() = None;

    let after = source.head().unwrap();
    assert!(after.epoch == before.epoch && after.max_receipt_order > before.max_receipt_order);
    mine.store().clear().unwrap();
    assert_ne!(source.head().unwrap().epoch, before.epoch);
}

// ts: Sync › runs transfer batches concurrently up to maxConcurrentBatches
// ts: Sync › maxConcurrentBatches=1 keeps transfers strictly sequential
// ts: Sync › stores every document's create before its changes, even when create batches are slower
// ts: Sync › pullChangesFrom should expose transfer batch progress for chunked syncs
#[test]
fn several_batches_at_a_time() {
    let (a, b) = two();
    let (mine, theirs) = (a.open_db("contacts").unwrap(), b.open_db("contacts").unwrap());
    contacts(&mine, 4);
    let mut source = spied(&a, "contacts");
    source.wait = |metas| if metas.iter().any(|m| m.entry_type == "doc_create") { 40 } else { 1 };
    let batches = Mutex::new(vec![]);
    let progress = |p: &Progress| batches.lock().unwrap().extend(p.batch.map(|(_, of)| (of, p.batch_size)));
    let r = theirs.pull_from(&source, &Options { batch: 1, parallel: 3, progress: Some(&progress), ..Default::default() }).unwrap();
    assert!(!r.cancelled && r.transferred >= 8);
    assert!((2..=3).contains(&source.most.load(SeqCst)));
    let batches = batches.into_inner().unwrap();
    assert!(batches.len() > 1 && batches.iter().all(|b| b.0 > 1 && b.1 == 1));
    let stored = theirs.store().scan(None, 1000).unwrap().0;
    let first_change = stored.iter().position(|m| m.entry_type != "doc_create").unwrap();
    assert!(stored[first_change..].iter().all(|m| m.entry_type != "doc_create") && first_change == 4);
    assert_eq!(theirs.list(&[]).unwrap().len(), 4);

    let mut source = with(&entries(4));
    source.wait = |_| 5;
    run(&source, &with(&[]), &places(), Options { batch: 1, parallel: 1, ..Default::default() });
    assert_eq!(source.most.load(SeqCst), 1);
}

// ts: Sync › pullChangesFrom should support cancellation via AbortSignal
// ts: Sync › pullChangesFrom should keep partial counts when cancelled between transfer batches
// ts: Sync › abort during parallel batches keeps partial counts and cancels cleanly
#[test]
fn cancelled() {
    let all = entries(16);
    let mut source = with(&all);
    source.wait = |_| 5;
    let p = places();
    let stop = AtomicBool::new(true);
    let r = run(&source, &with(&[]), &p, Options { cancel: Some(&stop), ..Default::default() });
    assert_eq!((r.cancelled, r.transferred), (true, 0));
    for parallel in [1, 3] {
        let (target, stop) = (with(&[]), AtomicBool::new(false));
        let progress = |p: &Progress| stop.store(p.transferred > 0, SeqCst);
        let r =
            run(&source, &target, &p, Options { batch: 1, parallel, cancel: Some(&stop), progress: Some(&progress), ..Default::default() });
        assert!(r.cancelled && r.transferred > 0 && target.ids().len() == r.transferred && r.transferred < 16);
        // The rest comes next time.
        run(&source, &target, &p, Options::default());
        assert_eq!(target.ids(), sorted(ids(&all)));
    }
}

// ts: Sync › push completes despite a rejected entry and reports it in the SyncResult
#[test]
fn one_entry_is_refused() {
    let t = tenant();
    let db = t.open_db("contacts").unwrap();
    contacts(&db, 3);
    let all = db.store().all_ids().unwrap();
    let server = with(&[]).refusing(&all[1], Class::Signature);
    let r = db.push_to(&server, &Options::default()).unwrap();
    assert_eq!((r.cancelled, r.transferred, r.rejected.len()), (false, all.len() - 1, 1));
    assert_eq!((&r.rejected[0].id, &r.rejected), (&all[1], &r.abandoned));
    assert_eq!(server.ids(), sorted(all.iter().filter(|id| **id != all[1]).cloned().collect()));
}

/// Not in TypeScript: an entry that someone changed on the way does not stop the others.
#[test]
fn a_bad_entry_from_the_other_side() {
    let mut all = entries(3);
    all[1].data[20] ^= 1;
    let (source, target) = (with(&all), places());
    let r = run(&source, &target, &places(), Options::default());
    assert_eq!((r.transferred, r.rejected.len(), r.rejected[0].class), (2, 1, Class::Signature));
}

/// Not in TypeScript: a peer that says which database it is must have the same one.
#[test]
fn another_database() {
    struct Other(Spy);
    impl Peer for Other {
        fn identity(&self) -> Result<String> {
            self.0.identity()
        }
        fn holds(&self) -> Option<(String, Kind)> {
            Some(("invoices".into(), Kind::Docs))
        }
        fn head(&self) -> Result<Head> {
            self.0.head()
        }
        fn scan(&self, cursor: Option<&Cursor>, limit: usize) -> Result<Scan> {
            self.0.scan(cursor, limit)
        }
        fn bloom(&self) -> Result<BloomSummary> {
            self.0.bloom()
        }
        fn has(&self, ids: &[String]) -> Result<HashSet<String>> {
            self.0.has(ids)
        }
        fn get(&self, metas: &[EntryMeta]) -> Result<Vec<Entry>> {
            self.0.get(metas)
        }
        fn put(&self, entries: Vec<Entry>) -> Result<Ack> {
            self.0.put(entries)
        }
    }
    let t = tenant();
    let db = t.open_db("contacts").unwrap();
    let other = Other(with(&entries(1)));
    assert_eq!(why(db.pull_from(&other, &Options::default())), "Cannot pull entries from the incompatible store invoices/docs");
    assert_eq!(why(db.push_to(&other, &Options::default())), "Cannot push entries to the incompatible store invoices/docs");
}

// ts: SyncReceiptOrderVisibilityRace › a pull scan running while an earlier-receiptOrder entry is still being written must not permanently skip that entry
// ts: SyncReceiptOrderVisibilityRace › follow-up changes depending on a skipped entry stay pending and the document remains stale (Haven symptom)
#[test]
fn nothing_is_skipped_while_others_write() {
    // Several devices push into one store on disk while another one keeps pulling.
    let dir = Dir::new("race");
    let server = Mutex::new(Store::open_dir(&dir.0).unwrap());
    let all: Vec<Vec<Entry>> = (0..4).map(|_| entries(60)).collect();
    let target = with(&[]);
    let (p, left) = (places(), AtomicUsize::new(all.len()));
    std::thread::scope(|s| {
        for part in &all {
            let (server, left) = (&server, &left);
            s.spawn(move || {
                part.chunks(3).for_each(|c| _ = server.put(c.to_vec()).unwrap());
                left.fetch_sub(1, SeqCst);
            });
        }
        while left.load(SeqCst) > 0 {
            run(&server, &target, &p, Options { page: 7, ..Default::default() });
        }
    });
    run(&server, &target, &p, Options::default());
    assert_eq!(target.ids(), sorted(all.iter().flat_map(|part| ids(part)).collect()));
}
