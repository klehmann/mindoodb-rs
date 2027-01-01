//! Documents for certain readers (`sealed.rs`): the suites `Sealed*`, `GroupKey*` and
//! `GroupDepositKeys`.
mod common;
#[path = "common/crew.rs"]
mod crew;
#[path = "common/readers.rs"]
mod readers;
use common::*;
use crew::*;
use mindoodb_core::copy::{CopyOptions, Target};
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::Document;
use mindoodb_core::files::NewFile;
use mindoodb_core::fulltext::TextConfig;
use mindoodb_core::sealed::{DepositKey, Reader};
use mindoodb_core::tenant::Kind;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{names, Tenant};
use readers::*;
use serde_json::{json, Value};

// ts: BulkDocumentChanges › changes sealed documents
// ts: SealedRecipientVisibility › changeDocs writes with the newest key and skips what the user cannot read any more
#[test]
fn many_sealed_ones() {
    let (f, t) = crew(&["alice", "bob"]);
    let [alice, bob] = &t[..] else { unreachable!() };
    let (a, b) = (alice.open_db("shared").unwrap(), bob.open_db("shared").unwrap());
    let all: Vec<String> = (0..3).map(|n| sealed(&a, &[bob], json!({ "n": n })).id).collect();
    let ids: Vec<&str> = all.iter().map(String::as_str).collect();
    let by = |db: &Db, name: &str| db.change_all(&ids, |_, d| d.set("by", name)).unwrap();
    f.sync("shared");
    assert_eq!(by(&b, "bob").changed, all);
    f.sync("shared");
    a.remove_readers(&mut a.get(ids[1]).unwrap(), &[Reader::User(bob.user().username.clone())], &PLAIN).unwrap();
    assert_eq!(by(&a, "alice").changed, all);
    assert!(ids.iter().all(|id| a.get(id).unwrap().is_sealed()) && newest(&a, ids[1]).epoch == 2);
    f.sync("shared");
    let done = by(&b, "bob again");
    assert_eq!((done.changed, done.skipped), (vec![all[0].clone(), all[2].clone()], vec![all[1].clone()]));
    f.sync("shared");
    assert_eq!([0, 1, 2].map(|i| field(&a, ids[i], "by")), ["bob again", "alice", "bob again"]);
}

// ts: SealedRecipientVisibility › undeleteDocuments brings sealed documents back for all readers
#[test]
fn many_sealed_ones_back() {
    let (f, t) = crew(&["alice", "bob", "carol"]);
    let [alice, bob, carol] = &t[..] else { unreachable!() };
    let [a, b, c] = [alice, bob, carol].map(|t| t.open_db("shared").unwrap());
    let all: Vec<String> = (0..3).map(|n| sealed(&a, &[bob], json!({ "n": n })).id).collect();
    let ids: Vec<&str> = all.iter().map(String::as_str).collect();
    f.sync("shared");
    b.delete_all(&ids).unwrap();
    f.sync("shared");
    let done = c.undelete_all(&ids).unwrap();
    assert_eq!((done.changed, done.skipped), (vec![], all.clone()));
    assert_eq!(b.undelete_all(&ids).unwrap().changed, all);
    f.sync("shared");
    assert_eq!([0, 1, 2].map(|i| field(&a, ids[i], "n")), [0, 1, 2]);
}

// ts: SealedDocumentRecipients › recipients: [] seals only to the author
// ts: SealedDocumentRecipients › named recipients can read; others cannot
// ts: SealedDocumentRecipients › iterateDocumentHistory decrypts after the session DEK is dropped
// ts: SealedDocumentRecipients › DAG analysis decrypts after the session DEK is dropped
// ts: SealedDocumentRecipients › named recipients can iterate history without a session DEK
// ts: SealedDocumentRecipients › rejects an empty list with includeSelf: false
// ts: SealedDocumentRecipients › rejects a username that cannot be canonicalized
// ts: SealedRecipientVisibility › writes User-Key wraps (not device identity keys) to the content-addressed store
// ts: SealedRecipientVisibility › add copies wraps without rotating; remove rotates and drops the removed wrap
// ts: SealedRecipientVisibility › readers can change; non-recipients and removed readers cannot
// ts: SealedRecipientVisibility › reconcileKeyVisibility reveals on add and hides on remove
// ts: SealedStaleGeneration › a removed reader sees the document disappear instead of a GCM exception
// ts: SealedStaleGeneration › removal alone hides the document: no follow-up content change required
#[test]
fn readers_come_and_go() {
    let (f, t) = crew(&["alice", "bob", "carol"]);
    let [alice, bob, carol] = &t[..] else { unreachable!() };
    let [a, b, c] = [alice, bob, carol].map(|t| t.open_db("shared").unwrap());
    let mine = sealed(&a, &[], json!({ "n": 7 }));
    assert!(mine.is_sealed() && mine.readers_epoch() == 1);
    assert_eq!(labels(&mine), [names::label(&alice.user().username).unwrap()]);
    let doc = sealed(&a, &[bob], json!({ "n": 1 }));
    let first = metas(&a, &doc.id).pop().unwrap();
    assert_eq!((first.entry_type.as_str(), first.decryption_key_id.as_str()), ("doc_create", format!("$sealed:{}", doc.id).as_str()));
    let block = newest(&a, &doc.id);
    assert_eq!((block.epoch, prints(&block)), (1, keys_of(&[alice, bob])));
    assert!(block.wraps.iter().all(|w| w.kind == "user"));

    f.sync("shared");
    assert_eq!((seen(&a).len(), seen(&b), seen(&c)), (2, vec![doc.id.clone()], vec![]));
    assert_eq!((field(&b, &doc.id, "n"), c.unreadable_docs().unwrap()), (json!(1), 2));
    let hidden = c.unreadable(&[]).unwrap().into_iter().find(|d| d.id == doc.id).unwrap();
    assert_eq!((hidden.key_id.as_str(), &hidden.author), (doc.key_id(), &alice.user().user_signing_public_key));
    assert!(hidden.created_at > 0 && c.unreadable(&["shared"]).unwrap().is_empty());
    is_hidden(&c, &doc.id);
    // The history opens with the same keys.
    for (db, id, n) in [(&a, &mine.id, 7), (&b, &doc.id, 1)] {
        let all: Vec<Value> = db.history(id).unwrap().map(|r| r.unwrap().doc.get("n").unwrap().unwrap()).collect();
        assert_eq!(all, [json!(n)]);
        let entry = &db.history_page(id, 0, 10, true).unwrap().events[0].entry;
        assert_eq!(db.get_at_heads(id, &[&entry.id]).unwrap().unwrap().get("n").unwrap(), Some(json!(n)));
    }
    let none = NewDoc { readers: Some(vec![]), without_me: true, ..Default::default() };
    assert!(why(a.create_doc(none)).contains("nobody can read"));
    let bare = NewDoc { readers: Some(vec!["hr".into()]), ..Default::default() };
    assert!(why(a.create_doc(bare)).contains("organization"));

    // Readers can write, others cannot.
    b.change(&mut b.get(&doc.id).unwrap(), &[("n", json!(2))]).unwrap();
    f.sync("shared");
    assert_eq!(field(&a, &doc.id, "n"), 2);
    let mut old = b.get(&doc.id).unwrap();

    let added = add(&a, &doc.id, &[carol], &PLAIN);
    assert!(!added.rotated && added.epoch == 1 && added.added.len() == 1 && newest(&a, &doc.id).epoch == 1);
    f.sync("shared");
    assert_eq!((seen(&c), field(&c, &doc.id, "n")), (vec![doc.id.clone()], json!(2)));
    let removed = remove(&a, &doc.id, &[bob]);
    assert!(removed.rotated && removed.epoch == 2 && removed.removed.len() == 1);
    let block = newest(&a, &doc.id);
    assert_eq!((block.epoch, prints(&block)), (2, keys_of(&[alice, carol])));
    // Without any other change.
    f.sync("shared");
    is_hidden(&b, &doc.id);
    assert!(why(b.change(&mut old, &[("n", json!(99))])).contains("not found"));
    a.change(&mut a.get(&doc.id).unwrap(), &[("n", json!(3))]).unwrap();
    f.sync("shared");
    is_hidden(&b, &doc.id);
    assert_eq!((field(&a, &doc.id, "n"), field(&c, &doc.id, "n")), (json!(3), json!(3)));
    add(&a, &doc.id, &[bob], &PLAIN);
    f.sync("shared");
    assert_eq!(field(&b, &doc.id, "n"), 3);
}

