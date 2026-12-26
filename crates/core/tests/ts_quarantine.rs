//! Ported from QuarantineDocuments, QuarantineView, ResubmitQuarantined and
//! PushQuarantineRecording.
use anyhow::{bail, Result};
use mindoodb_core::bloom::BloomSummary;
use mindoodb_core::crypto::fingerprint;
use mindoodb_core::db::{Db, NewDoc};
use mindoodb_core::doc::Document;
use mindoodb_core::guard::Quarantined;
use mindoodb_core::lock::Mutex;
use mindoodb_core::quarantine::*;
use mindoodb_core::rights::USER_DIRECTORY_DB;
use mindoodb_core::store::Cursor;
use mindoodb_core::transfer::{Ack, Class, Head, Peer, Rejected, Scan};
use mindoodb_core::trust::Reason;
use mindoodb_core::{Entry, EntryMeta, Identity, Store, Tenant};
use serde_json::json;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::OnceLock;

mod common;
use common::*;
#[path = "common/crew.rs"]
mod crew;
use crew::{crew, Fixture};

const WHY: &str = "denied by Tier 1 policy: no doc_change rule grants this user";

fn pair() -> (Fixture, Rc<Tenant>, Rc<Tenant>) {
    let (f, mut who) = crew(&["alice", "bob"]);
    let bob = who.pop().unwrap();
    (f, who.pop().unwrap(), bob)
}
fn users(t: &Tenant) -> Db<'_> {
    t.open_db(USER_DIRECTORY_DB).unwrap()
}
fn print(t: &Tenant) -> String {
    fingerprint(&t.user().user_signing_public_key)
}
fn note(t: &Tenant, doc: &str, entries: &[&str]) -> Document {
    t.record_refusal("projects", doc, Class::Policy, WHY, entries).unwrap()
}
fn about(t: &Tenant, doc: &str) -> Vec<Refusal> {
    let mut all = t.refusals(Some("projects"), None).unwrap();
    all.retain(|r| r.doc == doc);
    all
}

// ---- QuarantineDocuments.test.ts

