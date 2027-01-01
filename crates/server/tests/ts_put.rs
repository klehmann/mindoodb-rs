//! What a server takes and shows. Ported from ServerWitnessStamping, V2FormatFloor,
//! RemoteWipe, UserDirectoryInvariant, ServerAccessControlHttp and DocHistoryPurgeServer.
use mdb_server::host::{Host, Refused};
use mdb_server::purges::Purges;
use mindoodb_core::crypto::Witness;
use mindoodb_core::doc::Document;
use mindoodb_core::keys::{DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::login::{Known, Logins, Token};
use mindoodb_core::rights::Rule;
use mindoodb_core::tenant::Kind;
use mindoodb_core::transfer::{Ack, Class};
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{now_ms, Entry, EntryMeta, Identity, Tenant};
use serde_json::{json, Value};

#[path = "../../core/tests/common/mod.rs"]
mod common;
use common::*;

const ALICE: &str = "CN=testuser/O=testtenant";
const BOB: &str = "CN=otheruser/O=testtenant";
const T_A: i64 = 1_800_000_000_000;
const T_B: i64 = T_A + 3_600_000;

fn witness(seed: u8) -> Witness {
    Witness::from_seed(&[seed; 32]).unwrap()
}
/// The server's tenant. Its directory arrived earlier, so it has receipts.
fn stamped(client: &Tenant) -> Tenant {
    let server = server_of(client);
    stamp(&server, "directory", 1);
    server
}
fn token(pem: &str) -> Token {
    Token::new("", T, pem, 0)
}
fn all(t: &Tenant, db: &str, kind: Kind) -> Vec<Entry> {
    let store = t.store(db, kind).unwrap();
    let store = store.lock().unwrap();
    store.get(&store.all_ids().unwrap()).unwrap()
}

/// Alice's copy of the tenant, with Bob as another user, and a server.
struct Lab {
    client: Tenant,
    host: Host,
    alice: Identity,
    bob: Identity,
}
impl Lab {
    fn new() -> Self {
        Self::with(1, vec![])
    }
    /// The server signs with key `seed` and trusts others.
    fn with(seed: u8, trusts: Vec<Known>) -> Self {
        let client = tenant();
        client.register_user(admin(), &people().other.to_public(), None).unwrap();
        let logins = Logins::default();
        *logins.servers.write().unwrap() = trusts;
        let host = Host::new(stamped(&client), logins, witness(seed), Purges::default()).unwrap();
        Self { client, host, alice: people().me.unlock(PW).unwrap(), bob: people().other.unlock(PW).unwrap() }
    }
    fn put_at(&self, who: &str, db: &str, entries: &[Entry], now: i64) -> Result<Ack, Refused> {
        self.host.put(&token(who), db, Kind::Docs, entries.to_vec(), now)
    }
    fn put(&self, who: &Identity, db: &str, entries: &[Entry]) -> Ack {
        self.put_at(&who.signing_public_pem, db, entries, now_ms()).unwrap()
    }
    /// What the administrator changed goes to the server.
    fn sync_directory(&self) {
        let ack = self.put_at(admin_pem(), "directory", &all(&self.client, "directory", Kind::Docs), now_ms()).unwrap();
        assert!(ack.rejected.is_empty(), "{:?}", ack.rejected);
    }
    fn stored(&self, db: &str) -> Vec<Entry> {
        all(&self.host.tenant, db, Kind::Docs)
    }
    fn seen_by(&self, who: &Token, db: &str) -> Vec<Entry> {
        let view = self.host.enter(who, db, Kind::Docs).unwrap();
        let store = self.host.store(db, Kind::Docs).unwrap();
        self.stored(db).into_iter().filter(|e| view.shows(&store.lock().unwrap(), &e.meta).unwrap()).collect()
    }
}
fn admin() -> &'static Identity {
    &people().admin_key
}
fn create(who: &Identity) -> (Document, Entry) {
    Document::create(&bag().ring(T), who, &[("title", json!("original"))]).unwrap()
}
fn change(doc: &mut Document, who: &Identity) -> Entry {
    doc.change(&bag().ring(T), who, &[("title", json!(who.username))]).unwrap()
}
/// The same entry with other metadata, signed again.
fn altered(e: &Entry, who: &Identity, id: &str, edit: impl Fn(&mut EntryMeta)) -> Entry {
    let mut e = e.clone();
    e.meta.id = id.into();
    edit(&mut e.meta);
    e.sign(who).unwrap();
    e
}
/// As written before entries had a version.
fn legacy(e: &Entry) -> Entry {
    let mut e = e.clone();
    e.meta.extra.remove("entryVersion");
    e.meta.metadata_signature = None;
    e
}
fn classes(ack: &Ack) -> Vec<Class> {
    ack.rejected.iter().for_each(|r| println!("{}", r.reason));
    ack.rejected.iter().map(|r| r.class).collect()
}
/// One entry, refused for this reason.
fn assert_refused(ack: Ack, class: Class, why: &str) {
    assert!(ack.receipts.is_empty());
    assert_eq!(classes(&ack), [class]);
    assert!(ack.rejected[0].reason.contains(why), "{}", ack.rejected[0].reason);
}
fn receipt(m: &EntryMeta) -> (Option<i64>, Option<&str>) {
    (m.received_at, m.received_by_public_key.as_deref())
}