// ts: SealedRecipientMutation › add grants the whole history without rotating; remove rotates
// ts: SealedRecipientMutation › setRecipients diffs adds and removes
// ts: SealedRecipientMutation › canonicalizes mixed-case usernames in _encryptFor and isEncryptedFor
// ts: SealedRecipientMutation › remaining recipients can still change after someone is removed
// ts: SealedRecipientMutation › removed reader cannot persist cached writes after the newest wrap excludes them
// ts: SealedRecipientConcurrency › offline remove of Bob and add of Carol both survive; remove wins a concurrent re-add
#[test]
fn changing_the_list() {
    let (f, t) = crew(&["alice", "bob", "carol"]);
    let [alice, bob, carol] = &t[..] else { unreachable!() };
    let [a, b, c] = [alice, bob, carol].map(|t| t.open_db("list").unwrap());
    let name = |t: &Tenant| names::label(&t.user().username).unwrap();

    let mut doc = sealed(&a, &[bob], json!({ "n": 1, "body": "hello" }));
    a.change(&mut doc, &[("n", json!(2))]).unwrap();
    assert!(!a.add_readers(&mut doc, &to(&[carol]), &PLAIN).unwrap().rotated);
    f.sync("list");
    assert_eq!(c.history(&doc.id).unwrap().filter(|r| r.is_ok()).count(), 3);
    let mut cached = b.get(&doc.id).unwrap();
    assert!(a.remove_readers(&mut doc, &to(&[bob]), &PLAIN).unwrap().rotated);
    assert_eq!(labels(&doc), [name(alice), name(carol)]);
    a.change(&mut doc, &[("n", json!(4))]).unwrap();
    f.sync("list");
    is_hidden(&b, &doc.id);
    assert!(why(b.edit(&mut cached, |d| d.set("body", "hello!"))).contains("not found"));
    c.change(&mut c.get(&doc.id).unwrap(), &[("n", json!(5))]).unwrap();
    f.sync("list");
    assert_eq!((field(&a, &doc.id, "n"), field(&a, &doc.id, "body")), (json!(5), json!("hello")));

    let mut doc = sealed(&a, &[bob], json!({}));
    let set = a.set_readers(&mut doc, &to(&[carol]), &PLAIN).unwrap();
    assert!(set.rotated && labels(&doc) == [name(alice), name(carol)]);

    // However the name is written.
    let mut doc = a.create_doc(NewDoc { readers: Some(vec!["cn=bob/o=TESTTENANT".into()]), ..Default::default() }).unwrap();
    let list = doc.get("_encryptFor").unwrap().unwrap();
    assert_eq!(list["CN=bob/O=testtenant"]["label"], "cn=bob/o=TESTTENANT");
    assert_eq!(list["CN=alice/O=testtenant"]["label"], name(alice).as_str());
    let is_for = |d: &Document, who: &[&str]| d.is_sealed_for(who).unwrap();
    assert!(is_for(&doc, &["CN=bob/O=testtenant"]) && is_for(&doc, &["cn=bob/o=testtenant", &alice.user().username]));
    assert!(!is_for(&doc, &["cn=carol/o=testtenant"]) && !is_for(&doc, &[]));
    assert!(why(doc.is_sealed_for(&["bob"])).contains("organization"));
    a.add_readers(&mut doc, &["cn=carol/o=testtenant".into()], &PLAIN).unwrap();
    assert!(is_for(&doc, &["cn=carol/o=testtenant"]));
    a.remove_readers(&mut doc, &["CN=BOB/O=TESTTENANT".into()], &PLAIN).unwrap();
    assert!(!is_for(&doc, &["CN=bob/O=testtenant"]) && is_for(&doc, &["CN=carol/O=testtenant"]));

    // At the same time: both changes stay.
    let note = NewDoc { id: Some("shared_note"), assume_unique_id: true, readers: Some(to(&[bob])), ..Default::default() };
    a.create_doc(note).unwrap();
    f.sync("list");
    remove(&a, "shared_note", &[bob]);
    add(&b, "shared_note", &[carol], &PLAIN);
    f.sync("list");
    let doc = a.get("shared_note").unwrap();
    assert_eq!(labels(&doc), [name(alice), name(carol)]);
    assert!(doc.get("_encryptFor").unwrap().unwrap()["CN=bob/O=testtenant"]["removedAt"].is_i64());
}

