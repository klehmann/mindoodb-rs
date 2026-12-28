//! Tests that run in a browser, on its private file system. `node bindings/web/check.cjs` builds
//! and runs them. Counterpart of the TypeScript suites under `__tests__/browser`, which test
//! the store in IndexedDB.
use mindoodb_core::cache::{CacheStore, SqliteCache};
use mindoodb_core::db::Db;
use mindoodb_core::draft::Part;
use mindoodb_core::entry::Entry;
use mindoodb_core::fulltext::TextConfig;
use mindoodb_core::join::NewTenant;
use mindoodb_core::keys::{KeyBag, WrappingKey};
use mindoodb_core::sqlite::Key;
use mindoodb_core::store::{ScanFilter, SqliteStores, Store, Stores};
use mindoodb_core::tenant::Kind;

use mindoodb_core::user::PrivateUserId;
use mindoodb_core::view::{Column, Order, View};
use mindoodb_core::{HttpClient, Tenant};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use wasm_bindgen::prelude::*;

const PW: &str = "user-password";

macro_rules! checks {
    ($($f:ident),* $(,)?) => {
        #[wasm_bindgen]
        pub fn check_names() -> Vec<String> {
            vec![$(stringify!($f).to_string()),*]
        }
        /// Fails with a panic. `args`: what the page hands over.
        #[wasm_bindgen]
        pub fn run_check(name: &str, args: &str) {
            console_error_panic_hook::set_once();
            match name {
                $(stringify!($f) => $f(&serde_json::from_str(args).unwrap()),)*
                _ => panic!("there is no check {name}"),
            }
        }
    };
}
checks![
    entries_by_id,
    which_are_here,
    one_content_for_several,
    the_first_stays,
    new_entries,
    pages_of_a_scan,
    in_the_order_of_arrival,
    of_one_document,
    by_type_and_time,
    summary_of_ids,
    a_document_goes,
    what_builds_on_what,
    databases_are_apart,
    many_databases,
    after_opening_again,
    clearing,
    planning_reads_only_these,
    before_the_reload,
    after_the_reload,
    a_tenant,
    another_password,
    categories_follow,
    a_deleted_document,
    a_draft,
    still_there_after_a_restart,
    a_damaged_file,
    a_local_cache,
    with_a_server,
];

fn stores() -> SqliteStores {
    SqliteStores::encrypted("/checks", Key::new([7; 32]))
}
fn store(db: &str) -> Store {
    stores().remove(db).unwrap();
    open(db)
}
fn open(db: &str) -> Store {
    Store::new(stores().open(db, Kind::Docs).unwrap()).unwrap()
}
fn entry_of(kind: &str, doc: &str, id: &str, content: &str, at: i64, after: &[&str]) -> Entry {
    let meta = json!({
        "entryType": kind, "id": id, "contentHash": content, "docId": doc, "dependencyIds": after, "createdAt": at,
        "createdByPublicKey": "test-public-key", "decryptionKeyId": "default", "signature": "AQIDBA==", "originalSize": 4, "encryptedSize": 5,
    });
    Entry { meta: serde_json::from_value(meta).unwrap(), data: vec![10, 20, 30, 40, 50] }
}
fn entry(doc: &str, id: &str, content: &str) -> Entry {
    entry_of("doc_change", doc, id, content, 1000, &[])
}
fn ids(all: &[&str]) -> Vec<String> {
    all.iter().map(|s| s.to_string()).collect()
}
fn sorted(mut all: Vec<String>) -> Vec<String> {
    all.sort();
    all
}

// ts: indexeddb-store.spec › should store and retrieve entries by id
// ts: indexeddb-store.spec › should return empty array for non-existent ids
fn entries_by_id(_: &Value) {
    let mut s = store("basic");
    s.put(&[entry("doc1", "id1", "content1")]).unwrap();
    let got = s.get(&ids(&["id1"])).unwrap();
    assert_eq!((got.len(), got[0].meta.doc_id.as_str(), &got[0].data[..]), (1, "doc1", &[10, 20, 30, 40, 50][..]));
    assert!(s.get(&ids(&["non-existent"])).unwrap().is_empty());
}