// ts: ServerWitnessStamping › stamps a verifiable witness receipt on accepted entries
// ts: ServerWitnessStamping › acknowledges a re-pushed duplicate with the STORED receipt instead of re-stamping
// ts: ServerWitnessStamping › does not witness legacy entries that carry no entryVersion
// ts: ServerWitnessStamping › accepts a valid legacy entry (ciphertext-only signature, no metadataSignature)
#[test]
fn receipts() {
    let lab = Lab::new();
    let e = create(&lab.alice).1;
    let key = witness(1).public_pem;
    let pem = lab.alice.signing_public_pem.as_str();
    let first = lab.put_at(pem, "main", std::slice::from_ref(&e), T_A).unwrap();
    assert_eq!(receipt(&first.receipts[0]), (Some(T_A), Some(key.as_str())));
    let stored = &lab.stored("main")[0].meta;
    assert!(stored.verify_witness("main") && !stored.verify_witness("other"));
    let again = lab.put_at(pem, "main", &[e], T_B).unwrap();
    assert_eq!((again.receipts[0].received_at, again.rejected.len()), (Some(T_A), 0));

    let old = legacy(&create(&lab.alice).1);
    let ack = lab.put(&lab.alice, "main", &[old]);
    assert_eq!((ack.rejected.len(), receipt(&ack.receipts[0])), (0, (None, None)));
    assert!(ack.receipts[0].received_date_signature.is_none() && lab.stored("main")[1].meta.received_at.is_none());
}

fn known(w: &Witness) -> Known {
    Known { name: "CN=server-a".into(), signing_key: w.public_pem.clone(), encryption_key: String::new() }
}

// ts: ServerWitnessStamping › keeps A's receipt when B trusts A, and the client's metadata stays unchanged
// ts: ServerWitnessStamping › keeps its own receipt on a client push (own witness key)
// ts: ServerWitnessStamping › re-stamps when B does not trust A (old behaviour)
// ts: ServerWitnessStamping › re-stamps a client-pushed receipt with a broken signature instead of storing it
#[test]
fn receipts_of_other_servers() {
    let a = witness(1);
    let (trusting, stranger) = (Lab::with(2, vec![known(&a)]), Lab::with(2, vec![]));
    let own = Lab::with(1, vec![]);
    let (a, b) = (a.public_pem, witness(2).public_pem);
    let pem = trusting.alice.signing_public_pem.as_str();
    let mut e = create(&trusting.alice).1;
    witness(1).stamp(&mut e.meta, "main", T_A);
    let mut forged = e.clone();
    forged.meta.received_at = Some(T_A - 86_400_000);
    for (lab, e, at, by) in [(&trusting, &e, T_A, &a), (&own, &e, T_A, &a), (&stranger, &e, T_B, &b)] {
        let ack = lab.put_at(pem, "main", std::slice::from_ref(e), T_B).unwrap();
        assert_eq!(receipt(&ack.receipts[0]), (Some(at), Some(by.as_str())));
        let stored = &lab.stored("main")[0].meta;
        assert!(stored.verify_witness("main") && receipt(stored) == receipt(&ack.receipts[0]));
    }
    let fresh = Lab::with(2, vec![known(&witness(1))]);
    let ack = fresh.put_at(pem, "main", &[forged], T_B).unwrap();
    assert_eq!(receipt(&ack.receipts[0]), (Some(T_B), Some(b.as_str())));
    // A receipt for another database is none here.
    let mut moved = create(&trusting.alice).1;
    witness(1).stamp(&mut moved.meta, "elsewhere", T_A);
    assert_eq!(trusting.put_at(pem, "main", &[moved], T_B).unwrap().receipts[0].received_at, Some(T_B));
}

// ts: ServerWitnessStamping › leaves the peer path unchanged: trusted receipt kept, unverifiable receipt rejected
#[test]
fn another_server_brings_receipts() {
    let a = witness(1);
    let e = Lab::new();
    let mine = create(&e.alice).1;
    e.put_at(&e.alice.signing_public_pem, "main", &[mine], T_A).unwrap();
    let e = e.stored("main").remove(0);
    let b = Lab::with(2, vec![known(&a)]);
    let ack = b.put_at(&a.public_pem, "main", std::slice::from_ref(&e), T_B).unwrap();
    assert_eq!((ack.rejected.len(), receipt(&ack.receipts[0])), (0, (Some(T_A), Some(a.public_pem.as_str()))));
    // From a peer that is known, by a witness that is not.
    let c = Lab::with(3, vec![known(&witness(2))]);
    let ack = c.put_at(&witness(2).public_pem, "main", &[e], T_B).unwrap();
    assert_refused(ack, Class::Signature, "not verifiable");
    assert!(c.stored("main").is_empty());
}