// ts: SealedAttachments › encrypts attachment chunks under the sealed document key, not a named key
// ts: SealedAttachments › carries attachments in the doc_create entry, readable for a recipient the author excluded itself from
// ts: SealedAttachments › lets a recipient read attachment bytes and keeps them from a non-recipient
// ts: SealedAttachments › gives a newly added recipient attachments written before they were added
// ts: SealedAttachments › keeps pre-rotation attachments readable for remaining recipients and closed to the removed one
#[test]
fn files_have_the_key_of_the_document() {
    let (f, t) = crew(&["alice", "bob", "carol"]);
    let [alice, bob, carol] = &t[..] else { unreachable!() };
    let [a, b, c] = [alice, bob, carol].map(|t| t.open_db("files").unwrap());
    let sync = || {
        f.sync("files");
        t.iter().filter(|t| !std::rc::Rc::ptr_eq(t, alice)).for_each(|t| pull_files(t, alice, "files"));
    };
    let file = |name, data| NewFile { name, mime_type: "application/pdf", data };
    // Written for Bob only.
    let new =
        NewDoc { readers: Some(to(&[bob])), without_me: true, attachments: vec![file("scan.pdf", &[9, 8, 7, 6])], ..Default::default() };
    let doc = a.create_doc(new).unwrap();
    let all = metas(&a, &doc.id);
    assert_eq!((all.len(), all[0].attachment_refs.as_ref().unwrap().len()), (1, 1));
    let chunks = alice.store("files", Kind::Attachments).unwrap().lock().unwrap().doc_metas(&doc.id).unwrap();
    assert!(!chunks.is_empty() && chunks.iter().all(|m| m.decryption_key_id == all[0].decryption_key_id && m.recipients.is_none()));
    // The author still has it until the tenant is closed.
    assert!(a.get(&doc.id).is_ok());
    sync();
    let got = b.get(&doc.id).unwrap();
    let list = got.attachments().unwrap();
    assert_eq!((list[0].file_name.as_str(), list[0].size), ("scan.pdf", 4));
    assert_eq!(b.read_attachment(&got, &list[0].attachment_id).unwrap(), [9, 8, 7, 6]);

    let mut doc = sealed(&a, &[bob], json!({}));
    let put = |doc: &mut Document, data: &[u8]| {
        let mut id = String::new();
        a.edit(doc, |d| d.add_attachment("a.bin", "x/y", data).map(|f| id = f.attachment_id)).unwrap();
        id
    };
    let before = put(&mut doc, &[1, 1, 2, 3, 5, 8]);
    sync();
    let old = b.get(&doc.id).unwrap();
    assert_eq!(b.read_attachment(&old, &before).unwrap(), [1, 1, 2, 3, 5, 8]);
    is_hidden(&c, &doc.id);
    let chunk = {
        let store = carol.store("files", Kind::Attachments).unwrap();
        let store = store.lock().unwrap();
        let ids: Vec<String> = store.doc_metas(&doc.id).unwrap().into_iter().map(|m| m.id).collect();
        store.get(&ids).unwrap().remove(0)
    };
    assert!(why(carol.decrypt(&chunk.data, &chunk.meta.decryption_key_id)).contains("no key"));
    assert!(why(c.read_attachment(&old, &before)).contains("no key"));

    a.add_readers(&mut doc, &to(&[carol]), &PLAIN).unwrap();
    sync();
    assert_eq!(c.read_attachment(&c.get(&doc.id).unwrap(), &before).unwrap(), [1, 1, 2, 3, 5, 8]);
    a.remove_readers(&mut doc, &to(&[bob]), &PLAIN).unwrap();
    let after = put(&mut doc, &[9, 9, 9]);
    sync();
    for db in [&a, &c] {
        let doc = db.get(&doc.id).unwrap();
        assert_eq!((db.read_attachment(&doc, &before).unwrap().len(), db.read_attachment(&doc, &after).unwrap().len()), (6, 3));
    }
    is_hidden(&b, &doc.id);
    assert!(why(b.read_attachment(&old, &before)).contains("no key"));
}