// ts: indexeddb-store.spec › should check which ids exist with hasEntries
// ts: indexeddb-store.spec › should get all entry ids
fn which_are_here(_: &Value) {
    let mut s = store("has");
    s.put(&[entry("doc1", "id1", "content1"), entry("doc2", "id2", "content2")]).unwrap();
    assert_eq!(sorted(s.present(&ids(&["id1", "id2", "id3"])).unwrap().into_iter().collect()), ["id1", "id2"]);
    assert_eq!(sorted(s.all_ids().unwrap()), ["id1", "id2"]);
}

// ts: indexeddb-store.spec › should deduplicate entries with same contentHash
fn one_content_for_several(_: &Value) {
    let mut s = store("dedup");
    s.put(&[entry("doc1", "id1", "same"), entry("doc2", "id2", "same")]).unwrap();
    let got = s.get(&ids(&["id1", "id2"])).unwrap();
    assert_eq!((got[0].meta.doc_id.as_str(), got[1].meta.doc_id.as_str()), ("doc1", "doc2"));
    assert_eq!(got[0].data, got[1].data);
    let stats = s.stats().unwrap();
    assert_eq!((stats.entries, stats.contents), (2, 1));
}

// ts: indexeddb-store.spec › should not overwrite entry with same id
fn the_first_stays(_: &Value) {
    let mut s = store("noop");
    s.put(&[entry("doc1", "id1", "content1")]).unwrap();
    s.put(&[entry("doc1", "id1", "content2")]).unwrap();
    assert_eq!(s.get(&ids(&["id1"])).unwrap()[0].meta.content_hash, "content1");
}

// ts: indexeddb-store.spec › should find new entries for specific document
// ts: indexeddb-store.spec › should find all new entries across documents
fn new_entries(_: &Value) {
    let mut s = store("new");
    s.put(&[entry("doc1", "id1", "c1"), entry("doc1", "id2", "c2"), entry("doc2", "id3", "c3")]).unwrap();
    let new = |doc: Option<&str>, known: &[&str]| -> Vec<String> {
        let all = s.scan_filtered(None, 100, &ScanFilter { doc_id: doc.map(String::from), ..Default::default() }).unwrap();
        all.entries.into_iter().map(|m| m.id).filter(|id| !known.contains(&id.as_str())).collect()
    };
    assert_eq!((new(Some("doc1"), &["id1"]), new(Some("doc2"), &[])), (ids(&["id2"]), ids(&["id3"])));
    assert_eq!(new(None, &["id1"]), ["id2", "id3"]);
}

// ts: indexeddb-store.spec › should scan entries with cursor pagination
fn pages_of_a_scan(_: &Value) {
    let mut s = store("scan");
    s.put(&[entry("doc1", "id1", "c1"), entry("doc1", "id2", "c2"), entry("doc2", "id3", "c3")]).unwrap();
    let page = |at| s.scan_filtered(at, 2, &ScanFilter::default()).unwrap();
    let one = page(None);
    let two = page(one.next.as_ref());
    let of = |p: &mindoodb_core::store::Page| (p.entries.iter().map(|m| m.id.clone()).collect::<Vec<_>>(), p.more);
    assert_eq!((of(&one), of(&two)), ((ids(&["id1", "id2"]), true), (ids(&["id3"]), false)));
}

// ts: indexeddb-store.spec › should scan entries by insertion order even when createdAt is older
fn in_the_order_of_arrival(_: &Value) {
    let mut s = store("arrival");
    s.put(&[entry_of("doc_change", "doc1", "id-newer", "c1", 3000, &[])]).unwrap();
    s.put(&[entry_of("doc_change", "doc1", "id-older", "c2", 1000, &[])]).unwrap();
    let all: Vec<_> = s.scan(None, 10).unwrap().0.into_iter().map(|m| (m.id, m.created_at, m.receipt_order)).collect();
    assert_eq!(all, [("id-newer".to_string(), 3000, Some(1)), ("id-older".to_string(), 1000, Some(2))]);
}

