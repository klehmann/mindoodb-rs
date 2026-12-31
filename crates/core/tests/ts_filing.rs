//! Folders for documents, and views by folder.
mod common;
#[path = "common/crew.rs"]
mod crew;
use common::*;
use crew::crew;
use mindoodb_core::clock;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::expr::{parse, v, Context, Expr};
use mindoodb_core::filing::{Filing, FilingOptions, Folder, FolderChange, NewFolder, Pruned, Target};
use mindoodb_core::now_ms;
use mindoodb_core::query::Query;
use mindoodb_core::summary::{Progress, UpdateOptions};
use mindoodb_core::view::{Column, Order, Stats, TotalMode, View, ViewBuilder, ViewSource};
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::time::Duration;

fn values(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}
fn create(db: &Db, v: Value) -> String {
    db.create_docs(&[NewDoc { values: values(v), ..Default::default() }]).unwrap().remove(0).id
}
fn mail(db: &Db, subject: &str, at: i64) -> String {
    create(db, json!({ "type": "message", "subject": subject, "receivedAt": at, "isRead": false }))
}
fn sidecars(db: &Db) -> Vec<String> {
    let mut ids = db.doc_ids(&[]).unwrap();
    ids.retain(|id| id.starts_with("fil_"));
    ids.sort();
    ids
}
fn at_once() -> FilingOptions {
    FilingOptions { grace_ms: 0, ..Default::default() }
}
/// Every document with its folder.
fn rows(v: &View) -> Vec<String> {
    let mut n = v.nav();
    n.expand_all();
    let mut folder = String::from("-");
    let mut out = vec![];
    for e in n.forward() {
        let e = e.unwrap();
        match e.is_category {
            true => folder = e.value.as_str().unwrap_or("").into(),
            false => out.push(format!("{folder} > {}", e.values["subject"].as_str().unwrap())),
        }
    }
    out
}
fn built(b: ViewBuilder<'_>) -> View<'_> {
    let mut v = b.build().unwrap();
    v.update().unwrap();
    v
}
fn by_folder<'a>(mails: &Db<'a>, filing: &Filing<'a>, full: bool) -> ViewBuilder<'a> {
    let filter = v::and([v::eq(v::field("type"), "message"), v::in_any_folder("mail")]);
    let source = ViewSource::from(mails).named("mail").filter(filter);
    View::of([
        Column::category("folder").by(v::folders("mail")),
        Column::sorted("receivedAt", Order::Descending),
        Column::display("subject"),
        Column::total("unread", TotalMode::Sum).by(v::if_else(v::field("isRead"), 0, 1)),
    ])
    .with_filing("mail", filing.clone())
    .from(if full { source.full_documents() } else { source })
}

// ts: Filing › resolves and formats the three reference forms
// ts: Filing › rejects malformed references
#[test]
fn references() {
    let all = [
        ("doc_a", Target::new("t1", "mail", "doc_a")),
        ("mdbref:/crm/doc_b", Target::new("t1", "crm", "doc_b")),
        ("mdbref://t2/crm/doc_c", Target::new("t2", "crm", "doc_c")),
    ];
    for (text, target) in all {
        assert_eq!(Target::parse(text, "t1", "mail").unwrap(), target);
        assert_eq!(target.reference("t1", "mail"), text);
    }
    for bad in ["mdbref:/onlydb", "mdbref://t/db", "", "a/b", "mdbref:x", "mdbref:/a/b/c", "mdbref:///b/c"] {
        assert!(Target::parse(bad, "t1", "mail").is_err(), "{bad}");
    }
}

// ts: Filing › files, moves and removes without changing the filed document
#[test]
fn files_and_moves() {
    let t = tenant();
    let db = t.open_db("filing-db").unwrap();
    let id = create(&db, json!({ "type": "message", "subject": "Hello" }));
    let before = db.get(&id).unwrap();
    let f = db.filing("mail").unwrap();
    let inbox = f.create_folder(NewFolder { role: Some("inbox"), ..NewFolder::named("Inbox").with_id("inbox") }).unwrap();
    assert_eq!(inbox.id, "inbox");
    let a = f.create_folder(NewFolder::named("Project A")).unwrap().id;
    assert!(a.len() == 28 && a.starts_with("fld_") && a[4..].bytes().all(|b| b.is_ascii_hexdigit()));
    f.add(&id, &["inbox"]).unwrap();
    assert_eq!(f.folders_of(&id).unwrap(), ["inbox"]);
    f.move_to(&id, Some(&["inbox"]), &[&a]).unwrap();
    assert_eq!(f.folders_of(&id).unwrap(), std::slice::from_ref(&a));
    f.add(&id, &["inbox", &a]).unwrap();
    let mut both = vec!["inbox".to_string(), a.clone()];
    both.sort();
    assert_eq!(f.folders_of(&id).unwrap(), both);
    let contents = f.contents("inbox").unwrap();
    assert_eq!(contents.iter().map(|e| &e.reference).collect::<Vec<_>>(), [&id]);
    assert!(contents[0].at > 0);
    f.remove(&id, Some(&["inbox"])).unwrap();
    assert_eq!(f.folders_of(&id).unwrap(), [a]);
    f.remove(&id, None).unwrap();
    assert!(f.folders_of(&id).unwrap().is_empty());
    let after = db.get(&id).unwrap();
    assert_eq!((after.to_json().unwrap(), after.last_modified), (before.to_json().unwrap(), before.last_modified));
}

// ts: Filing › uses one deterministic, opaque sidecar per document and store
#[test]
fn one_sidecar() {
    let t = tenant();
    let db = t.open_db("filing-db").unwrap();
    let id = create(&db, json!({ "type": "message" }));
    let f = db.filing("mail").unwrap();
    f.add(&id, &["a"]).unwrap();
    f.add(&id, &["b"]).unwrap();
    f.move_to(&id, Some(&["a"]), &["c"]).unwrap();
    let ids = sidecars(&db);
    assert_eq!(ids.len(), 1);
    let (store, doc) = ids[0].strip_prefix("fil_").unwrap().split_once("_r").unwrap();
    let is_hex = |s: &str| s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    assert!(store.len() == 16 && doc.len() == 32 && is_hex(store) && is_hex(doc) && !ids[0].contains(&id));
    let data = db.get(&ids[0]).unwrap().to_json().unwrap();
    assert_eq!((&data["type"], &data["store"], &data["ref"]), (&json!("$filing"), &json!("mail"), &json!(id)));
    let mut there: Vec<&String> = data.as_object().unwrap().keys().filter(|k| k.starts_with("f:")).collect();
    there.sort();
    assert_eq!(there, ["f:b", "f:c"]);
    db.filing("crm").unwrap().add(&id, &["x"]).unwrap();
    let all = sidecars(&db);
    assert_eq!(all.len(), 2);
    assert_ne!(all[0][..20], all[1][..20]);
}

// ts: Filing › manages folder definitions and hides deleted folders
#[test]
fn folders() {
    let t = tenant();
    let db = t.open_db("filing-db").unwrap();
    let f = db.filing("mail").unwrap();
    let a = f.create_folder(NewFolder::named("A")).unwrap().id;
    let b = f.create_folder(NewFolder { parent: Some(&a), design: Some("mailfolder"), ..NewFolder::named("B") }).unwrap().id;
    let (one, two) = (create(&db, json!({ "n": 1 })), create(&db, json!({ "n": 2 })));
    f.add(&one, &[&a, &b]).unwrap();
    f.add(&two, &[&b]).unwrap();
    f.rename_folder(&a, "A renamed").unwrap();
    assert_eq!(f.folder(&a).unwrap().unwrap().name, "A renamed");
    let mut names: Vec<String> = f.folders().unwrap().into_iter().map(|f| f.name).collect();
    names.sort();
    assert_eq!(names, ["A renamed", "B"]);
    let whole = Folder { id: b.clone(), name: "B".into(), parent: Some(a.clone()), role: None, design: Some("mailfolder".into()) };
    assert_eq!(f.folder(&b).unwrap(), Some(whole.clone()));
    f.change_folder(&b, FolderChange { parent: Some(""), role: Some("archive"), ..Default::default() }).unwrap();
    assert_eq!(f.folder(&b).unwrap(), Some(Folder { parent: None, role: Some("archive".into()), ..whole }));

    f.delete_folder(&b, true).unwrap();
    assert_eq!(f.folder(&b).unwrap(), None);
    assert_eq!((f.folders_of(&one).unwrap(), f.folders_of(&two).unwrap(), f.count(&b).unwrap()), (vec![a], vec![], 0));
    f.create_folder(NewFolder::named("B again").with_id(&b)).unwrap();
    assert_eq!(f.folders_of(&two).unwrap(), std::slice::from_ref(&b));
    f.delete_folder(&b, false).unwrap();
    f.create_folder(NewFolder::named("B third").with_id(&b)).unwrap();
    assert!(f.folders_of(&two).unwrap().is_empty());
    assert!(why(f.rename_folder("nope", "x")).contains("does not exist"));
    assert!(why(f.rename_folder(&b, " ")).contains("non-empty"));
}

// ts: Filing › files documents of other databases and tenants by reference
// ts: Filing › rejects folder ids that would break category paths
#[test]
fn documents_from_elsewhere() {
    let t = tenant();
    let db = t.open_db("filing-db").unwrap();
    let f = db.filing("mail").unwrap();
    f.add("mdbref:/crm/doc_x", &["f1"]).unwrap();
    f.add(&Target::new("other", "crm", "doc_y"), &["f1"]).unwrap();
    let mut refs: Vec<String> = f.contents("f1").unwrap().into_iter().map(|e| e.reference).collect();
    refs.sort();
    assert_eq!(refs, ["mdbref://other/crm/doc_y", "mdbref:/crm/doc_x"]);
    assert_eq!(f.folders_of(&Target::new(T, "crm", "doc_x")).unwrap(), ["f1"]);
    for bad in ["a\\b", "", "a\nb", &"x".repeat(201)] {
        assert!(why(f.add("doc", &[bad])).starts_with("Invalid folder id"), "{bad}");
    }
    assert!(why(db.filing("")).contains("non-empty"));
}

// ts: FilingIndexJournal › appends small journal segments and restores snapshot + journal
// ts: FilingIndexJournal › keeps two writers on one key apart and survives a failed write
// ts: FilingIndexJournal › keeps the deletion tracking of filed documents across a restart
// ts: SummaryPositionRestart › reports nothing without changes, and what changed otherwise
#[test]
fn after_a_restart() {
    let dir = Dir::new("filing-restart");
    let gone;
    {
        let t = open_in(Some(dir.0.clone()));
        t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
        let db = t.open_db("mail").unwrap();
        let f = db.filing_with("mail", FilingOptions { auto_prune: false, ..Default::default() }).unwrap();
        for i in 0..30 {
            f.add(format!("doc_{i}").as_str(), &[["even", "odd"][i % 2]]).unwrap();
        }
        gone = create(&db, json!({ "n": 1 }));
        f.add(&gone, &["inbox"]).unwrap();
        assert_eq!(f.count("even").unwrap(), 15);
        t.save_caches().unwrap();
        // Not saved any more.
        f.move_to("doc_0", Some(&["even"]), &["done"]).unwrap();
        f.create_folder(NewFolder::named("Done").with_id("done")).unwrap();
        db.delete(&gone).unwrap();
    }
    for saved in [false, true] {
        let t = open_in(Some(dir.0.clone()));
        let db = t.open_db("mail").unwrap();
        // Only what is new has to be read.
        let read = RefCell::new(0);
        let note = |p: Progress| {
            *read.borrow_mut() = p.total;
            true
        };
        db.summary().unwrap().update_with(&UpdateOptions { progress: Some(&note), ..Default::default() }).unwrap();
        assert_eq!(read.take(), if saved { 0 } else { 3 });
        let f = db.filing_with("mail", FilingOptions { auto_prune: false, ..Default::default() }).unwrap();
        assert_eq!((f.folders_of("doc_0").unwrap(), f.folders_of("doc_1").unwrap()), (vec!["done".to_string()], vec!["odd".to_string()]));
        assert_eq!((f.folder("done").unwrap().unwrap().name.as_str(), f.count("even").unwrap()), ("Done", 14));
        // It still knows which of them are deleted.
        assert_eq!(f.prune(&[]).unwrap(), Pruned { removed: 0, pending: 1 });
        t.save_caches().unwrap();
    }
}
// ts: FilingPrune › removes deleted documents of the filing database automatically (grace period 0)
#[test]
fn forgets_deleted_documents() {
    let t = tenant();
    let db = t.open_db("mail").unwrap();
    let f = db.filing_with("mail", at_once()).unwrap();
    let (kept, gone) = (create(&db, json!({ "subject": "kept" })), create(&db, json!({ "subject": "gone" })));
    f.add(&kept, &["inbox"]).unwrap();
    f.add(&gone, &["inbox", "projA"]).unwrap();
    assert_eq!(f.count("inbox").unwrap(), 2);
    db.delete(&gone).unwrap();
    f.update().unwrap();
    assert!(f.folders_of(&gone).unwrap().is_empty());
    assert_eq!((f.folders_of(&kept).unwrap(), f.count("projA").unwrap()), (vec!["inbox".to_string()], 0));
}

// ts: FilingPrune › keeps deleted documents in their folders for the grace period (undelete brings them back)
#[test]
fn waits_before_it_forgets() {
    let t = tenant();
    let db = t.open_db("mail").unwrap();
    let f = db.filing("mail").unwrap();
    let ids = ["a", "b"].map(|s| create(&db, json!({ "subject": s })));
    for id in &ids {
        f.add(id, &["inbox"]).unwrap();
        db.delete(id).unwrap();
    }
    f.update().unwrap();
    assert_eq!(f.prune(&[]).unwrap(), Pruned { removed: 0, pending: 2 });
    assert_eq!(f.count("inbox").unwrap(), 2);
    db.undelete(&ids[1]).unwrap();
    clock::fix(Some(now_ms() + 31 * 24 * 60 * 60 * 1000));
    assert_eq!(f.prune(&[]).unwrap(), Pruned { removed: 1, pending: 0 });
    clock::fix(None);
    assert!(f.folders_of(&ids[0]).unwrap().is_empty());
    assert_eq!(f.folders_of(&ids[1]).unwrap(), ["inbox"]);
}

// ts: FilingPrune › touches documents of other databases only when they are given
#[test]
fn asks_other_databases_only_if_told() {
    let t = tenant();
    let (folders, crm) = (t.open_db("folders").unwrap(), t.open_db("crm").unwrap());
    let f = folders.filing_with("work", at_once()).unwrap();
    let deal = create(&crm, json!({ "subject": "deal" }));
    f.add(&Target::new(T, "crm", &deal), &["customerA"]).unwrap();
    crm.delete(&deal).unwrap();
    assert_eq!((f.prune(&[]).unwrap(), f.count("customerA").unwrap()), (Pruned::default(), 1));
    assert_eq!((f.prune(&[&crm]).unwrap(), f.count("customerA").unwrap()), (Pruned { removed: 1, pending: 0 }, 0));
}

// ts: FilingPrune › never removes documents this device cannot read
// ts: FilingReplicas › shows no row for a filed document the user cannot read, and the row once the key arrives
#[test]
fn documents_one_cannot_read() {
    let (f, people) = crew(&["alice", "bob"]);
    let (alice, bob) = (&people[0], &people[1]);
    alice.keys().set(T, "secret", vec![9; 32], None).unwrap();
    let db = alice.open_db("mail").unwrap();
    let new = |subject: &str, n: i64, key| {
        let doc =
            NewDoc { key_id: key, values: values(json!({ "type": "message", "subject": subject, "receivedAt": n })), ..Default::default() };
        db.create_docs(&[doc]).unwrap().remove(0).id
    };
    let (secret, open) = (new("secret", 2, Some("secret")), new("open", 1, None));
    let hers = db.filing("mail").unwrap();
    hers.add(&secret, &["inbox"]).unwrap();
    hers.add(&open, &["inbox"]).unwrap();
    f.sync("mail");
    let there = bob.open_db("mail").unwrap();
    let his = there.filing_with("mail", at_once()).unwrap();
    his.update().unwrap();
    assert_eq!(his.prune(&[]).unwrap(), Pruned::default());
    assert_eq!(his.folders_of(&secret).unwrap(), ["inbox"]);
    let mut views = [false, true].map(|full| built(by_folder(&there, &his, full)));
    views.iter().for_each(|v| assert_eq!(rows(v), ["inbox > open"]));
    let all = ["inbox > secret", "inbox > open"];
    assert_eq!(rows(&built(by_folder(&db, &hers, false))), all);
    bob.keys().set(T, "secret", vec![9; 32], None).unwrap();
    for v in &mut views {
        v.update().unwrap();
        assert_eq!(rows(v), all);
    }
}

// ts: FilingReplicas › converges when two replicas file the same document concurrently
#[test]
fn two_people_file_the_same() {
    let (f, people) = crew(&["alice", "bob"]);
    let (a, b) = (people[0].open_db("mail").unwrap(), people[1].open_db("mail").unwrap());
    let id = mail(&a, "shared", 1);
    f.sync("mail");
    let (hers, his) = (a.filing("mail").unwrap(), b.filing("mail").unwrap());
    hers.add(&id, &["inbox"]).unwrap();
    hers.add(&id, &["todo"]).unwrap();
    his.add(&id, &["projA"]).unwrap();
    his.move_to(&id, Some(&["projA"]), &["projB"]).unwrap();
    f.sync("mail");
    for f in [&hers, &his] {
        assert_eq!(f.folders_of(&id).unwrap(), ["inbox", "projB", "todo"]);
    }
    assert_eq!(sidecars(&a).len(), 1);
    assert_eq!(sidecars(&a), sidecars(&b));
    hers.remove(&id, Some(&["inbox"])).unwrap();
    his.add(&id, &["later"]).unwrap();
    f.sync("mail");
    assert_eq!(hers.folders_of(&id).unwrap(), ["later", "projB", "todo"]);
    assert_eq!(rows(&built(by_folder(&b, &his, false))), ["later > shared", "projB > shared", "todo > shared"]);
}

// ts: FilingViews › categorizes by folder, re-evaluates exactly the moved document and ignores foreign refs
#[test]
fn a_view_by_folder() {
    for full in [false, true] {
        let t = tenant();
        let db = t.open_db("mail").unwrap();
        let [one, two, three, _] = [("one", 1), ("two", 2), ("three", 3), ("unfiled", 4)].map(|(s, at)| mail(&db, s, at));
        let mut doc = db.get(&two).unwrap();
        db.change(&mut doc, &[("isRead", json!(true))]).unwrap();
        let f = db.filing("mail").unwrap();
        f.add(&one, &["inbox"]).unwrap();
        f.add(&two, &["inbox", "projA"]).unwrap();
        f.add(&three, &["projA"]).unwrap();
        f.add("mdbref:/otherdb/doc_x", &["inbox"]).unwrap();
        let mut view = built(by_folder(&db, &f, full));
        assert_eq!(view.data_source("mail").unwrap().unwrap().documents, full);
        assert_eq!(rows(&view), ["inbox > two", "inbox > one", "projA > three", "projA > two"]);
        let inbox = view.nav().categories_only().forward().next().unwrap().unwrap();
        assert_eq!((inbox.total("unread"), inbox.counts.descendant_documents), (Some(1.0), 2));
        f.move_to(&one, Some(&["inbox"]), &["projA"]).unwrap();
        assert_eq!(view.update().unwrap(), Stats { added: 1, removed: 0 });
        assert_eq!(rows(&view), ["inbox > two", "projA > three", "projA > two", "projA > one"]);
        f.remove(&three, None).unwrap();
        view.update().unwrap();
        assert_eq!(rows(&view), ["inbox > two", "projA > two", "projA > one"]);
        assert_eq!(db.get(&one).unwrap().get("subject").unwrap(), Some(json!("one")));
    }
}

// ts: FilingViews › drops a deleted folder's rows and brings them back when it is recreated
#[test]
fn a_folder_comes_back() {
    for full in [false, true] {
        let t = tenant();
        let db = t.open_db("mail").unwrap();
        let one = mail(&db, "one", 1);
        let f = db.filing("mail").unwrap();
        let archive = || f.create_folder(NewFolder::named("Archive").with_id("archive")).unwrap();
        archive();
        f.add(&one, &["archive", "inbox"]).unwrap();
        let mut view = built(by_folder(&db, &f, full));
        assert_eq!(rows(&view), ["archive > one", "inbox > one"]);
        f.delete_folder("archive", true).unwrap();
        view.update().unwrap();
        assert_eq!(rows(&view), ["inbox > one"]);
        archive();
        view.update().unwrap();
        assert_eq!(rows(&view), ["archive > one", "inbox > one"]);
    }
}

// ts: FilingViews › keeps a separate filing database (private folders over a shared database)
#[test]
fn private_folders() {
    for full in [false, true] {
        let t = tenant();
        let (db, private) = (t.open_db("mail").unwrap(), t.open_db("myfolders").unwrap());
        let (one, two) = (mail(&db, "one", 1), mail(&db, "two", 2));
        let f = private.filing("mail").unwrap();
        f.add(&Target::new(T, "mail", &one), &["mine"]).unwrap();
        let mut view = built(by_folder(&db, &f, full));
        assert_eq!(rows(&view), ["mine > one"]);
        assert_eq!(view.next(Duration::from_millis(1)).unwrap(), None);
        f.add(&Target::new(T, "mail", &two), &["mine"]).unwrap();
        assert_eq!(view.next(Duration::from_secs(5)).unwrap(), Some(Stats { added: 1, removed: 0 }));
        assert_eq!(rows(&view), ["mine > two", "mine > one"]);
        assert!(sidecars(&db).is_empty());
    }
}

// ts: FilingViews › shows one folder with documents of two databases and of another tenant
#[test]
fn a_folder_across_tenants() {
    let t = tenant();
    let other = {
        let t = mindoodb_core::Tenant::open("tenant-b", admin_pem(), &people().me, PW, other_bag(), None).unwrap();
        t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
        t
    };
    let (mails, crm, foreign) = (t.open_db("mail").unwrap(), t.open_db("crm").unwrap(), other.open_db("shared").unwrap());
    let ids = [mail(&mails, "mail doc", 1), mail(&crm, "crm doc", 2), mail(&foreign, "foreign doc", 3)];
    let folders = t.open_db("folders").unwrap();
    let f = folders.filing("project").unwrap();
    f.add(&Target::new(T, "mail", &ids[0]), &["p1"]).unwrap();
    f.add(&format!("mdbref:/crm/{}", ids[1]), &["p1"]).unwrap();
    f.add(&format!("mdbref://tenant-b/shared/{}", ids[2]), &["p1", "p2"]).unwrap();
    let mut b = View::of([
        Column::category("folder").by(v::folders("project")),
        Column::sorted("receivedAt", Order::Ascending),
        Column::display("subject"),
    ])
    .with_filing("project", f);
    for db in [&mails, &crm, &foreign] {
        b = b.from(ViewSource::from(db).filter(v::in_any_folder("project")));
    }
    assert_eq!(rows(&built(b)), ["p1 > mail doc", "p1 > crm doc", "p1 > foreign doc", "p2 > foreign doc"]);
}
fn other_bag() -> mindoodb_core::keys::KeyBag {
    use mindoodb_core::keys::{KeyBag, DEFAULT_KEY, PUBLIC_INFOS_KEY};
    let mut b = KeyBag::new(people().wrapping.clone());
    b.set("tenant-b", DEFAULT_KEY, vec![1; 32], None).unwrap();
    b.set("tenant-b", PUBLIC_INFOS_KEY, vec![2; 32], None).unwrap();
    b
}

// ts: FilingViews › rejects folder expressions in ad-hoc queries with a clear error
// ts: FilingViews › rejects views that use a filing store they did not register
#[test]
fn folders_need_a_filing() {
    let t = tenant();
    let db = t.open_db("mail").unwrap();
    mail(&db, "x", 1);
    let q = Query { filter: Some(v::in_any_folder("mail").into()), ..Default::default() };
    let e = why(db.query(&q));
    assert!(e.contains("withFilingStore"), "{e}");
    let e = why(View::of([Column::category("folder").by(v::folders("mail"))]).from(&db).build().map(|_| ()));
    assert!(e.contains("withFilingStore(\"mail\""), "{e}");
}

// ts: FilingViews › reads only the folder's members when the filter is inFolder(store, id)
#[test]
fn reads_only_the_members() {
    let t = tenant();
    let db = t.open_db("mail").unwrap();
    let ids: Vec<String> = (0..30).map(|i| mail(&db, &format!("m{i}"), i)).collect();
    let f = db.filing("mail").unwrap();
    f.add(&ids[3], &["small"]).unwrap();
    f.add(&ids[7], &["small"]).unwrap();
    let filter = v::and([v::eq(v::field("type"), "message"), v::in_folder("mail", "small")]);
    let mut view = View::of([Column::sorted("receivedAt", Order::Ascending), Column::display("subject")])
        .with_filing("mail", f.clone())
        .from(ViewSource::from(&db).filter(filter))
        .build()
        .unwrap();
    let read = RefCell::new(0);
    let note = |p: Progress| {
        if p.what == "view" {
            *read.borrow_mut() = p.total;
        }
        true
    };
    view.update_with(&UpdateOptions { progress: Some(&note), ..Default::default() }).unwrap();
    assert_eq!((rows(&view), read.take()), (vec!["- > m3".to_string(), "- > m7".into()], 2), "no other row was read");
    f.move_to(&ids[3], Some(&["small"]), &["other"]).unwrap();
    f.add(&ids[20], &["small"]).unwrap();
    view.update().unwrap();
    assert_eq!(rows(&view), ["- > m7", "- > m20"]);
    let mut doc = db.get(&ids[7]).unwrap();
    db.change(&mut doc, &[("subject", json!("m7 changed"))]).unwrap();
    view.update().unwrap();
    assert_eq!(rows(&view), ["- > m7 changed", "- > m20"]);
}

// ts: FilingViews › restores view and index from the cache and applies filing changes made in between
// ts: FilingViews › does not skip filing changes when the index restores an older state
#[test]
fn a_view_by_folder_after_a_restart() {
    let dir = Dir::new("filing-view");
    let open = || open_in(Some(dir.0.clone()));
    let ids: Vec<String>;
    {
        let t = open();
        t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
        let db = t.open_db("mail").unwrap();
        ids = ["one", "two", "three"].iter().zip(1..).map(|(s, at)| mail(&db, s, at)).collect();
        let f = db.filing("mail").unwrap();
        f.add(&ids[0], &["inbox"]).unwrap();
        f.add(&ids[1], &["inbox"]).unwrap();
        let view = built(by_folder(&db, &f, false).stored(&t.views().unwrap(), "mail-by-folder", "v1"));
        assert_eq!(rows(&view), ["inbox > two", "inbox > one"]);
        t.save_caches().unwrap();
        f.move_to(&ids[0], Some(&["inbox"]), &["done"]).unwrap();
        f.add(&ids[2], &["inbox"]).unwrap();
    }
    let old = {
        let t = open();
        let db = t.open_db("mail").unwrap();
        let f = db.filing("mail").unwrap();
        let mut view = by_folder(&db, &f, false).stored(&t.views().unwrap(), "mail-by-folder", "v1").build().unwrap();
        assert_eq!(rows(&view), ["inbox > two", "inbox > one"]);
        assert_eq!(view.update().unwrap(), Stats { added: 2, removed: 0 });
        assert_eq!(rows(&view), ["done > one", "inbox > three", "inbox > two"]);
        // The view is newer than the summary in the files.
        let summary = dir.0.join("mail").join("summary.cache");
        let old = std::fs::read(&summary).unwrap();
        f.remove(&ids[1], None).unwrap();
        view.update().unwrap();
        t.save_caches().unwrap();
        f.add(&ids[1], &["again"]).unwrap();
        old
    };
    std::fs::write(dir.0.join("mail").join("summary.cache"), old).unwrap();
    let t = open();
    let db = t.open_db("mail").unwrap();
    let f = db.filing("mail").unwrap();
    let view = built(by_folder(&db, &f, false).stored(&t.views().unwrap(), "mail-by-folder", "v1"));
    assert_eq!(rows(&view), ["again > two", "done > one", "inbox > three"]);
}

// ts: FilingViews › evaluates union and split and parses the new helpers
#[test]
fn expressions() {
    let doc = json!({ "tags": "|acc/inbox|acc/todo|" });
    let folders = |store: &str| match store {
        "mail" => vec!["fld_a".to_string(), "acc/todo".into()],
        _ => vec![],
    };
    let e = v::union([v::split(v::field("tags"), "|"), v::folders("mail")]);
    let c = Context { folders: Some(&folders), ..Context::of(&doc) };
    assert_eq!(e.eval(&c).unwrap().into_owned(), json!(["acc/inbox", "acc/todo", "fld_a"]));
    let e = v::and([v::in_folder("mail", "x"), v::exists(v::union([v::folders("mail")]))]);
    assert_eq!(parse(r#"v.and(v.inFolder("mail", "x"), v.exists(v.union(v.folders("mail"))))"#).unwrap(), e);
    assert!(mindoodb_core::expr::format(&v::in_any_folder("mail")).contains(r#"v.inFolder("mail")"#));
    let test = |e: Expr, c: &Context| e.test(c);
    assert!(!test(v::in_folder("mail", "x"), &Context::of(&doc)));
    assert!(test(v::in_folder("mail", "fld_a"), &c) && test(v::in_any_folder("mail"), &c) && !test(v::in_any_folder("crm"), &c));
}