// ts: GroupKeyDocuments › encrypts documents with the group's key series; members read them, others do not
// ts: GroupKeyDocuments › adding a member to the group document reveals all existing documents
// ts: GroupKeyDocuments › removing a member rotates the group key: nothing written afterwards is readable for them
// ts: GroupKeyDocuments › documents keep working when they arrive before their group document's newest wraps
// ts: GroupKeyDocuments › validates the group document and refuses recipient changes on group-encrypted documents
// ts: GroupKeyDocuments › after a rotation remaining members encrypt with the newest generation
#[test]
fn a_group() {
    let (f, t) = crew(&["alice", "bob", "carol"]);
    let [alice, bob, carol] = &t[..] else { unreachable!() };
    let [a, b, c] = [alice, bob, carol].map(|t| t.open_db("chat").unwrap());
    let group = sealed(&a, &[bob], json!({ "name": "Team" }));
    let id = message(&a, &group.id, "hello").unwrap();
    let doc = a.get(&id).unwrap();
    assert_eq!((doc.key_id(), doc.group(), doc.is_sealed()), (group.key_id(), Some(group.id.as_str()), false));
    assert!(group.is_sealed() && group.group().is_none());
    // Without the group first.
    pull_one(&b, &a, &id);
    assert_eq!((seen(&b).len(), b.unreadable_docs().unwrap()), (0, 1));
    f.sync("chat");
    assert_eq!((seen(&b), text(&b, &id)), (sorted(&[&group.id, &id]), Some("hello".into())));
    let reply = message(&b, &group.id, "hi").unwrap();
    f.sync("chat");
    assert_eq!((text(&a, &reply).as_deref(), seen(&c)), (Some("hi"), vec![]));
    is_hidden(&c, &id);
    assert!(why(message(&c, &group.id, "let me in")).contains("not a member"));

    add(&a, &group.id, &[carol], &PLAIN);
    f.sync("chat");
    assert_eq!((seen(&c), text(&c, &id)), (sorted(&[&group.id, &id, &reply]), Some("hello".into())));
    assert!(remove(&a, &group.id, &[bob]).rotated);
    let after = message(&a, &group.id, "after").unwrap();
    f.sync("chat");
    assert!(seen(&b).is_empty());
    is_hidden(&b, &after);
    assert!(why(message(&b, &group.id, "still here?")).contains("not a member"));
    assert_eq!((seen(&c), text(&c, &after)), (sorted(&[&group.id, &id, &reply, &after]), Some("after".into())));
    // What the others write has the newest key, too.
    let written = message(&c, &group.id, "new").unwrap();
    f.sync("chat");
    assert_eq!((text(&a, &written).as_deref(), text(&b, &written)), (Some("new"), None));

    let plain = a.create(None, &[("n", json!(1))]).unwrap();
    assert!(why(message(&a, &plain.id, "x")).contains("created with recipients"));
    assert!(why(message(&a, "doesnotexist", "x")).contains("does not exist"));
    let wrong = |n: NewDoc| why(a.create_doc(NewDoc { group: Some(&group.id), ..n }));
    assert!(wrong(NewDoc { key_id: Some("default"), ..Default::default() }).contains("mutually exclusive"));
    assert!(wrong(NewDoc { id: Some("m_fixed"), ..Default::default() }).contains("convergent custom id"));
    let own = NewDoc { id: Some("m_random"), assume_unique_id: true, group: Some(&group.id), ..Default::default() };
    let mut own = a.create_doc(own).unwrap();
    assert!(why(a.add_readers(&mut own, &to(&[bob]), &PLAIN)).contains("change the recipients there"));
}
fn pull_one(to: &Db, from: &Db, doc: &str) {
    let ids: Vec<String> = metas(from, doc).into_iter().map(|m| m.id).collect();
    let entries = from.store().get(&ids).unwrap();
    to.store().put(&entries).unwrap();
}

// ts: GroupKeyDocuments › history none: new members read only what is written after they joined, until revealHistory
// ts: GroupKeyDocuments › history none twice, by different members: the second late member loads the group and can add people from its own start on
#[test]
fn members_without_the_history() {
    let (f, t) = crew(&["alice", "bob", "carol", "dave", "erin"]);
    let [alice, bob, carol, dave, erin] = &t[..] else { unreachable!() };
    let [a, b, c] = [alice, bob, carol].map(|t| t.open_db("class").unwrap());
    let g = sealed(&a, &[bob], json!({ "name": "Klasse" })).id;
    let old = message(&a, &g, "old").unwrap();
    let added = add(&a, &g, &[carol], &FROM_NOW);
    assert!(added.rotated && added.added[0].history_from == Some(2));
    let fresh = message(&a, &g, "fresh").unwrap();
    f.sync("class");
    assert_eq!(seen(&c), sorted(&[&g, &fresh]));
    assert_eq!((text(&c, &old), text(&c, &fresh).as_deref(), field(&c, &g, "name")), (None, Some("fresh"), json!("Klasse")));
    assert_eq!(seen(&b), sorted(&[&g, &old, &fresh]));
    // She can change the list, but gives away only what she has. The others keep the rest.
    assert!(remove(&c, &g, &[bob]).rotated);
    f.sync("class");
    assert_eq!((seen(&b), seen(&a)), (vec![], sorted(&[&g, &old, &fresh])));
    let block = newest(&a, &g);
    assert_eq!((block.epoch, block.bundle_from), (3, Some(2)));
    let later = message(&a, &g, "later").unwrap();
    f.sync("class");
    assert_eq!((seen(&c), text(&c, &later).as_deref()), (sorted(&[&g, &fresh, &later]), Some("later")));
    let since = |db: &Db, id: &str, who: &Tenant| {
        let all = db.get(id).unwrap().readers().unwrap();
        all.into_iter().find(|r| names::equal(&r.id, &who.user().username)).unwrap().history_from
    };
    assert_eq!(since(&a, &g, carol), Some(2));
    let revealed = a.reveal_history(&mut a.get(&g).unwrap(), &to(&[carol]), &PLAIN).unwrap();
    assert!(!revealed.rotated);
    f.sync("class");
    assert_eq!((seen(&c), text(&c, &old).as_deref()), (sorted(&[&g, &old, &fresh, &later]), Some("old")));
    assert_eq!(since(&a, &g, carol), None);

    let [a, b, c] = [alice, bob, carol].map(|t| t.open_db("twice").unwrap());
    let g = sealed(&a, &[bob], json!({ "name": "Team" })).id;
    add(&a, &g, &[dave], &FROM_NOW);
    f.sync("twice");
    add(&b, &g, &[carol], &FROM_NOW);
    f.sync("twice");
    assert_eq!((seen(&c), field(&c, &g, "name")), (vec![g.clone()], json!("Team")));
    let added = add(&c, &g, &[erin], &PLAIN);
    assert!(!added.rotated && added.added[0].history_from == Some(3));
    c.reveal_history(&mut c.get(&g).unwrap(), &to(&[dave]), &PLAIN).unwrap();
    f.sync("twice");
    assert_eq!((since(&a, &g, dave), since(&a, &g, erin)), (Some(2), Some(3)));
    for who in &t {
        assert_eq!(seen(&who.open_db("twice").unwrap()), [g.as_str()]);
    }
}