// ts: indexeddb-store.spec › should support doc filter in cursor scan
fn of_one_document(_: &Value) {
    let mut s = store("filter");
    s.put(&[entry("docA", "id1", "c1"), entry("docB", "id2", "c2"), entry("docA", "id3", "c3")]).unwrap();
    let all = s.scan_filtered(None, 100, &ScanFilter { doc_id: Some("docA".into()), ..Default::default() }).unwrap();
    assert_eq!(all.entries.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["id1", "id3"]);
}

// ts: indexeddb-store.spec › should find entries by type and date range
fn by_type_and_time(_: &Value) {
    let mut s = store("types");
    let one = |id, kind, at| entry_of(kind, "doc1", id, id, at, &[]);
    s.put(&[one("id1", "doc_create", 1000), one("id2", "doc_change", 2000), one("id3", "doc_create", 3000)]).unwrap();
    let count = |created_from, created_until| {
        let f = ScanFilter { entry_types: ids(&["doc_create"]), created_from, created_until, ..Default::default() };
        s.scan_filtered(None, 100, &f).unwrap().entries.len()
    };
    assert_eq!((count(None, None), count(Some(1500), Some(2500))), (2, 0));
}

// ts: indexeddb-store.spec › should include known IDs in bloom summary
// ts: indexeddb-store.spec › should return cached bloom summary and invalidate on writes
fn summary_of_ids(_: &Value) {
    let mut s = store("bloom");
    s.put(&[entry("doc1", "id1", "c1")]).unwrap();
    let of = |s: &Store| json!(s.bloom().unwrap());
    let one = of(&s);
    assert_eq!((&one["version"], &one["totalIds"], of(&s) == one), (&json!("bloom-v1"), &json!(1), true));
    assert!(!one["bitsetBase64"].as_str().unwrap().is_empty());
    s.put(&[entry("doc2", "id2", "c2")]).unwrap();
    assert_eq!(of(&s)["totalIds"], 2);
}

// ts: indexeddb-store.spec › should remove all entries for a document
// ts: indexeddb-store.spec › should clean up orphaned content after purge
fn a_document_goes(_: &Value) {
    let mut s = store("purge");
    s.put(&[entry("doc1", "id1", "unique"), entry("doc2", "id2", "shared"), entry("doc1", "id3", "shared")]).unwrap();
    s.purge_doc("doc1").unwrap();
    assert!(s.get(&ids(&["id1", "id3"])).unwrap().is_empty());
    assert!(!s.get(&ids(&["id2"])).unwrap()[0].data.is_empty());
    let stats = s.stats().unwrap();
    assert_eq!((stats.entries, stats.contents), (1, 1));
}

// ts: indexeddb-store.spec › should resolve dependency chain
// ts: indexeddb-store.spec › should stop at specified entry type
fn what_builds_on_what(_: &Value) {
    let mut s = store("chain");
    let one = |id, kind, after: &[&str]| entry_of(kind, "doc1", id, id, 1000, after);
    s.put(&[one("id1", "doc_create", &[]), one("id2", "doc_snapshot", &["id1"]), one("id3", "doc_change", &["id2"])]).unwrap();
    assert_eq!(s.resolve("id3", None, None).unwrap(), ["id1", "id2", "id3"]);
    assert_eq!(s.resolve("id3", Some("doc_snapshot"), None).unwrap(), ["id2", "id3"]);
}

// ts: indexeddb-store.spec › two stores with different dbId are isolated
fn databases_are_apart(_: &Value) {
    let (mut a, mut b) = (store("db-a"), store("db-b"));
    a.put(&[entry("doc1", "id1", "c1")]).unwrap();
    b.put(&[entry("doc2", "id2", "c2")]).unwrap();
    assert_eq!((a.all_ids().unwrap(), b.all_ids().unwrap()), (ids(&["id1"]), ids(&["id2"])));
    assert!(a.get(&ids(&["id2"])).unwrap().is_empty() && b.get(&ids(&["id1"])).unwrap().is_empty());
}