// ts: SimpleMindooDirectory › tolerates comment and arbitrary extra fields, and a missing username
// ts: SimpleMindooDirectory › identifies entries by signing key, not username
// ts: SimpleMindooDirectory › still resolves a legacy username when one is supplied (back-compat)
#[test]
fn a_server_without_the_directory_has_a_list() {
    let dir = Dir::new("listed");
    std::fs::create_dir_all(&dir.0).unwrap();
    std::fs::write(dir.0.join("server.identity.json"), json!(people().other).to_string()).unwrap();
    let hub = mdb_server::hub::Hub::open(&dir.0, PW).unwrap();
    let (root, me) = (people().admin.to_public(), people().me.to_public());
    let list = |id: &str, more: Value| {
        let mut user = json!({ "signingPublicKey": me.user_signing_public_key, "encryptionPublicKey": me.user_encryption_public_key });
        user.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let config = json!({ "adminSigningPublicKey": root.user_signing_public_key,
            "adminEncryptionPublicKey": root.user_encryption_public_key, "users": [user] });
        std::fs::create_dir_all(dir.0.join(id)).unwrap();
        std::fs::write(dir.0.join(id).join("config.json"), config.to_string()).unwrap();
        hub.host(id).unwrap()
    };
    let nameless = list("nameless", json!({ "comment": "alice's laptop", "department": "engineering" }));
    let (l, t, key) = (&nameless.logins, &nameless.tenant, me.user_signing_public_key.as_str());
    assert!(l.user_of(t, key).unwrap().is_some());
    assert_eq!(l.encryption_key(t, key).unwrap(), Some(me.user_encryption_public_key.clone()));
    assert_eq!((l.user_of(t, "unknown").unwrap(), l.encryption_key(t, "unknown").unwrap()), (None, None));
    assert!(l.challenge(t, None, Some(key)).is_ok() && l.challenge(t, Some("anything"), None).is_err());
    // Entries of those on the list count, and of the administrator.
    let alice = people().me.unlock(PW).unwrap();
    let bob = people().other.unlock(PW).unwrap();
    let written: Vec<Entry> = [&alice, admin(), &bob].map(|who| create(who).1).into();
    let ack = nameless.put(&Token::new("", "nameless", key, 0), "main", Kind::Docs, written, now_ms()).unwrap();
    assert_eq!((ack.receipts.len(), ack.rejected.len()), (2, 1));

    let named = list("named", json!({ "username": "Alice" }));
    let (l, t) = (&named.logins, &named.tenant);
    assert!(l.challenge(t, Some("alice"), None).is_ok() && l.challenge(t, Some("bob"), None).is_err());
    assert_eq!(l.user_of(t, key).unwrap().as_deref(), Some("Alice"));
}

// ts: ServerWitnessStamping › does not self-witness entries authored by the witness itself
#[test]
fn a_server_does_not_witness_itself() {
    let mut lab = Lab::new();
    let own = Witness::of(&lab.bob);
    lab.host = Host::new(stamped(&lab.client), Default::default(), own, Purges::default()).unwrap();
    let ack = lab.put(&lab.alice, "main", &[create(&lab.bob).1, create(&lab.alice).1]);
    assert_eq!(receipt(&ack.receipts[0]), (None, None));
    assert_eq!(ack.receipts[1].received_by_public_key.as_ref(), Some(&lab.bob.signing_public_pem));
}

// ts: ServerWitnessStamping › rejects an entry whose contentHash does not match the payload
// ts: ServerWitnessStamping › rejects an entry whose metadata was tampered after signing
// ts: ServerWitnessStamping › rejects an entry signed by an untrusted key as self-resolving
// ts: ServerWitnessStamping › stores the healthy remainder of a batch containing one poisoned entry
// ts: ServerWitnessStamping › accepts and stores an attachment-bearing entry whose attachmentRefs are bound
// ts: ServerWitnessStamping › rejects an entry whose attachmentRefs were tampered after signing
// ts: ServerWitnessStamping › accepts a sealed-recipient entry after a JSON wire round-trip
// ts: ServerWitnessStamping › rejects a sealed-recipient entry whose recipients were dropped on the wire
// ts: SealedRecipientNetworkSync › JSON wire codec keeps recipients so the server accepts the push
// ts: SealedRecipientNetworkSync › dropping recipients on the wire produces 'invalid author signature'
#[test]
fn signatures() {
    let lab = Lab::new();
    let put = |e: &Entry| lab.put(&lab.alice, "main", std::slice::from_ref(e));
    let broken = |e: &Entry, edit: &dyn Fn(&mut EntryMeta)| {
        let mut e = e.clone();
        edit(&mut e.meta);
        e
    };
    let e = create(&lab.alice).1;
    let bad = broken(&e, &|m| m.content_hash = "deadbeef".repeat(8));
    assert_refused(put(&bad), Class::Signature, "content hash");
    assert_refused(put(&broken(&e, &|m| m.entry_type = "doc_delete".into())), Class::Signature, "invalid author signature");
    assert_refused(put(&broken(&e, &|m| m.metadata_signature = Some("?".into()))), Class::Signature, "invalid author signature");
    // Trusted neither as a user nor as a server.
    let stranger = witness(9).public_pem;
    assert_refused(put(&broken(&e, &|m| m.created_by_public_key = stranger.clone())), Class::UntrustedKey, "not signed by a trusted user");
    assert!(lab.stored("main").is_empty());

    let with_files = altered(&create(&lab.alice).1, &lab.alice, "files", |m| {
        let refs = json!([{ "attachmentId": "att-1", "lastChunkId": "c1", "size": 100 }, { "attachmentId": "att-2", "lastChunkId": "c2", "size": 200 }]);
        m.attachment_refs = serde_json::from_value(refs).unwrap();
    });
    let swapped = broken(&with_files, &|m| m.attachment_refs.as_mut().unwrap()[0].last_chunk_id = "evil".into());
    assert_refused(put(&swapped), Class::Signature, "invalid author signature");
    let sealed = altered(&create(&lab.alice).1, &lab.alice, "sealed", |m| {
        let wrap = json!({ "kind": "user", "keyFingerprint": "fp-alice", "wrapped": "wrap-alice" });
        m.recipients = Some(json!({ "epoch": 1, "bundle": "bundle-b64", "wraps": [wrap] }));
    });
    assert_refused(put(&broken(&sealed, &|m| m.recipients = None)), Class::Signature, "invalid author signature");
    let over_the_wire =
        Entry { meta: serde_json::from_str(&serde_json::to_string(&sealed.meta).unwrap()).unwrap(), data: sealed.data.clone() };

    let ack = lab.put(&lab.alice, "main", &[with_files.clone(), bad, over_the_wire]);
    assert_eq!((ack.receipts.len(), classes(&ack)), (2, vec![Class::Signature]));
    let stored = lab.stored("main");
    let refs = |e: &Entry| serde_json::to_value(&e.meta.attachment_refs).unwrap();
    assert_eq!((stored.len(), refs(&stored[0]), &stored[1].meta.recipients), (2, refs(&with_files), &sealed.meta.recipients));
}