// ts: GroupKeyConcurrentRotation › two members remove the same person offline: both branches stay readable for members, none for the removed
// ts: GroupKeyConcurrentRotation › one member removes, another adds a new person offline: the newcomer reads everything, the removed nothing new
// ts: GroupKeyConcurrentRotation › two members remove different people offline: after the repair neither removed person reads new mail
// ts: GroupKeyConcurrentRotation › a member added after a repair reads mail from both concurrent branches
// ts: GroupKeyConcurrentRotation › a member removed and added again is not reported as stale
#[test]
fn members_change_at_the_same_time() {
    let (f, t) = crew(&["alice", "bob", "carol", "dave", "eve"]);
    let [alice, bob, carol, dave, eve] = &t[..] else { unreachable!() };
    let all = |id: &'static str| [alice, bob, carol, dave, eve].map(|t| t.open_db(id).unwrap());
    let needs = |db: &Db, g: &str| db.needs_repair(&db.get(g).unwrap()).unwrap();

    let [a, b, c, d, _] = all("same");
    let g = sealed(&a, &[bob, carol, dave], json!({})).id;
    let before = message(&a, &g, "before").unwrap();
    f.sync("same");
    assert_eq!(text(&d, &before).as_deref(), Some("before"));
    remove(&a, &g, &[dave]);
    let from_a = message(&a, &g, "alice after").unwrap();
    remove(&b, &g, &[dave]);
    let from_b = message(&b, &g, "bob after").unwrap();
    f.sync("same");
    for db in [&a, &b, &c] {
        let got = [&from_a, &from_b, &before].map(|m| text(db, m).unwrap());
        assert_eq!(got, ["alice after", "bob after", "before"]);
    }
    assert_eq!((text(&d, &from_a), text(&d, &from_b)), (None, None));
    assert!(needs(&c, &g).unwrap().forked);
    repair(&c, &g);
    f.sync("same");
    let later = [&c, &a].map(|db| message(db, &g, "later").unwrap());
    f.sync("same");
    for db in [&a, &b, &c] {
        assert_eq!(needs(db, &g), None);
        assert!(later.iter().all(|m| text(db, m).is_some()));
    }
    assert!(later.iter().all(|m| text(&d, m).is_none()));
    // Whoever comes now reads what both had written.
    add(&b, &g, &[eve], &PLAIN);
    f.sync("same");
    let e = eve.open_db("same").unwrap();
    assert_eq!([&from_a, &from_b].map(|m| text(&e, m).unwrap()), ["alice after", "bob after"]);

    let [a, b, c, d, _] = all("add");
    let g = sealed(&a, &[bob, dave], json!({})).id;
    let before = message(&a, &g, "before").unwrap();
    f.sync("add");
    remove(&a, &g, &[dave]);
    let removed = message(&a, &g, "after remove").unwrap();
    add(&b, &g, &[carol], &PLAIN);
    let added = message(&b, &g, "after add").unwrap();
    f.sync("add");
    assert_eq!(needs(&a, &g).unwrap().missing, [names::label(&carol.user().username).unwrap()]);
    repair(&a, &g);
    f.sync("add");
    assert_eq!([&before, &added, &removed].map(|m| text(&c, m).unwrap()), ["before", "after add", "after remove"]);
    let later = message(&b, &g, "later").unwrap();
    f.sync("add");
    assert_eq!((text(&c, &later).is_some(), text(&d, &removed), text(&d, &later)), (true, None, None));

    let [a, b, c, d, e] = all("two");
    let g = sealed(&a, &[bob, carol, dave, eve], json!({})).id;
    f.sync("two");
    remove(&a, &g, &[dave]);
    remove(&b, &g, &[eve]);
    f.sync("two");
    assert_eq!(needs(&c, &g).unwrap().stale.len(), 1);
    repair(&c, &g);
    f.sync("two");
    let later = message(&b, &g, "after repair").unwrap();
    f.sync("two");
    assert_eq!([&a, &c, &d, &e].map(|db| text(db, &later).is_some()), [true, true, false, false]);

    let [a, b, ..] = all("again");
    let g = sealed(&a, &[bob], json!({})).id;
    remove(&a, &g, &[bob]);
    add(&a, &g, &[bob], &PLAIN);
    assert!(needs(&a, &g).is_none_or(|n| n.stale.is_empty()));
    repair(&a, &g);
    assert_eq!(needs(&a, &g), None);
    let back = message(&a, &g, "back").unwrap();
    f.sync("again");
    assert_eq!(text(&b, &back).as_deref(), Some("back"));
}

fn deliver(db: &Db, key: &DepositKey, text: &str) -> String {
    let to = Reader::Key { pem: key.public_key.clone(), label: "mailbox".into() };
    let new = NewDoc {
        id_prefix: Some("memo"),
        readers: Some(vec![to]),
        without_me: true,
        values: values(json!({ "text": text })),
        ..Default::default()
    };
    db.create_doc(new).unwrap().id
}

// ts: GroupDepositKeys › members read deliveries, the depositor and outsiders do not
// ts: GroupDepositKeys › a member added with the history reads earlier and later deliveries, in one first sync
// ts: GroupDepositKeys › a member added without the history reads only deliveries to a newer deposit key
// ts: GroupDepositKeys › a removed member loses the deliveries; the others keep them, also those sent to the old key
// ts: GroupDepositKeys › refuses a deposit key document whose id does not match its key
#[test]
fn deposit_keys() {
    let (f, t) = crew(&["jane", "bob", "carol", "gateway"]);
    let [jane, bob, carol, gateway] = &t[..] else { unreachable!() };
    let [j, b, c, gw] = [jane, bob, carol, gateway].map(|t| t.open_db("mbox").unwrap());
    let g = sealed(&j, &[], json!({ "name": "Mailbox" })).id;
    let key = j.create_deposit_key(&g).unwrap();
    assert_eq!(key.doc_id, format!("dkey_{}", key.fingerprint.replace(':', "")));
    assert_eq!(j.deposit_keys(None).unwrap(), std::slice::from_ref(&key));
    f.sync("mbox");
    assert!(seen(&gw).is_empty());
    let early = deliver(&gw, &key, "early");
    f.sync("mbox");
    assert_eq!((text(&j, &early).as_deref(), seen(&b), seen(&c)), (Some("early"), vec![], vec![]));
    is_hidden(&c, &early);
    // Nobody else's deliveries, and its own only until it is closed.
    assert_eq!(seen(&gw), [early.as_str()]);
    let again = restarted(gateway, &["mbox"]);
    assert!(seen(&again.open_db("mbox").unwrap()).is_empty());

    add(&j, &g, &[bob], &PLAIN);
    let late = deliver(&gw, &key, "late");
    f.sync("mbox");
    assert_eq!(seen(&b), sorted(&[&g, &key.doc_id, &early, &late]));
    assert_eq!([&early, &late].map(|m| text(&b, m).unwrap()), ["early", "late"]);

    add(&j, &g, &[carol], &FROM_NOW);
    let second = j.create_deposit_key(&g).unwrap();
    f.sync("mbox");
    let after = deliver(&gw, &second, "after");
    f.sync("mbox");
    assert_eq!((seen(&c), text(&c, &after).as_deref()), (sorted(&[&g, &second.doc_id, &after]), Some("after")));
    assert_eq!(j.deposit_keys(Some(&g)).unwrap().len(), 2);

    assert!(remove(&j, &g, &[bob]).rotated);
    let third = j.create_deposit_key(&g).unwrap();
    f.sync("mbox");
    let (stale, fresh) = (deliver(&gw, &key, "stale"), deliver(&gw, &third, "fresh"));
    f.sync("mbox");
    assert!(seen(&b).is_empty());
    is_hidden(&b, &early);
    assert_eq!([&early, &stale, &fresh].map(|m| text(&j, m).unwrap()), ["early", "stale", "fresh"]);

    // A document that claims another key than its own.
    let mut v = values(j.get(&key.doc_id).unwrap().to_json().unwrap());
    v.insert("fingerprint".into(), "00:11:22:33:44:55:66:77".into());
    let forged = NewDoc { id: Some("dkey_0011223344556677"), assume_unique_id: true, group: Some(&g), values: v, ..Default::default() };
    c.create_doc(forged).unwrap();
    f.sync("mbox");
    assert_eq!(j.deposit_keys(None).unwrap().len(), 3);
    assert!(text(&j, &early).is_some());
}