// ts: QuarantineDocuments › records a refusal and lists it back verified
// ts: QuarantineDocuments › stores the payload under the tenant default key, not $publicinfos
// ts: QuarantineDocuments › writes nothing when the same refusal is recorded again
// ts: QuarantineDocuments › extends the same record when a further entry is refused
// ts: QuarantineDocuments › caps the entry id list and counts what did not fit
// ts: QuarantineDocuments › refuses to record a quarantine about a quarantine record
#[test]
fn a_record_of_a_refusal() {
    let t = tenant();
    let doc = note(&t, "proj_alpha", &["proj_alpha_d_1"]);
    let mine = about(&t, "proj_alpha");
    assert_eq!(mine.len(), 1);
    let r = &mine[0];
    assert_eq!((r.class, &r.entries[..], &r.reason[..]), (Class::Policy, &["proj_alpha_d_1".to_string()][..], WHY));
    assert_eq!((&r.fingerprint, &r.record), (&print(&t), &doc.id));
    assert_eq!(doc.id, record_id(&print(&t), "projects", "proj_alpha", Class::Policy));
    let users = users(&t);
    let metas = || users.store().doc_metas(&doc.id).unwrap();
    assert!(metas().iter().all(|m| m.decryption_key_id == "default"));

    let before = metas().len();
    assert!(before <= 2);
    for _ in 0..5 {
        std::thread::sleep(std::time::Duration::from_millis(2));
        note(&t, "proj_alpha", &["proj_alpha_d_1"]);
    }
    assert_eq!((metas().len(), about(&t, "proj_alpha")), (before, mine));

    note(&t, "proj_alpha", &["proj_alpha_d_1", "g_2"]);
    let more = about(&t, "proj_alpha");
    assert_eq!((more.len(), &more[0].entries[..]), (1, &["proj_alpha_d_1".to_string(), "g_2".into()][..]));

    let many: Vec<String> = (0..MAX_ENTRIES + 25).map(|i| format!("cascade_{i}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let cascade = note(&t, "proj_cascade", &many);
    let entries = users.store().doc_metas(&cascade.id).unwrap().len();
    note(&t, "proj_cascade", &many);
    assert_eq!(users.store().doc_metas(&cascade.id).unwrap().len(), entries);
    let r = &about(&t, "proj_cascade")[0];
    assert_eq!((r.entries.len(), r.omitted), (MAX_ENTRIES, 25));

    let e = why(t.record_refusal("projects", "qtn_00112233445566778899", Class::Policy, WHY, &["x"]));
    assert!(e.contains("quarantine records are not themselves quarantined"));
}

// ts: QuarantineDocuments › gives two members refused on the same document separate records
// ts: QuarantineDocuments › filters to the records this device wrote itself
// ts: QuarantineDocuments › refuses a delete from another person
// ts: QuarantineDocuments › lets a device clear its own record once the entries are through
// ts: PersonalUserdirectoryDocuments › refuses a change from another person
#[test]
fn each_device_has_its_own() {
    let (f, alice, bob) = pair();
    let hers = note(&alice, "proj_shared", &["a"]);
    let his = note(&bob, "proj_shared", &["b"]);
    assert_ne!(hers.id, his.id);
    f.sync(USER_DIRECTORY_DB);
    let seen: HashSet<String> = about(&alice, "proj_shared").into_iter().map(|r| r.fingerprint).collect();
    assert_eq!(seen, HashSet::from([print(&alice), print(&bob)]));
    let mine = alice.refusals(None, Some(&print(&alice))).unwrap();
    assert!(mine.len() == 1 && mine[0].record == hers.id);
    let e = why(users(&bob).delete(&hers.id));
    assert!(e.contains("only the owning person or the admin can delete a personal document"), "{e}");
    users(&alice).delete(&hers.id).unwrap();
    assert_eq!(about(&alice, "proj_shared").len(), 1);
}

// ts: QuarantineDocuments › discards a record that names someone else's signing key
// ts: QuarantineDocuments › discards a record whose id does not match the fields it names
#[test]
fn nobody_accuses_someone_else() {
    let (_f, alice, bob) = pair();
    let write = |id: &str, key: &str, doc: &str| {
        let values = json!({ "form": "userdirectory", "type": "quarantine", "schemaVersion": 1, "signingPublicKey": key, "dbid": "projects",
            "quarantinedDocId": doc, "rejectionClass": "policy", "reason": "up to no good", "entryIds": [], "firstSeenAt": 1, "updatedAt": 1 });
        let users = users(&bob);
        let mut doc = users.create_doc(NewDoc { id: Some(id), key_id: Some("default"), ..Default::default() }).unwrap();
        let fields: Vec<_> = values.as_object().unwrap().iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        users.change(&mut doc, &fields).unwrap();
        bob.refusal(&users, &doc).unwrap().is_some()
    };
    let (hers, his) = (&alice.user().user_signing_public_key, &bob.user().user_signing_public_key);
    assert!(!write(&record_id(&print(&alice), "projects", "proj_forged", Class::Policy), hers, "proj_forged"));
    assert!(!write("qtn_ffffffffffffffffffff", his, "proj_mismatched"));
    // The same by hand, but right.
    assert!(write(&record_id(&print(&bob), "projects", "proj_right", Class::Policy), his, "proj_right"));
    assert_eq!(bob.refusals(None, None).unwrap().len(), 1);
}

// ---- QuarantineView.test.ts

fn left_out(entry: &str) -> Quarantined {
    Quarantined {
        entry_id: entry.into(),
        doc_id: "proj_alpha".into(),
        dbid: "projects".into(),
        entry_type: "doc_change".into(),
        reason: Reason::Tier2Denied,
        detail: "denied by rule crm-no-edit-archived".into(),
        trusted_time: 1000,
        recorded_at: 2000,
        caused_by_entry_id: None,
    }
}
fn refusal(doc: &str, updated_at: i64) -> Refusal {
    Refusal {
        record: "qtn_deadbeef".into(),
        signing_public_key: "AAA".into(),
        fingerprint: "ab:cd".into(),
        db: "projects".into(),
        doc: doc.into(),
        class: Class::Policy,
        reason: "denied by Tier 1 policy".into(),
        entries: vec!["proj_beta_d_0_h9".into()],
        omitted: 0,
        first_seen_at: 3000,
        updated_at,
    }
}

// ts: QuarantineView › folds every entry of one document and reason into a single row
// ts: QuarantineView › keeps rows apart when the document or the reason differs
// ts: QuarantineView › caps the entry ids it carries and counts the rest
#[test]
fn one_row_for_each_problem() {
    let at = |entry: &str, recorded_at| Quarantined { recorded_at, ..left_out(entry) };
    let rows = inbound(&[at("e1", 2000), at("e2", 2500), at("e3", 1500)]);
    assert_eq!((rows.len(), &rows[0].entries[..]), (1, &["e1".to_string(), "e2".into(), "e3".into()][..]));
    assert_eq!((rows[0].first_seen_at, rows[0].updated_at, &rows[0].reason[..]), (1500, 2500, "tier2_denied"));
    let rows = inbound(&[
        left_out("e1"),
        Quarantined { reason: Reason::CascadeDependent, ..left_out("e2") },
        Quarantined { doc_id: "proj_gamma".into(), ..left_out("e3") },
        Quarantined { dbid: "other".into(), ..left_out("e4") },
    ]);
    assert_eq!(rows.len(), 4);
    let many: Vec<Quarantined> = (0..MAX_ENTRIES + 17).map(|i| left_out(&format!("e{i}"))).collect();
    let rows = inbound(&many);
    assert_eq!((rows[0].entries.len(), rows[0].omitted), (MAX_ENTRIES, 17));
}

// ts: QuarantineView › carries the fields only an outbound record has
// ts: QuarantineView › does not let an outbound record's own id stand in for the document it is about
// ts: QuarantineView › puts the most recent problem first across both directions
// ts: QuarantineView › orders deterministically when two rows share a timestamp
// ts: QuarantineView › returns nothing for an empty log
#[test]
fn both_directions_in_one_list() {
    let row = &outbound(&[refusal("proj_beta", 4000)])[0];
    assert_eq!((&row.doc[..], &row.detail[..]), ("proj_beta", "denied by Tier 1 policy"));
    assert_eq!(row.refused, Some(("ab:cd".into(), "qtn_deadbeef".into())));
    let docs = |rows: Vec<Row>| rows.into_iter().map(|r| r.doc).collect::<Vec<_>>();
    let here = inbound(&[Quarantined { recorded_at: 5000, ..left_out("e") }]);
    let all = merged([here, outbound(&[refusal("proj_old", 1000), refusal("proj_new", 9000)])]);
    assert_eq!(docs(all), ["proj_new", "proj_alpha", "proj_old"]);
    assert_eq!(docs(merged([outbound(&[refusal("b", 1000), refusal("a", 1000)])])), ["a", "b"]);
    assert!(merged([inbound(&[]), outbound(&[])]).is_empty());
}

// ---- ResubmitQuarantined.test.ts

/// Refuses some entries, or everything if it cannot be reached.
#[derive(Default)]
struct Remote {
    refuse: Vec<String>,
    down: bool,
    offered: Mutex<Vec<String>>,
}
impl Remote {
    fn offered(&self) -> Vec<String> {
        let mut all = std::mem::take(&mut *self.offered.lock().unwrap());
        all.sort();
        all
    }
}
impl Peer for Remote {
    fn identity(&self) -> Result<String> {
        Ok("remote".into())
    }
    fn head(&self) -> Result<Head> {
        unreachable!()
    }
    fn scan(&self, _: Option<&Cursor>, _: usize) -> Result<Scan> {
        unreachable!()
    }
    fn bloom(&self) -> Result<BloomSummary> {
        unreachable!()
    }
    fn has(&self, _: &[String]) -> Result<HashSet<String>> {
        unreachable!()
    }
    fn get(&self, _: &[EntryMeta]) -> Result<Vec<Entry>> {
        unreachable!()
    }
    fn put(&self, entries: Vec<Entry>) -> Result<Ack> {
        let mut all = self.offered.lock().unwrap();
        all.extend(entries.iter().map(|e| e.meta.id.clone()));
        if self.down {
            bail!("server unreachable");
        }
        let refused = entries.iter().filter(|e| self.refuse.contains(&e.meta.id));
        let rejected = refused.map(|e| Rejected { id: e.meta.id.clone(), reason: "still denied".into(), class: Class::Policy });
        Ok(Ack { receipts: vec![], rejected: rejected.collect() })
    }
}
/// A store with so many entries, and their ids in order.
fn local(n: usize) -> (Mutex<Store>, Vec<String>) {
    static ME: OnceLock<Identity> = OnceLock::new();
    let me = ME.get_or_init(|| people().me.unlock(PW).unwrap());
    let entries: Vec<Entry> = (0..n).map(|i| Document::create(&bag().ring(T), me, &[("n", json!(i))]).unwrap().1).collect();
    let mut s = Store::in_memory().unwrap();
    s.put(&entries).unwrap();
    let mut ids: Vec<String> = entries.into_iter().map(|e| e.meta.id).collect();
    ids.sort();
    (Mutex::new(s), ids)
}
fn recorded(t: &Tenant, doc: &str, class: Class, entries: &[String]) -> Refusal {
    let entries: Vec<&str> = entries.iter().map(String::as_str).collect();
    let d = t.record_refusal("projects", doc, class, WHY, &entries).unwrap();
    t.refusal(&users(t), &d).unwrap().unwrap()
}

// ts: ResubmitQuarantined › never offers a purged entry again
// ts: ResubmitQuarantined › does not re-offer a %s rejection either
// ts: ResubmitQuarantined › does re-offer a %s rejection, since something outside the entry can have changed
// ts: ResubmitQuarantined › agrees with the taxonomy about which classes are worth another attempt
// ts: ResubmitQuarantined › withdraws the record once every entry gets through
#[test]
fn what_is_offered_again() {
    let t = tenant();
    let (store, ids) = local(2);
    for class in [Class::Purged, Class::Signature, Class::RevokedKey, Class::Exists] {
        assert!(!class.may_be_offered_again());
        let (r, remote) = (recorded(&t, "doc", class, &ids), Remote::default());
        let got = t.offer_again(std::slice::from_ref(&r), &store, &remote, MAX_OFFERS).unwrap();
        assert_eq!((got.skipped, got.offers.len(), remote.offered().len()), (1, 0, 0));
        assert!(users(&t).find(&r.record).unwrap().is_some());
    }
    for class in [Class::Policy, Class::UntrustedKey] {
        assert!(class.may_be_offered_again());
        let (r, remote) = (recorded(&t, "doc", class, &ids), Remote::default());
        let got = t.offer_again(std::slice::from_ref(&r), &store, &remote, MAX_OFFERS).unwrap();
        assert_eq!((got.skipped, &remote.offered()), (0, &ids));
        let mut accepted = got.offers[0].accepted.clone();
        accepted.sort();
        assert_eq!((accepted, got.offers[0].cleared), (ids.clone(), true));
        assert!(users(&t).find(&r.record).unwrap().is_none());
    }
}

// ts: ResubmitQuarantined › leaves the record standing while anything is still refused
// ts: ResubmitQuarantined › withdraws a record whose entries are no longer here at all
// ts: ResubmitQuarantined › reports an unreachable server instead of throwing
#[test]
fn what_becomes_of_the_record() {
    let t = tenant();
    let (store, ids) = local(2);
    let r = recorded(&t, "doc", Class::Policy, &ids);
    let writes = || users(&t).store().doc_metas(&r.record).unwrap().len();
    let before = writes();
    let offer = |store: &Mutex<Store>, remote: &Remote| {
        t.offer_again(std::slice::from_ref(&r), store, remote, MAX_OFFERS).unwrap().offers.pop().unwrap()
    };
    let o = offer(&store, &Remote { refuse: vec![ids[1].clone()], ..Default::default() });
    assert_eq!((&o.accepted[..], &o.refused[0].id, o.cleared), (&ids[..1], &ids[1], false));
    let o = offer(&store, &Remote { down: true, ..Default::default() });
    assert!(o.error.unwrap().contains("server unreachable") && !o.cleared && o.accepted.is_empty());
    assert_eq!(writes(), before);
    let remote = Remote::default();
    let o = offer(&local(0).0, &remote);
    assert_eq!((&o.missing, o.cleared, remote.offered().len()), (&ids, true, 0));
    assert!(users(&t).find(&r.record).unwrap().is_none());
}

// ts: ResubmitQuarantined › stops at the per-pass budget and leaves the rest for later
// ts: ResubmitQuarantined › counts a final record against neither the budget nor the outcomes
// ts: ResubmitQuarantined › does nothing when there is nothing quarantined
#[test]
fn a_few_at_a_time() {
    let t = tenant();
    let (store, ids) = local(30);
    let many: Vec<Refusal> = ids
        .iter()
        .enumerate()
        .map(|(i, id)| Refusal { record: format!("qtn_r{i}"), entries: vec![id.clone()], ..refusal(&format!("proj_{i}"), 1) })
        .collect();
    let remote = Remote::default();
    let got = t.offer_again(&many, &store, &remote, 4).unwrap();
    assert_eq!((got.offers.len(), got.waiting, remote.offered().len()), (4, 26, 4));
    let two = [Refusal { class: Class::Purged, ..many[0].clone() }, many[1].clone()];
    let got = t.offer_again(&two, &store, &remote, 1).unwrap();
    assert_eq!((got.skipped, got.waiting, remote.offered()), (1, 0, vec![ids[1].clone()]));
    let got = t.offer_again(&[], &store, &remote, MAX_OFFERS).unwrap();
    assert!(got.offers.is_empty() && got.skipped == 0 && got.waiting == 0);
}

// ---- PushQuarantineRecording.test.ts

fn refused(doc: &str, hash: &str, class: Class) -> Rejected {
    Rejected { id: format!("{doc}_d_0_{hash}"), reason: WHY.into(), class }
}

// ts: PushQuarantineRecording › folds a cascade into one record per document and class
// ts: PushQuarantineRecording › counts a refused quarantine record instead of recording another one
// ts: PushQuarantineRecording › writes nothing when the same refusal is reported again
// ts: PushQuarantineRecording › files an entry whose id follows no known scheme under a sentinel document
// ts: PushQuarantineRecording › does nothing at all when the push was clean
#[test]
fn after_a_push() {
    let t = tenant();
    let p = Class::Policy;
    let one = |hash, class| refused("cascade_one", hash, class);
    let all = [one("h1", p), one("h2", p), one("h3", p), one("h4", Class::Purged), refused("cascade_two", "h5", p)];
    let r = t.record_refusals("projects", &all);
    assert_eq!((r.failures.len(), r.skipped), (0, 0));
    let want = [("cascade_one", p, 3), ("cascade_one", Class::Purged, 1), ("cascade_two", p, 1)];
    assert_eq!(r.recorded, want.map(|(doc, class, n)| (doc.to_string(), class, n)));
    let records = about(&t, "cascade_one");
    assert_eq!(records.len(), 2);
    assert_eq!(records.iter().find(|r| r.class == p).unwrap().entries.len(), 3);
    let count = || users(&t).store().count().unwrap();
    let before = count();
    (0..4).for_each(|_| _ = t.record_refusals("projects", &all));
    assert_eq!((count(), about(&t, "cascade_one")), (before, records));

    let r = t.record_refusals("projects", &[refused("qtn_a1b2c3", "h1", p), refused("qtn_a1b2c3", "h2", p), refused("legit_doc", "h3", p)]);
    assert_eq!((r.skipped, r.recorded), (2, vec![("legit_doc".to_string(), p, 1)]));
    assert!(about(&t, "qtn_a1b2c3").is_empty());

    let odd = Rejected { id: "opaque-entry-id".into(), reason: "refused".into(), class: Class::Signature };
    assert_eq!(t.record_refusals("projects", &[odd]).recorded, [(UNKNOWN_DOC.to_string(), Class::Signature, 1)]);
    assert_eq!(about(&t, UNKNOWN_DOC)[0].entries, ["opaque-entry-id"]);
    // Files count for their document, whatever its name looks like.
    let ids = ["a_d_b_d_0f_0a", "pic_a_65f_66b"].map(|id| Rejected { id: id.into(), reason: "refused".into(), class: p });
    let r = t.record_refusals("projects", &ids);
    assert_eq!(r.recorded, [("a_d_b".to_string(), p, 1), ("pic".to_string(), p, 1)]);

    let before = count();
    assert_eq!(t.record_refusals("projects", &[]), Recorded::default());
    assert_eq!(count(), before);
}

// ts: PushQuarantineRecording › still records the rest when one record cannot be written
#[test]
fn one_record_fails() {
    // Bob took the place of one of her records, which she cannot change now.
    let (f, alice, bob) = pair();
    let id = record_id(&print(&alice), "projects", "flaky_one", Class::Policy);
    let new = NewDoc { id: Some(&id), key_id: Some("default"), ..Default::default() };
    users(&bob).create_doc(new).unwrap();
    f.sync(USER_DIRECTORY_DB);
    let r = alice.record_refusals("projects", &[refused("flaky_one", "h1", Class::Policy), refused("flaky_two", "h2", Class::Policy)]);
    assert_eq!(r.recorded, [("flaky_two".to_string(), Class::Policy, 1)]);
    assert_eq!((r.failures.len(), &r.failures[0].0[..]), (1, "flaky_one"));
    assert!(r.failures[0].2.contains("personal document"), "{}", r.failures[0].2);
}

/// Not in TypeScript: the whole way, from a refused push until the rule allows it.
#[test]
fn from_the_push_to_the_second_try() {
    use mindoodb_core::tenant::Kind;
    let t = tenant();
    let db = t.open_db("projects").unwrap();
    let doc = db.create(None, &[("n", json!(1))]).unwrap();
    let store = db.peer(Kind::Docs).unwrap();
    let ids = store.lock().unwrap().all_ids().unwrap();
    let rejected: Vec<Rejected> = ids.iter().map(|id| Rejected { id: id.clone(), reason: WHY.into(), class: Class::Policy }).collect();
    t.record_refusals("projects", &rejected);
    let rows = t.quarantine("projects").unwrap();
    assert_eq!((rows.len(), &rows[0].doc, &rows[0].entries), (1, &doc.id, &ids));
    let got = t.offer_again(&t.refusals(Some("projects"), None).unwrap(), &store, &Remote::default(), MAX_OFFERS).unwrap();
    assert!(got.offers[0].cleared && t.quarantine("projects").unwrap().is_empty());
}