// ts: V2FormatFloor › accepts a valid epoch-millisecond cutoff and round-trips through the parser
// ts: V2FormatFloor › rejects non-numeric / negative cutoffs
// ts: V2FormatFloor › treats a malformed cutoff as absent when parsing
// ts: V2FormatFloor › rejects a legacy v1 entry when requireMetadataSignature is set
// ts: V2FormatFloor › accepts a v2 entry regardless of the floor
// ts: V2FormatFloor › rejects a v1 entry once the cutoff has passed (server clock)
// ts: V2FormatFloor › accepts a v2 entry after the cutoff
// ts: V2FormatFloor › grandfathers a v1 entry when the cutoff is still in the future
// ts: V2FormatFloor › cannot be bypassed by backdating a forged v1 entry's createdAt
// ts: V2FormatFloor › exempts the directory store from the floor
// ts: V2FormatFloor › imposes no floor when the directory reports no cutoff
#[test]
fn signed_metadata_from_a_date_on() {
    let lab = Lab::new();
    let since = |t: Value| lab.client.set_policy(admin(), None, &[("requireMetadataSignatureSince", t)]);
    let old = || legacy(&create(&lab.alice).1);
    assert!(lab.put(&lab.alice, "main", &[old()]).rejected.is_empty());
    assert!(since(json!(-1)).is_err() && since(json!("soon")).is_err() && since(json!(null)).is_err());
    since(json!(T_A)).unwrap();
    lab.sync_directory();
    let pem = lab.alice.signing_public_pem.as_str();
    assert!(lab.put_at(pem, "main", &[old()], T_A - 1).unwrap().rejected.is_empty());
    assert_refused(lab.put_at(pem, "main", &[old()], T_A).unwrap(), Class::Signature, "v2 metadata signature");
    let mut backdated = old();
    backdated.meta.created_at = 1_000_000_000_000;
    assert_refused(lab.put_at(pem, "main", &[backdated], T_A).unwrap(), Class::Signature, "v2 metadata signature");
    let new = create(&lab.alice).1;
    assert!(new.verify_metadata_signed().is_ok() && legacy(&new).verify().is_ok() && legacy(&new).verify_metadata_signed().is_err());
    assert!(lab.put_at(pem, "main", &[new], T_A).unwrap().rejected.is_empty());
    let by_admin = legacy(&Document::create_as("note", PUBLIC_INFOS_KEY, &bag().ring(T), admin(), &[("x", json!(1))]).unwrap().1);
    assert!(lab.put_at(admin_pem(), "directory", &[by_admin], T_A).unwrap().rejected.is_empty());
    // A damaged date in the directory is none.
    let broken = Lab::new();
    write_as_admin(
        &broken.client,
        "acl_defaultpolicy",
        &[("form", json!("accesscontrol")), ("type", json!("defaultpolicy")), ("requireMetadataSignatureSince", json!("soon"))],
    );
    broken.sync_directory();
    assert!(broken.put(&broken.alice, "main", &[old()]).rejected.is_empty());
}

// ts: ServerWitnessStamping › judges a kept client receipt at its receivedAt, an unverifiable one at the server's clock
#[test]
fn administrators_at_the_time_of_the_receipt() {
    let a = witness(1);
    let lab = Lab::with(2, vec![known(&a)]);
    // Bob is an administrator only until T_A.
    let key: String = lab.bob.signing_public_pem.split_whitespace().collect();
    let id = format!("acl_adminkey_{}", mindoodb_core::crypto::sha256_hex(key.as_bytes()));
    let fields = |id: &str| {
        write_as_admin(
            &lab.client,
            id,
            &[
                ("form", json!("accesscontrol")),
                ("type", json!("adminkey")),
                ("signingPublicKey", json!(lab.bob.signing_public_pem)),
                ("encryptionPublicKey", json!(people().other.to_public().user_encryption_public_key)),
                ("validUntil", json!(T_A + 1)),
            ],
        )
    };
    fields(&id);
    lab.sync_directory();
    let note = |id: &str| Document::create_as(id, PUBLIC_INFOS_KEY, &bag().ring(T), &lab.bob, &[("x", json!(1))]).unwrap().1;
    let pem = lab.bob.signing_public_pem.as_str();
    let mut then = note("note-1");
    a.stamp(&mut then.meta, "directory", T_A);
    assert_eq!(lab.put_at(pem, "directory", &[then], T_B).unwrap().receipts[0].received_at, Some(T_A));
    let mut unknown = note("note-2");
    witness(7).stamp(&mut unknown.meta, "directory", T_A);
    assert_refused(lab.put_at(pem, "directory", &[unknown], T_B).unwrap(), Class::Policy, "Admin-only");
    // Never the documents that say who is an administrator.
    let mut own = note("acl_adminkey_x");
    a.stamp(&mut own.meta, "directory", T_A);
    assert_refused(lab.put_at(pem, "directory", &[own], T_A).unwrap(), Class::Policy, "Only the root admin");
    assert_refused(lab.put_at(admin_pem(), "directory", &[create(&lab.alice).1], T_A).unwrap(), Class::Policy, "Admin-only");
}