// ---- the same documents in TypeScript: interop/sealed.cjs

const SHARED: [&str; 3] = ["directory", UD, "main"];
/// TypeScript cannot read an encrypted store.
fn plain(dir: &std::path::Path) -> Box<dyn mindoodb_core::store::Stores> {
    Box::new(mindoodb_core::store::SqliteStores::plain(dir))
}
fn exchange() -> std::path::PathBuf {
    std::env::var("MDB_SEALED").unwrap().into()
}
/// Alice's tenant with documents for Bob, for interop/sealed.cjs.
#[test]
#[ignore]
fn sealed_for_typescript() {
    let (f, t) = crew(&["alice", "bob", "carol"]);
    let [alice, bob, carol] = &t[..] else { unreachable!() };
    let [a, c] = [alice, carol].map(|t| t.open_db("main").unwrap());
    let doc = sealed(&a, &[bob], json!({ "text": "for bob" })).id;
    a.edit(&mut a.get(&doc).unwrap(), |d| d.add_attachment("a.txt", "text/plain", &b"file"[..]).map(|_| ())).unwrap();
    let hidden = sealed(&a, &[], json!({ "text": "for alice" })).id;
    let group = sealed(&a, &[carol], json!({ "text": "group" })).id;
    let old = message(&a, &group, "old").unwrap();
    add(&a, &group, &[bob], &FROM_NOW);
    let new = message(&a, &group, "new").unwrap();
    // Two changes at the same time.
    let forked = sealed(&a, &[bob, carol], json!({ "text": "forked" })).id;
    f.sync("main");
    remove(&a, &forked, &[carol]);
    remove(&c, &forked, &[carol]);
    let mailbox = sealed(&a, &[bob], json!({ "text": "mailbox" })).id;
    let key = a.create_deposit_key(&mailbox).unwrap();
    f.sync("main");
    let mail = deliver(&c, &key, "mail");
    f.sync("main");
    let value = alice.seal_value(b"value", &to(&[bob]), &PLAIN).unwrap();
    let dir = exchange();
    let id = alice.private_user(PW).unwrap();
    let disk = Tenant::open(T, admin_pem(), &id, PW, bag(), Some(dir.clone())).unwrap().with_stores(plain(&dir));
    SHARED.iter().for_each(|db| pull(&disk.open_db(db).unwrap(), &alice.open_db(db).unwrap()));
    pull_files(&disk, alice, "main");
    let info = json!({ "tenantId": T, "password": PW, "admin": people().admin, "alice": id, "bob": bob.private_user(PW).unwrap(),
        "carol": carol.user().username, "doc": doc, "hidden": hidden, "group": group, "old": old, "new": new, "forked": forked,
        "mailbox": mailbox, "mail": mail, "value": value });
    std::fs::write(dir.join("info.json"), info.to_string()).unwrap();
}
/// What interop/sealed.cjs wrote as Bob.
#[test]
#[ignore]
fn sealed_from_typescript() {
    let dir = exchange();
    let read = |name: &str| -> Value { serde_json::from_slice(&std::fs::read(dir.join(name)).unwrap()).unwrap() };
    let (info, ts) = (read("info.json"), read("ts.json"));
    let open = |who: &str, dir| {
        let id = serde_json::from_value(info[who].clone()).unwrap();
        Tenant::open(T, info["admin"]["userSigningKeyPair"]["publicKey"].as_str().unwrap(), &id, PW, bag(), dir).unwrap()
    };
    let (alice, bob) = (open("alice", Some(dir.clone())), open("bob", None));
    SHARED.iter().for_each(|db| pull(&bob.open_db(db).unwrap(), &alice.open_db(db).unwrap()));
    [&alice, &bob].iter().for_each(|t| _ = settle(t));
    let [a, b] = [&alice, &bob].map(|t| t.open_db("main").unwrap());
    let id = |v: &Value, k: &str| v[k].as_str().unwrap().to_string();
    for db in [&a, &b] {
        assert_eq!(text(db, &id(&info, "doc")).as_deref(), Some("changed by bob"));
        for (k, want) in [("own", "from bob"), ("message", "bob in the group"), ("mail", "mail 2")] {
            assert_eq!(text(db, &id(&ts, k)).as_deref(), Some(want), "{k}");
        }
        assert_eq!(db.needs_repair(&db.get(&id(&info, "forked")).unwrap()).unwrap(), None);
    }
    let own = a.get(&id(&ts, "own")).unwrap();
    let file = own.attachments().unwrap().remove(0);
    assert_eq!(a.read_attachment(&own, &file.attachment_id).unwrap(), b"file 2");
    // Bob added Carol from what he had, and took himself out of his own document.
    let group = a.get(&id(&info, "group")).unwrap();
    let since = |d: &Document, who: &str| d.readers().unwrap().into_iter().find(|r| r.id.contains(who)).map(|r| r.history_from);
    assert_eq!((since(&group, "bob"), since(&group, "carol")), (Some(Some(2)), None));
    assert_eq!((text(&a, &id(&info, "old")).as_deref(), text(&b, &id(&info, "old"))), (Some("old"), None));
    assert_eq!((text(&a, &id(&ts, "left")).as_deref(), text(&b, &id(&ts, "left"))), (Some("left"), None));
    assert_eq!(alice.open_value(&ts["value"]).unwrap().unwrap(), b"value 2");
}