// ts: indexeddb-store.spec › should persist data across store re-open
fn after_opening_again(_: &Value) {
    let mut s = store("persist");
    s.put(&[entry("doc1", "id1", "c1")]).unwrap();
    let epoch = s.epoch.clone();
    drop(s);
    let s = open("persist");
    assert_eq!((s.get(&ids(&["id1"])).unwrap()[0].meta.doc_id.as_str(), &s.epoch), ("doc1", &epoch));
    assert!(stores().db_ids().unwrap().contains("persist"));
}

// ts: indexeddb-store.spec › clearAllLocalData should delete the IDB database
fn clearing(_: &Value) {
    let mut s = store("clear");
    s.put(&[entry("doc1", "id1", "c1")]).unwrap();
    s.clear().unwrap();
    assert!(s.all_ids().unwrap().is_empty());
    drop(s);
    assert!(open("clear").all_ids().unwrap().is_empty());
    // And without the file.
    let all = stores();
    all.remove("clear").unwrap();
    assert!(!all.has("clear", Kind::Docs) && !all.db_ids().unwrap().contains("clear"));
}

// ts: indexeddb-store.spec › should avoid whole-store getAll reads for batch materialization planning
// What SQLite reads instead of the whole table is the index of the document.
fn planning_reads_only_these(_: &Value) {
    let mut s = store("plan");
    let all: Vec<Entry> = ["a", "b", "c"]
        .iter()
        .flat_map(|d| {
            let (doc, create, change) = (format!("doc-{d}"), format!("doc-{d}-create"), format!("doc-{d}-change"));
            [entry_of("doc_create", &doc, &create, &create, 1, &[]), entry_of("doc_change", &doc, &change, &change, 2, &[&create])]
        })
        .collect();
    s.put(&all).unwrap();
    for d in ["doc-a", "doc-b"] {
        let plan = s.plan(d).unwrap();
        assert_eq!((plan.snapshot, plan.apply.len()), (None, 2));
    }
    assert_eq!(s.payloads_read(), 0);
}

// ts: indexeddb-store.spec › should persist data across page navigation
// ts: indexeddb-virtual-view.spec › IndexedDB store data survives page reload
// The page is loaded again between these two.
fn before_the_reload(_: &Value) {
    let mut s = store("reload");
    s.put(&[entry("doc1", "id1", "c1"), entry("doc2", "id2", "c2")]).unwrap();
}
fn after_the_reload(_: &Value) {
    let s = open("reload");
    assert_eq!(sorted(s.all_ids().unwrap()), ["id1", "id2"]);
    assert!(s.get(&ids(&["id1", "id2"])).unwrap().iter().all(|e| e.data == [10, 20, 30, 40, 50]));
}

fn tenant(id: &str) -> Tenant {
    founded(id).0
}
/// And how to open it again.
fn founded(id: &str) -> (Tenant, impl Fn() -> Tenant) {
    let dir = empty(id);
    let (user, admin) = (PrivateUserId::create("cn=user/o=mindoo", PW).unwrap(), PrivateUserId::create("cn=admin/o=mindoo", PW).unwrap());
    let (keys, admin_key) = (user.new_key_bag(PW).unwrap(), admin.unlock(PW).unwrap());
    let new = NewTenant {
        id,
        label: None,
        admin: &admin,
        admin_password: PW,
        user: &user,
        password: PW,
        keys,
        at: Some(dir.clone()).into(),
        admin_adds_devices: false,
        accept_old_entries: false,
    };
    let t = Tenant::create(new).unwrap();
    t.register_user(&admin_key, &user.to_public(), None).unwrap();
    let (id, admin, keys) = (id.to_string(), t.root_admin().to_string(), t.keys().save().unwrap());
    let again = move || {
        let wrapping = WrappingKey::derive(&user.user_encryption_key_pair.private_key, PW).unwrap();
        Tenant::open(&id, &admin, &user, PW, KeyBag::load(wrapping, &keys).unwrap(), Some(dir.clone())).unwrap()
    };
    (t, again)
}
/// A directory without anything from the last time.
fn empty(name: &str) -> PathBuf {
    let dir = PathBuf::from(format!("/{name}"));
    let files = crate::stores::names().unwrap();
    files.iter().filter(|f| Path::new(f).starts_with(&dir)).for_each(|f| crate::stores::delete(f).unwrap());
    dir
}
fn employee(db: &Db, name: &str, department: &str) -> String {
    db.create(None, &[("name", json!(name)), ("department", json!(department))]).unwrap().id
}