// ts: ServerWitnessStamping › rejects a push denied by the Tier 1 evaluator as a policy rejection
// ts: ServerWitnessStamping › keeps pushing the rest of a batch when Tier 1 denies one entry
// ts: ServerAccessControlHttp › deny rules for create, change, delete and undelete refuse those pushes
#[test]
fn deny_rules() {
    let lab = Lab::new();
    let (mut doc, first) = create(&lab.alice);
    lab.put(&lab.alice, "main", std::slice::from_ref(&first));
    lab.client.set_policy(admin(), None, &[]).unwrap();
    let ops = ["doc_create", "doc_change", "doc_delete", "doc_undelete"];
    for op in ops {
        let id = format!("no_{op}");
        lab.client.set_rule(admin(), &Rule { id: &id, op, db: "main", deny: true, users: &[BOB], ..Default::default() }).unwrap();
    }
    lab.sync_directory();
    let change = change(&mut doc, &lab.bob);
    let of = |op: &str| altered(&change, &lab.bob, op, |m| m.entry_type = op.into());
    let mine = create(&lab.alice).1;
    let ack = lab.put(&lab.bob, "main", &[create(&lab.bob).1, of(ops[1]), of(ops[2]), mine.clone(), of(ops[3])]);
    assert_eq!(classes(&ack), [Class::Policy; 4]);
    for (r, op) in ack.rejected.iter().zip(ops) {
        assert!(r.reason.contains("denied by Tier 1 policy") && r.reason.contains(&format!("no_{op}")), "{}", r.reason);
    }
    let ids: Vec<_> = lab.stored("main").into_iter().map(|e| e.meta.id).collect();
    assert_eq!(ids, [first.meta.id, mine.meta.id]);
    assert_eq!(lab.put(&lab.bob, "elsewhere", &[create(&lab.bob).1]).rejected.len(), 0);
}

// ts: ServerAccessControlHttp › an allow rule opens a deny baseline for its target only
// ts: ServerAccessControlHttp › a refused create leaves no document other members can see
// ts: ServerAccessControlHttp › $author: only the creator may change a document
#[test]
fn allow_rules() {
    let lab = Lab::new();
    let (mut doc, first) = create(&lab.alice);
    lab.put(&lab.alice, "main", &[first]);
    lab.client.set_policy(admin(), None, &[]).unwrap();
    lab.client.set_policy(admin(), Some("main"), &[("denyDocCreate", json!(true)), ("denyDocChange", json!(true))]).unwrap();
    lab.client.set_rule(admin(), &Rule { id: "create", op: "doc_create", db: "main", users: &[ALICE], ..Default::default() }).unwrap();
    lab.client.set_rule(admin(), &Rule { id: "own", op: "doc_change", db: "main", pseudo: &["$author"], ..Default::default() }).unwrap();
    lab.sync_directory();
    let (mut bobs, bob_first) = create(&lab.bob);
    let refused = lab.put(&lab.bob, "main", &[bob_first, change(&mut doc, &lab.bob)]);
    assert_eq!(classes(&refused), [Class::Policy; 2]);
    assert!(refused.rejected.iter().all(|r| r.reason.contains("baseline")), "{:?}", refused.rejected);
    assert_eq!(lab.stored("main").len(), 1);
    // The author of a new document may change it in the same request.
    let (mut new, new_first) = create(&lab.alice);
    let mine = [new_first, change(&mut new, &lab.alice), change(&mut doc, &lab.alice)];
    assert!(lab.put(&lab.alice, "main", &mine).rejected.is_empty());
    // Someone else's document does not become one's own by claiming it.
    let claim = altered(&change(&mut bobs, &lab.bob), &lab.bob, "claim", |m| {
        (m.entry_type, m.doc_id) = ("doc_create".into(), doc.id.clone());
    });
    let ack = lab.put(&lab.bob, "main", &[claim, change(&mut doc, &lab.bob)]);
    assert_eq!(classes(&ack), [Class::Policy; 2]);
}

fn denied<X>(r: Result<X, Refused>, why: &str) {
    assert!(matches!(&r, Err(Refused::Denied(m)) if m.contains(why)), "{:?}", r.err());
}