// ts: SealedAttachments › refuses attachments on a convergent custom id and in createDocuments()
#[test]
fn no_files_for_a_document_that_everyone_creates() {
    let t = tenant();
    let file = || vec![NewFile { name: "a.bin", mime_type: "application/octet-stream", data: &[1] }];
    let new = || NewDoc { id: Some("settings_singleton"), attachments: file(), ..Default::default() };
    let db = t.open_db("guard").unwrap();
    assert!(why(db.create_doc(new())).contains("not supported together with a custom id"));
    assert!(why(db.create_docs(&[new()])).contains("not supported together with a custom id"));
    // Unlike TypeScript this takes files for several new documents at once.
    let docs =
        db.create_docs(&[NewDoc { attachments: file(), ..Default::default() }, NewDoc { attachments: file(), ..Default::default() }]);
    for d in docs.unwrap() {
        assert_eq!(db.get(&d.id).unwrap().attachments().unwrap().len(), 1);
    }
}

// ts: SealedRecipientMutation › projects real _encryptFor entries into the summary buffer without signing keys
#[test]
fn the_summary_tells_who_may_read() {
    let (_f, t) = crew(&["alice", "bob"]);
    let [alice, bob] = &t[..] else { unreachable!() };
    let db = alice.open_db("summaryrecipients").unwrap();
    let doc = sealed(&db, &[bob], json!({ "subject": "Quarterly review" }));
    let summary = db.summary().unwrap();
    let projected = || {
        summary.update().unwrap();
        summary.get(&doc.id).unwrap().unwrap().fields["_encryptFor"].clone()
    };
    let name = |t: &Tenant| names::canonicalize(&t.user().username).unwrap();
    let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<std::collections::BTreeSet<_>>();
    let first = projected();
    assert_eq!(keys(&first), [name(alice), name(bob)].into());
    assert_eq!(keys(&first[name(bob)]), ["addedAt", "kind", "label"].map(String::from).into());
    assert!(first[name(bob)]["kind"] == "user" && first[name(bob)]["addedAt"].is_number());

    remove(&db, &doc.id, &[bob]);
    let then = projected();
    assert!(then[name(bob)]["removedAt"].is_number() && then[name(bob)]["removedBy"].is_null());
    assert!(then[name(alice)]["removedAt"].is_null());
}

// ts: SealedRecipientVisibility › hides from the index, changefeed, and virtual views on remove, and reappears on add
#[test]
fn lists_and_views_follow_the_readers() {
    use mindoodb_core::view::{Column, Order, View};
    let (f, t) = crew(&["alice", "bob"]);
    let [alice, bob] = &t[..] else { unreachable!() };
    let (a, b) = (alice.open_db("views").unwrap(), bob.open_db("views").unwrap());
    let doc = sealed(&a, &[], json!({ "title": "Project Alpha", "department": "Restricted", "rank": 1 })).id;
    f.sync("views");
    let mut view = View::of([Column::category("department"), Column::sorted("rank", Order::Ascending)]).from(&b).build().unwrap();
    let mut shown = || {
        view.update().unwrap();
        let mut nav = view.nav();
        nav.expand_all();
        nav.forward().map(|e| e.unwrap().id.clone()).collect::<Vec<_>>()
    };
    assert!(seen(&b).is_empty() && shown().is_empty());

    for _ in 0..2 {
        add(&a, &doc, &[bob], &Default::default());
        f.sync("views");
        assert_eq!(seen(&b), [doc.as_str()]);
        assert_eq!(b.get(&doc).unwrap().get("title").unwrap(), Some(json!("Project Alpha")));
        let rows = shown();
        assert!(rows.len() == 2 && rows.contains(&doc), "a category and the document: {rows:?}");

        let cursor = b.latest_change();
        remove(&a, &doc, &[bob]);
        f.sync("views");
        is_hidden(&b, &doc);
        assert!(seen(&b).is_empty() && shown().is_empty());
        let news: Vec<_> = b.changes_since(cursor).unwrap().map(Result::unwrap).collect();
        assert!(news.iter().any(|c| c.doc_id == doc && !c.readable));
    }
}

// ts: SealedWarmOpenReconcile › unwraps only the documents of the delta, and they all stay readable
#[test]
fn a_restart_reads_only_what_is_new() {
    let (f, t) = crew(&["alice", "bob"]);
    let [alice, bob] = &t[..] else { unreachable!() };
    let a = alice.open_db("mail").unwrap();
    let mut ids: Vec<String> = (0..12).map(|n| sealed(&a, &[bob], json!({ "n": n })).id).collect();
    f.sync("mail");
    let dir = Dir::new("sealed-restart");
    let open = || {
        let b = Tenant::open(T, admin_pem(), &bob.private_user(PW).unwrap(), PW, bag(), Some(dir.0.clone())).unwrap();
        for db in ["directory", "userdirectory", "mail"] {
            pull(&b.open_db(db).unwrap(), &bob.open_db(db).unwrap());
        }
        settle(&b);
        b
    };
    let rows = |b: &Tenant| {
        let db = b.open_db("mail").unwrap();
        let before = db.store().payloads_read();
        db.summary().unwrap().update().unwrap();
        let mut found: Vec<String> = db.summary().unwrap().entries().unwrap().into_iter().map(|e| e.doc_id).collect();
        found.sort();
        let read = db.store().payloads_read() - before;
        (found, read)
    };
    ids.sort();
    let first = open();
    assert_eq!(rows(&first).0, ids);
    first.save_caches().unwrap();
    drop(first);

    let late = sealed(&a, &[bob], json!({ "n": 12 })).id;
    ids.push(late.clone());
    ids.sort();
    f.sync("mail");
    let second = open();
    let (found, read) = rows(&second);
    assert_eq!(found, ids);
    assert!(read < 5, "{read} entries were read");
    let db = second.open_db("mail").unwrap();
    assert_eq!(db.get(&late).unwrap().get("n").unwrap(), Some(json!(12)));
    assert!(ids.iter().all(|id| db.get(id).is_ok()));
}