// ts: browser-runtime.spec › loads browser entrypoint and performs local document lifecycle
// ts: WasmSqliteDriver › holds a whole tenant
fn a_tenant(_: &Value) {
    let t = tenant("local");
    let db = t.open_db("notes").unwrap();
    let mut doc = db.create(None, &[]).unwrap();
    db.change(&mut doc, &[("title", json!("from-browser-runtime")), ("count", json!(1))]).unwrap();
    let all = db.doc_ids(&[]).unwrap();
    let read = db.get(&all[0]).unwrap().to_json().unwrap();
    assert_eq!((all.len(), &read["title"], &read["count"]), (1, &json!("from-browser-runtime"), &json!(1)));
    let file: Vec<u8> = (0..300_000u32).map(|i| (i * 31 % 251) as u8).collect();
    db.edit(&mut doc, |d| d.add_attachment("a.bin", "application/octet-stream", &file[..]).map(|_| ())).unwrap();
    let doc = db.get(&all[0]).unwrap();
    assert!(db.read_attachment(&doc, &doc.attachments().unwrap()[0].attachment_id).unwrap() == file);
}

// ts: browser-runtime.spec › changes identity password in the real browser bundle
fn another_password(_: &Value) {
    let old = PrivateUserId::create("cn=user/o=mindoo", "old-password").unwrap();
    let new = old.change_password("old-password", "new-password").unwrap();
    assert_eq!(json!(old.to_public()), json!(new.to_public()));
    let (old, new_) = (json!(old), json!(new));
    for pair in ["userSigningKeyPair", "userEncryptionKeyPair"] {
        assert_ne!(old[pair]["privateKey"]["ciphertext"], new_[pair]["privateKey"]["ciphertext"]);
        assert!(new_[pair]["privateKey"]["iterations"].as_i64().unwrap() > 0);
    }
    assert!(new.unlock("new-password").is_ok() && new.unlock("old-password").is_err());
}

/// Each category with the names in it.
fn listing(v: &View) -> Vec<String> {
    let mut nav = v.nav();
    nav.expand_all();
    let all: Vec<_> = nav.forward().map(|e| e.unwrap()).collect();
    all.iter().map(|e| if e.is_category { format!("[{}]", e.value.as_str().unwrap()) } else { e.text("name").unwrap() }).collect()
}
fn staff<'a>(db: &'a Db<'a>) -> View<'a> {
    View::of([Column::category("department"), Column::sorted("name", Order::Ascending)]).from(db).build().unwrap()
}

// ts: indexeddb-virtual-view.spec › updates categories and sorting after document changes
fn categories_follow(_: &Value) {
    let t = tenant("views");
    let db = t.open_db("employees").unwrap();
    let (alice, bob) = (employee(&db, "Alice", "Sales"), employee(&db, "Bob", "Sales"));
    employee(&db, "Charlie", "Engineering");
    let mut v = staff(&db);
    v.update().unwrap();
    assert_eq!(listing(&v), ["[Engineering]", "Charlie", "[Sales]", "Alice", "Bob"]);
    db.change(&mut db.get(&bob).unwrap(), &[("name", json!("Aaron")), ("department", json!("Engineering"))]).unwrap();
    db.change(&mut db.get(&alice).unwrap(), &[("name", json!("Zoe"))]).unwrap();
    v.update().unwrap();
    assert_eq!(listing(&v), ["[Engineering]", "Aaron", "Charlie", "[Sales]", "Zoe"]);
}