// ts: ServerWitnessStamping › rejects a push for a non-allowed database with ACCESS_DENIED
// ts: ServerWitnessStamping › rejects a read route for a non-allowed database
// ts: ServerWitnessStamping › allows sync for a listed database
// ts: ServerWitnessStamping › bypasses the gate for the tenant admin token
// ts: ServerAccessControlHttp › denyDocRead with a doc_read allow rule: others can neither pull nor push the database
// ts: ServerAccessControlHttp › directory-restricted: only listed databases sync, the directory always does
#[test]
fn closed_databases() {
    let lab = Lab::new();
    let c = &lab.client;
    c.set_policy(admin(), None, &[("databaseCreationPolicy", json!("directory-restricted")), ("allowedDbIds", json!(["main", "secret"]))])
        .unwrap();
    c.set_policy(admin(), Some("secret"), &[("denyDocRead", json!(true))]).unwrap();
    c.set_rule(admin(), &Rule { id: "reads", op: "doc_read", db: "secret", users: &[ALICE], ..Default::default() }).unwrap();
    lab.sync_directory();
    let (alice, bob) = (token(&lab.alice.signing_public_pem), token(&lab.bob.signing_public_pem));
    let put = |t: &Token, who, db| lab.put_at(&t.device_signing_key, db, &[create(who).1], T_A);
    denied(put(&bob, &lab.bob, "scratch"), "allowed database list");
    denied(lab.host.enter(&bob, "scratch", Kind::Docs), "allowed database list");
    denied(put(&bob, &lab.bob, "secret"), "read access");
    denied(lab.host.enter(&bob, "secret", Kind::Docs), "read access");
    assert!(put(&alice, &lab.alice, "secret").unwrap().rejected.is_empty());
    assert!(put(&bob, &lab.bob, "main").unwrap().rejected.is_empty());
    assert!(lab.host.enter(&bob, "directory", Kind::Docs).is_ok());
    assert!(put(&token(admin_pem()), admin(), "scratch").unwrap().rejected.is_empty());
    assert!(matches!(lab.host.enter(&bob, "../x", Kind::Docs), Err(Refused::Invalid(_))));
    // Not supported yet, so closed for all but administrators.
    denied(lab.host.enter(&alice, "mmail_abc", Kind::Docs), "without a matching grant");
    denied(lab.host.enter(&alice, "joinrequests", Kind::Docs), "admins only");
}

// ts: ServerAccessControlHttp › a key pulled from a user: the server withholds its entries and refuses re-uploads
#[test]
fn a_key_taken_away() {
    let lab = Lab::new();
    lab.put(&lab.alice, "main", &[create(&lab.alice).1]);
    let hash = lab.client.grants(BOB).unwrap()[0].1["username_hash"].clone();
    write_as_admin(
        &lab.client,
        "acl_keydistribution_1",
        &[
            ("form", json!("accesscontrol")),
            ("type", json!("keydistribution")),
            ("keyId", json!(DEFAULT_KEY)),
            ("pullfrom_users_hashes", json!([hash])),
        ],
    );
    lab.sync_directory();
    let (alice, bob) = (token(&lab.alice.signing_public_pem), token(&lab.bob.signing_public_pem));
    assert_eq!((lab.seen_by(&alice, "main").len(), lab.seen_by(&bob, "main").len()), (1, 0));
    assert!(!lab.seen_by(&bob, "directory").is_empty());
    assert_refused(lab.put(&lab.bob, "main", &[create(&lab.bob).1]), Class::RevokedKey, "revoked decryptionKeyId");
}

// ts: ServerAccessControlHttp › remote wipe: the targeted device gets no data and may not push
// ts: RemoteWipe › serves a wipe-targeted device ONLY the grant directive from the directory store
// ts: RemoteWipe › serves a wipe-targeted device NOTHING from a data store
// ts: RemoteWipe › denies pushes from a wipe-targeted device
// ts: RemoteWipe › does not restrict a normal (non-wipe) token
#[test]
fn a_device_to_be_erased() {
    let lab = Lab::new();
    lab.put(&lab.alice, "main", &[create(&lab.alice).1]);
    lab.client.request_wipe(admin(), BOB, &[&lab.bob.signing_public_pem]).unwrap();
    lab.sync_directory();
    let bob = Token { wipe: true, ..token(&lab.bob.signing_public_pem) };
    assert!(lab.seen_by(&bob, "main").is_empty());
    let grant = &lab.client.grants(BOB).unwrap()[0].0;
    let seen = lab.seen_by(&bob, "directory");
    assert!(!seen.is_empty() && seen.iter().all(|e| e.meta.doc_id == *grant));
    denied(lab.host.put(&bob, "main", Kind::Docs, vec![create(&lab.bob).1], T_A), "remote wipe");
    let alice = token(&lab.alice.signing_public_pem);
    assert!(lab.seen_by(&alice, "directory").len() > seen.len() && lab.seen_by(&alice, "main").len() == 1);
}