#[test]
fn copies() {
    let (f, t) = crew(&["alice", "bob"]);
    let [alice, bob] = &t[..] else { unreachable!() };
    let (from, into) = (alice.open_db("mail").unwrap(), alice.open_db("copies").unwrap());
    let file = [NewFile { name: "a.txt", mime_type: "text/plain", data: b"for two" }];
    let to_bob = crate::to(&[bob]);
    let new = NewDoc {
        readers: Some(to_bob.clone()),
        values: values(json!({ "text": "secret" })),
        attachments: file.to_vec(),
        ..Default::default()
    };
    let doc = from.create_doc(new).unwrap().id;
    let copy = |o: &CopyOptions| from.copy_doc(&doc, &into, o).map(|c| c.doc_id);

    // Without a word about readers it is for whoever copies.
    let mine = into.get(&copy(&CopyOptions::default()).unwrap()).unwrap();
    assert!(mine.is_sealed() && mine.readers().unwrap().len() == 1 && !mine.is_sealed_for(&[&bob.user().username]).unwrap());
    let shared = into.get(&copy(&CopyOptions { readers: Some(&to_bob), ..Default::default() }).unwrap()).unwrap();
    assert_eq!(shared.readers().unwrap().len(), 2);
    let open = into.get(&copy(&CopyOptions { key_id: Some("default"), ..Default::default() }).unwrap()).unwrap();
    assert!(!open.is_sealed() && open.get("_encryptFor").unwrap().is_none());
    for d in [&mine, &shared, &open] {
        assert_eq!(d.get("text").unwrap(), Some(json!("secret")));
        assert_eq!(into.read_attachment(d, &d.attachments().unwrap()[0].attachment_id).unwrap(), b"for two");
    }
    // Nobody else may get to read it by accident.
    assert!(copy(&CopyOptions { history: true, ..Default::default() }).unwrap_err().to_string().contains("readers"));
    let there = into.create(Some("there"), &[]).unwrap().id;
    let same = CopyOptions { target: Target::Named(&there), assume_unique_id: true, ..Default::default() };
    assert!(copy(&same).unwrap_err().to_string().contains("exists"));

    f.sync("copies");
    let b = bob.open_db("copies").unwrap();
    pull_files(bob, alice, "copies");
    assert!(b.get(&mine.id).is_err());
    let d = b.get(&shared.id).unwrap();
    assert_eq!(b.read_attachment(&d, &d.attachments().unwrap()[0].attachment_id).unwrap(), b"for two");
}

/// Nothing may leave the lists only because its key was not known yet: after a restart, or
/// on a new device that gets the key of its person later than the documents.
#[test]
fn stay_in_the_lists() {
    let (mut f, t) = crew(&["alice", "bob"]);
    let [alice, bob] = &t[..] else { unreachable!() };
    let phone = f.device(bob, "phone");
    let keyless = phone.private_user(PW).unwrap();
    f.sync_all();
    let wanted = bob.pending_user_key_devices().unwrap().remove(0);
    bob.approve_device(&wanted.fingerprint).unwrap();
    let a = alice.open_db("mail").unwrap();
    let group = sealed(&a, &[bob], json!({ "text": "apple" })).id;
    (0..3).for_each(|_| _ = message(&a, &group, "apple").unwrap());
    (0..4).for_each(|_| _ = sealed(&a, &[bob], json!({ "text": "apple" })));
    // In the summary, found by a word, and not readable.
    let lists = |db: &Db| {
        let (s, text) = (db.summary().unwrap(), db.fulltext_with(TextConfig::on()).unwrap());
        s.update().unwrap();
        text.update().unwrap();
        let hits = text.search(&"apple".into(), None).unwrap().hits.len();
        (s.len().unwrap(), hits, s.unreadable().unwrap().len())
    };
    let [author, reader] = [alice, bob].map(|t| t.private_user(PW).unwrap());
    for (mut id, name) in [(author, "author"), (reader, "reader"), (keyless, "phone")] {
        let dir = Dir::new(&format!("sealed-{name}"));
        let open = |id: &PrivateUserId| Tenant::open(T, admin_pem(), id, PW, bag(), Some(dir.0.clone())).unwrap();
        {
            let t = open(&id);
            let get = |db: &str| pull(&t.open_db(db).unwrap(), &alice.open_db(db).unwrap());
            get("directory");
            get("mail");
            let db = t.open_db("mail").unwrap();
            if name == "phone" {
                assert_eq!(lists(&db), (0, 0, 8));
            }
            pull(&t.open_db(UD).unwrap(), &bob.open_db(UD).unwrap());
            settle(&t);
            assert_eq!(lists(&db), (8, 8, 0), "{name}");
            seen(&db).iter().for_each(|id| _ = db.get(id).unwrap());
            t.save_caches().unwrap();
            id = t.private_user(PW).unwrap();
        }
        for _ in 0..2 {
            let t = open(&id);
            let db = t.open_db("mail").unwrap();
            // Each from the cache, before anything else looked for its key.
            let ids: Vec<String> = db.summary().unwrap().entries().unwrap().into_iter().map(|e| e.doc_id).collect();
            assert!(ids.len() == 8 && ids.iter().all(|id| db.get(id).is_ok()), "{name}");
            assert_eq!((db.doc_cache_stats().restored, db.doc_cache_stats().replayed), (8, 0), "{name}");
            assert_eq!(lists(&db), (8, 8, 0), "{name}");
            t.save_caches().unwrap();
        }
    }
}