// ts: indexeddb-virtual-view.spec › deletion-only updates do not materialize deleted documents
fn a_deleted_document(_: &Value) {
    let t = tenant("deleting");
    let db = t.open_db("employees").unwrap();
    employee(&db, "Alice", "Sales");
    let bob = employee(&db, "Bob", "Sales");
    let mut v = staff(&db);
    v.update().unwrap();
    db.delete(&bob).unwrap();
    let read = db.store().payloads_read();
    v.update().unwrap();
    assert_eq!((listing(&v), db.store().payloads_read()), (ids(&["[Sales]", "Alice"]), read));
    db.undelete(&bob).unwrap();
    v.update().unwrap();
    assert_eq!(listing(&v), ["[Sales]", "Alice", "Bob"]);
}

// It starts with copies of the live indexes, which are in memory here.
fn a_draft(_: &Value) {
    let t = tenant("drafting");
    let live = t.open_db("employees").unwrap();
    live.set_text_setup(Some(&TextConfig { enabled: true, ..Default::default() })).unwrap();
    employee(&live, "Alice", "Sales");
    let bob = employee(&live, "Bob", "Sales");
    let found = |db: &Db, word: &str| db.search(word).unwrap().hits.len();
    assert_eq!(found(&live, "sales"), 2);
    let draft = t.start_draft(None).unwrap();
    let db = draft.open_db("employees").unwrap();
    assert_eq!(found(&db, "sales"), 2);
    employee(&db, "Carol", "Sales");
    db.delete(&bob).unwrap();
    let mut v = staff(&db);
    v.update().unwrap();
    assert_eq!(listing(&v), ["[Sales]", "Alice", "Carol"]);
    assert_eq!((found(&db, "carol"), found(&db, "bob"), found(&live, "carol"), found(&live, "bob")), (1, 0, 0, 1));
    draft.commit(Part::All).unwrap();
    assert_eq!((found(&live, "carol"), found(&live, "bob")), (1, 0));
}

// What was built from documents is in files, too, and none of them can be read without the user's keys.
fn still_there_after_a_restart(_: &Value) {
    let (t, again) = founded("kept");
    let look = |t: &Tenant| {
        let db = t.open_db("employees").unwrap();
        let mut v = View::of([Column::category("department"), Column::sorted("name", Order::Ascending)])
            .from(&db)
            .stored(&t.views().unwrap(), "staff", "1")
            .build()
            .unwrap();
        v.update().unwrap();
        let hits = db.search("sales").unwrap().hits.len();
        let read = db.store().payloads_read();
        (listing(&v), hits, db.summary().unwrap().position().generation, read)
    };
    let db = t.open_db("employees").unwrap();
    db.set_text_setup(Some(&TextConfig { enabled: true, ..Default::default() })).unwrap();
    for name in ["Alice", "Bob"] {
        employee(&db, name, "Sales");
    }
    drop(db);
    let (list, hits, generation, _) = look(&t);
    assert_eq!((&list[..], hits), (&ids(&["[Sales]", "Alice", "Bob"])[..], 2));
    t.save_caches().unwrap();
    drop(t);

    let files: Vec<_> = crate::stores::names().unwrap().into_iter().filter(|f| f.starts_with("/kept/")).collect();
    for name in ["employees/docs/store.db", "employees/summary.cache", "employees/fulltext.cache", "views.cache"] {
        assert!(files.contains(&format!("/kept/{name}")), "{name} is not in {files:?}");
    }
    for f in files.iter().filter(|f| !f.ends_with("/documents.cache")) {
        assert!(mindoodb_core::sqlite::open(Path::new(f), None).is_err(), "{f} can be read by everybody");
    }
    // The same rows as before, without reading a single document.
    assert_eq!(look(&again()), (list, 2, generation, 0));
}
/// All open at the same time, with everything there is beside the documents. WebKit has 250 files for a whole site.
fn many_databases(_: &Value) {
    let (t, again) = founded("many");
    for n in 0..100 {
        let db = t.open_db(&format!("db{n}")).unwrap();
        db.set_text_setup(Some(&TextConfig { enabled: true, ..Default::default() })).unwrap();
        employee(&db, "Alice", "Sales");
        db.summary().unwrap().update().unwrap();
    }
    t.save_caches().unwrap();
    let all = |db: &Db| db.doc_ids(&[]).unwrap();
    let before: Vec<_> = (0..100).map(|n| all(&t.open_db(&format!("db{n}")).unwrap())).collect();
    assert!(before.iter().all(|ids| !ids.is_empty()), "{:?}", before[0]);
    drop(t);
    assert!(crate::stores::names().unwrap().len() > 300);
    let t = again();
    for n in 0..100 {
        assert_eq!(all(&t.open_db(&format!("db{n}")).unwrap()), before[n], "db{n}");
    }
}
fn a_damaged_file(_: &Value) {
    let (t, again) = founded("damaged");
    employee(&t.open_db("employees").unwrap(), "Alice", "Sales");
    let count = |t: &Tenant| {
        let db = t.open_db("employees").unwrap();
        let s = db.summary().unwrap();
        s.update().unwrap();
        s.len().unwrap()
    };
    assert_eq!(count(&t), 1);
    drop(t);
    // As if it belonged to somebody else.
    let file = "/damaged/employees/summary.cache";
    crate::stores::delete(file).unwrap();
    let other = mindoodb_core::sqlite::open(Path::new(file), Some(&Key::new([9; 32]))).unwrap();
    other.execute_batch("CREATE TABLE t (a)").unwrap();
    drop(other);
    assert_eq!(count(&again()), 1);
}