// ts: UserDirectoryInvariant › rejects a forged change from the server even if the client check is skipped
// ts: PersonalUserdirectoryDocuments › passes server ingest even though the server cannot decrypt it
#[test]
fn user_directory() {
    let lab = Lab::new();
    let hash = |u: &str| lab.client.grants(u).unwrap()[0].1["username_hash"].clone();
    let ring = bag().ring(T);
    let doc =
        |id: &str, who: &Identity, of: &str| Document::create_as(id, PUBLIC_INFOS_KEY, &ring, who, &[("username_hash", hash(of))]).unwrap();
    let put = |who: &Identity, e: &[Entry]| lab.put(who, "userdirectory", e);
    let (mut key, first) = doc("userkey_1", &lab.alice, ALICE);
    let by_alice = key.change(&ring, &lab.alice, &[("x", json!(1))]).unwrap();
    assert!(classes(&put(&lab.alice, &[first.clone(), by_alice])).is_empty());
    let by_bob = key.change(&ring, &lab.bob, &[("username_hash", hash(BOB))]).unwrap();
    assert_refused(put(&lab.bob, std::slice::from_ref(&by_bob)), Class::Policy, "only the owning person can change");
    // Not even with a claim about who made the document.
    let claim = altered(&doc("userkey_2", &lab.bob, BOB).1, &lab.bob, "claim", |m| m.doc_id = "userkey_1".into());
    assert_eq!(classes(&put(&lab.bob, &[by_bob, claim]))[0], Class::Policy);
    assert_refused(put(&lab.bob, &[doc("userkey_3", &lab.bob, ALICE).1]), Class::Policy, "matching username_hash");
    let delete = |who: &Identity, id: &str| {
        altered(&first, who, id, |m| (m.entry_type, m.created_by_public_key) = ("doc_delete".into(), who.signing_public_pem.clone()))
    };
    assert_refused(put(&lab.alice, &[delete(&lab.alice, "d1")]), Class::Policy, "only the admin can delete");
    assert!(put(admin(), &[delete(admin(), "d2")]).rejected.is_empty());
    // Sealed ones belong to whoever created them.
    let (mut own, own_first) = doc("wks_1", &lab.alice, BOB);
    let foreign = own.change(&ring, &lab.bob, &[("x", json!(1))]).unwrap();
    assert_refused(put(&lab.bob, std::slice::from_ref(&foreign)), Class::Policy, "owner could not be resolved");
    assert_eq!(classes(&put(&lab.alice, &[own_first, foreign])), [Class::Policy]);
    // Also those the server cannot read.
    let (key_id, mut ring) = ("$sealed:wks_2", bag().ring(T));
    ring.add(key_id, vec![9; 32]);
    let (mut hidden, created) = Document::create_as("wks_2", key_id, &ring, &lab.alice, &[]).unwrap();
    let changed = hidden.change(&ring, &lab.alice, &[("tabs", json!({ "tab1": { "name": "First" } }))]).unwrap();
    let ack = put(&lab.alice, &[created.clone(), changed]);
    assert!(ack.rejected.is_empty() && ack.receipts.len() == 2);
    let forged = altered(&created, &lab.bob, "x", |m| {
        (m.entry_type, m.created_by_public_key) = ("doc_delete".into(), lab.bob.signing_public_pem.clone())
    });
    assert_refused(put(&lab.bob, &[forged]), Class::Policy, "only the owning person or the admin can delete");
}