// ts: WasmSqliteDriver › keeps a local cache
fn a_local_cache(_: &Value) {
    let file = empty("local-cache").join("cache");
    let cache = SqliteCache::open(&file).unwrap();
    for (id, value) in [("a", "a"), ("b", "b"), ("c", "c"), ("a", "A")] {
        cache.put("doc", id, value.as_bytes()).unwrap();
    }
    let read = |c: &SqliteCache| c.get_many("doc", &ids(&["c", "x", "a"])).unwrap();
    let there = [Some(b"c".to_vec()), None, Some(b"A".to_vec())];
    assert_eq!((&read(&cache)[..], sorted(cache.list("doc", "").unwrap())), (&there[..], ids(&["a", "b", "c"])));
    // One at a time, and it is still there for the next one.
    assert!(SqliteCache::open(&file).is_err());
    drop(cache);
    assert_eq!(read(&SqliteCache::open(&file).unwrap()), there);
}

// ts: browser-runtime.spec › syncs entries from browser through real HTTP sync endpoint
// With a whole tenant instead of single entries: everything the server has, and back.
fn with_a_server(args: &Value) {
    let (a, s) = (&args["account"], |v: &Value| v.as_str().unwrap().to_string());
    let user: PrivateUserId = serde_json::from_value(a["user"].clone()).unwrap();
    let password = s(&args["password"]);
    let wrapping = WrappingKey::derive(&user.user_encryption_key_pair.private_key, &password).unwrap();
    let bag = KeyBag::load(wrapping, &serde_json::from_value::<Vec<u8>>(args["keys"].clone()).unwrap()).unwrap();
    let id = s(&a["tenant"]);
    let t = Tenant::open(&id, &s(&a["admin_key"]), &user, &password, bag, Some(empty("synced"))).unwrap();
    let who = user.unlock(&password).unwrap();
    let sync = |db: &str| {
        let server = HttpClient::login(&s(&args["server"]), &id, db, &who).unwrap();
        let store = t.store(db, Kind::Docs).unwrap();
        (server.pull(&store).unwrap().transferred, server.push(&store).unwrap().transferred)
    };
    assert!(sync("directory").0 > 0);
    let db = t.open_db("notes").unwrap();
    assert!(sync("notes").0 >= 3);
    let title = |id: &String| s(&db.get(id).unwrap().to_json().unwrap()["title"]);
    assert!(db.doc_ids(&[]).unwrap().iter().any(|id| title(id) == "Welcome to MindooDB"));
    let new = db.create(None, &[("title", json!("From a browser"))]).unwrap().id;
    assert_eq!(sync("notes"), (0, 1));
    // Somebody who starts with nothing gets it, too.
    let (other, server) = (Mutex::new(Store::in_memory().unwrap()), HttpClient::login(&s(&args["server"]), &id, "notes", &who).unwrap());
    server.pull(&other).unwrap();
    assert!(other.lock().unwrap().has_doc(&new).unwrap());
}