// ts: DocHistoryPurgeServer › purges document history server-side and rejects re-pushes
// ts: DocHistoryPurgeServer › purges a document's attachment chunks but keeps content another document shares
#[test]
fn purged_documents() {
    let dir = std::env::temp_dir().join(format!("mdb-purge-{}", mindoodb_core::ids::uuid_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("purged-docs.json");
    let mut lab = Lab::new();
    lab.host = Host::new(stamped(&lab.client), Default::default(), witness(1), Purges::open(file.clone()).unwrap()).unwrap();
    let alice = token(&lab.alice.signing_public_pem);
    let chunk = |id: &str, doc: &Document, needs: &[&str]| {
        let e = create(&lab.alice).1;
        altered(&e, &lab.alice, id, |m| {
            (m.entry_type, m.doc_id) = ("attachment_chunk".into(), doc.id.clone());
            m.dependency_ids = needs.iter().map(|s| s.to_string()).collect();
        })
    };
    let ((gone, gone_first), (kept, kept_first)) = (create(&lab.alice), create(&lab.alice));
    // Another document took over one of two files.
    let kept_first = altered(&kept_first, &lab.alice, "kept", |m| {
        m.attachment_refs = serde_json::from_value(json!([{ "attachmentId": "a", "lastChunkId": "c2", "size": 2 }])).unwrap()
    });
    lab.put(&lab.alice, "main", &[gone_first.clone(), kept_first.clone()]);
    let files = vec![chunk("c1", &gone, &[]), chunk("c2", &gone, &["c1"]), chunk("alone", &gone, &[]), chunk("k1", &kept, &[])];
    assert!(lab.host.put(&alice, "main", Kind::Attachments, files, T_A).unwrap().rejected.is_empty());
    let ids = |kind| all(&lab.host.tenant, "main", kind).into_iter().map(|e| e.meta.id).collect::<Vec<_>>();
    let purge = |id: &str, doc: &Document| {
        lab.client.request_purge(admin(), &mindoodb_core::purge::PurgeRequest::new(id, "main", &[&doc.id])).unwrap();
        lab.sync_directory();
    };
    purge("req-1", &gone);
    assert_eq!((ids(Kind::Docs), ids(Kind::Attachments)), (vec!["kept".to_string()], ["c1", "c2", "k1"].map(String::from).to_vec()));
    assert_refused(lab.put(&lab.alice, "main", std::slice::from_ref(&gone_first)), Class::Purged, "purged document");
    purge("req-2", &kept);
    assert!(ids(Kind::Docs).is_empty() && ids(Kind::Attachments).is_empty());
    // Still known after a restart, and in the Node server's format.
    let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!((&saved["version"], saved["processedRequestDocIds"].as_array().unwrap().len()), (&json!(1), 2));
    let restarted = Host::new(stamped(&lab.client), Default::default(), witness(1), Purges::open(file).unwrap()).unwrap();
    assert_eq!(classes(&restarted.put(&alice, "main", Kind::Docs, vec![gone_first], T_A).unwrap()), [Class::Purged]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Not in TypeScript: `MINDOODB_TENANT_MAX_MB`.
#[test]
fn a_full_tenant() {
    let mut lab = Lab::new();
    let alice = lab.alice.signing_public_pem.clone();
    let big = |title: char| {
        let text = mindoodb_core::crypto::b64(&mindoodb_core::crypto::random::<20_000>());
        Document::create(&bag().ring(T), &lab.alice, &[("title", json!(format!("{title}{text}")))]).unwrap()
    };
    let (gone, first) = big('a');
    let (_, second) = big('b');
    let why = |r: Result<Ack, Refused>| match r {
        Err(Refused::Denied(why)) => why,
        other => panic!("{other:?}"),
    };
    let size = first.data.len() as u64;
    let before: u64 = {
        let store = lab.host.tenant.store("directory", Kind::Docs).unwrap();
        let sizes = store.lock().unwrap().sizes().unwrap();
        sizes.contents + sizes.descriptions
    };
    // One of them fits, with its description and what the directory needs for a purge.
    lab.host.max_bytes = Some(before + size + size / 2);
    let put = |db: &str, e: &Entry| lab.put_at(&alice, db, std::slice::from_ref(e), now_ms());
    assert!(put("main", &first).unwrap().rejected.is_empty());
    for db in ["main", "other", "main"] {
        assert!(why(put(db, &second)).contains("full"));
    }
    assert!(lab.stored("other").is_empty() && lab.stored("main").len() == 1);
    // What is there already needs no room.
    assert_eq!(put("main", &first).unwrap().receipts.len(), 1);

    // People come and go, and a purge makes room, which others can use up again.
    lab.client.register_user(admin(), &PrivateUserId::create("CN=new/O=testtenant", PW).unwrap().to_public(), None).unwrap();
    lab.sync_directory();
    assert!(why(put("main", &second)).contains("full"));
    lab.client.request_purge(admin(), &mindoodb_core::purge::PurgeRequest::new("req", "main", &[&gone.id])).unwrap();
    lab.sync_directory();
    assert!(put("main", &second).unwrap().rejected.is_empty());
    assert_eq!(lab.stored("main").len(), 1);
    assert!(why(put("main", &big('c').1)).contains("full"));
}

// ts: PurgedDocRegistry › tracks processed requests and purged docs, and persists across reloads
// ts: PurgedDocRegistry › starts empty when the file is absent or corrupt
#[test]
fn the_list_of_erased_documents() {
    let dir = Dir::new("purged");
    std::fs::create_dir_all(&dir.0).unwrap();
    let file = dir.0.join("purged-docs.json");
    let mut p = Purges::open(file.clone()).unwrap();
    assert!(!p.is_done("req1") && p.all().is_empty());
    p.add("main", &["doc-1".into(), "doc-2".into()]).unwrap();
    p.add("other", &["doc-3".into()]).unwrap();
    p.finish("req1".into()).unwrap();
    for p in [p, Purges::open(file.clone()).unwrap()] {
        assert!(p.is_done("req1") && p.has("main", "doc-1") && p.has("other", "doc-3") && !p.has("main", "doc-3"));
        assert_eq!(p.all().len(), 3);
    }
    std::fs::write(&file, "{ not valid json").unwrap();
    let p = Purges::open(file.clone()).unwrap();
    assert!(!p.is_done("req1") && p.all().is_empty());
    // The damaged file stays for whoever wants to look.
    assert!(dir.0.join("purged-docs.json.damaged").is_file());
}

/// Not in TypeScript: a server that lost its list makes it again from the directory
/// before it takes anything.
#[test]
fn a_damaged_list_brings_nothing_back() {
    let dir = Dir::new("purged");
    std::fs::create_dir_all(&dir.0).unwrap();
    let file = dir.0.join("purged-docs.json");
    std::fs::write(&file, "{").unwrap();
    let lab = Lab::new();
    let (doc, first) = create(&lab.alice);
    lab.client.request_purge(admin(), &mindoodb_core::purge::PurgeRequest::new("req", "main", &[&doc.id])).unwrap();
    let host = Host::new(stamped(&lab.client), Default::default(), witness(1), Purges::open(file).unwrap()).unwrap();
    let alice = token(&lab.alice.signing_public_pem);
    assert_eq!(classes(&host.put(&alice, "main", Kind::Docs, vec![first], T_A).unwrap()), [Class::Purged]);
}

/// A change that Automerge does not refuse but fails on. A member can write one, and in the
/// user directory the server reads them.
#[test]
fn content_that_breaks_automerge() {
    let lab = Lab::new();
    let broken = mindoodb_core::crypto::unb64("hW9Kg2jgikUBHQAQO2aXtC1a/L5yGN/wn5iA9DY5rr4BAQAAAAoB").unwrap();
    let mut e = create(&lab.bob).1;
    e.data = lab.client.encrypt(&broken, PUBLIC_INFOS_KEY).unwrap();
    let hash = mindoodb_core::crypto::sha256_hex(&e.data);
    let e = altered(&e, &lab.bob, "someone_d_0_00", |m| {
        (m.doc_id, m.decryption_key_id, m.content_hash) = ("someone".into(), PUBLIC_INFOS_KEY.into(), hash.clone());
    });
    // A web server goes on after a panic in one request.
    let ack = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| lab.put(&lab.bob, "userdirectory", &[e])));
    assert!(lab.put(&lab.alice, "main", &[create(&lab.alice).1]).rejected.is_empty());
    assert_eq!(classes(&ack.expect("must not panic")), [Class::Policy]);
}
