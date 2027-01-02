//! Guest tickets: what the server counts, and guests on a real server. Ported from
//! GuestTickets and GuestTicketsHttp.
use mdb_server::guests::{Book, Desk, NoEntry};
use mindoodb_core::crypto::{b64url, unlock_key};
use mindoodb_core::db::NewDoc;
use mindoodb_core::files::NewFile;
use mindoodb_core::guest::*;
use mindoodb_core::guests::*;
use mindoodb_core::keys::PUBLIC_INFOS_KEY;
use mindoodb_core::lock::Mutex;
use mindoodb_core::pin::{Cost, PinHash};
use mindoodb_core::rights::Rule;
use mindoodb_core::sealed::{DepositKey, Reader};
use mindoodb_core::tenant::Kind;
use mindoodb_core::transfer::Peer;
use mindoodb_core::{now_ms, HttpClient, Tenant};
use serde_json::{json, Map, Value};
use std::cell::RefCell;
use std::collections::HashSet;

#[path = "../../core/tests/common/mod.rs"]
mod common;
#[path = "../../core/tests/common/crew.rs"]
mod crew;
#[path = "common/net.rs"]
mod net;
use common::*;
use net::*;

const PIN: &str = "4711 abc";
const SMALL: Cost = Cost { memory_kib: 1024, iterations: 1, parallelism: 1 };
const HOUR: i64 = 60 * 60_000;
const DAY: i64 = 24 * HOUR;
const FOLDERS: &str = "gfolders_events";

fn has<T>(r: anyhow::Result<T>, part: &str) {
    let text = why(r);
    assert!(text.contains(part), "{part}: {text}");
}

// ---- what the server counts

const KEY: &str = "-----BEGIN PUBLIC KEY-----\nguest\n-----END PUBLIC KEY-----";
const ID: &str = "abcdefghij0123456789";

struct Stub(Mutex<TicketInfo>);
impl Stub {
    fn new(pin: PinHash) -> Self {
        let v = json!({ "form": "guestticket", "ticketId": ID, "mode": "read", "publicKey": KEY, "dbId": "mshare_g", "docId": "msg_1",
            "maxUses": 2, "expiresAt": now_ms() + 60_000, "pin": pin, "displayName": "Jane" });
        let ticket = Ticket::read(&v).unwrap();
        Self(Mutex::new(TicketInfo { doc: format!("ptkt_{ID}"), ticket, by: "owner".into(), at: 0, deleted: false }))
    }
    fn set_pin(&self, pin: &str) {
        self.0.lock().unwrap().ticket.pin = Some(PinHash::of(pin, SMALL).unwrap());
    }
}
impl Book for Stub {
    fn check(&self, key: &str) -> anyhow::Result<TicketCheck> {
        if key != KEY {
            return Ok(TicketCheck { ticket: None, limits: Err("unknown guest ticket".into()) });
        }
        let t = self.0.lock().unwrap().clone();
        let n = |n: Option<i64>| n.unwrap_or(1) as u64;
        let limits = Limits { docs: n(t.ticket.max_docs), uses: n(t.ticket.max_uses), bytes: 100 };
        Ok(TicketCheck { ticket: Some(t), limits: Ok(limits) })
    }
    fn ticket(&self, _: &str) -> anyhow::Result<Option<TicketInfo>> {
        Ok(Some(self.0.lock().unwrap().clone()))
    }
    fn owns(&self, _: &str, key: &str) -> anyhow::Result<bool> {
        Ok(key == "owner")
    }
}

// ts: GuestTickets › wrong PINs count in total and lock; a new PIN hash starts over
#[test]
fn locks() {
    let dir = Dir::new("desk");
    std::fs::create_dir_all(&dir.0).unwrap();
    let (book, file) = (Stub::new(PinHash::of("2468", SMALL).unwrap()), dir.0.join("guest-tickets.json"));
    let desk = Desk::open(file.clone());
    let try_pin = |d: &Desk, pin: &str| d.sign_in(&book, KEY, pin, None);
    let refused = |d: &Desk, pin: &str| -> NoEntry { try_pin(d, pin).unwrap_err() };
    for i in 1..MAX_WRONG_PINS {
        assert_eq!(refused(&desk, "0000").attempts_left, Some(MAX_WRONG_PINS - i));
    }
    // The right one in between does not reset the count.
    assert_eq!(try_pin(&desk, "2468").unwrap().ticket_id, ID);
    let last = refused(&desk, "0000");
    assert_eq!((last.locked, last.attempts_left), (true, Some(0)));
    assert!(refused(&desk, "2468").locked);
    assert!(desk.check(&book, KEY).unwrap().unwrap().is_err());
    assert!(!desk.is_active(&book, ID, KEY));

    let restarted = Desk::open(file);
    assert!(refused(&restarted, "2468").locked);
    let status = |who| restarted.status(&book, who, &[ID.into()]).unwrap();
    let s = &status("owner")[0];
    assert_eq!((s.locked, s.failed_pin_attempts, s.uses), (true, 5, 1));
    assert_eq!(status("someone else"), []);

    book.set_pin("1357");
    assert_eq!(try_pin(&restarted, "1357").unwrap().ticket_id, ID);
    // Two uses in all.
    assert!(refused(&restarted, "1357").reason.contains("spent"));
}

// ts: GuestTickets › deposit quotas over documents and bytes
#[test]
fn quotas() {
    let (desk, limits) = (Desk::default(), Limits { docs: 2, uses: 0, bytes: 100 });
    let count = |id, new, bytes| desk.count(id, new, bytes, &limits);
    assert_eq!(count("t1", true, 40), None);
    assert_eq!(count("t1", false, 40), None);
    assert!(count("t1", false, 40).unwrap().contains("100 bytes"));
    assert_eq!(count("t1", true, 10), None);
    assert!(count("t1", true, 1).unwrap().contains("2 document"));
    assert_eq!(count("t2", true, 100), None);
}

// ts: GuestTickets › parallel wrong PINs are counted one after the other: never more than five guesses
#[test]
fn parallel_guesses() {
    let (desk, book) = (Desk::default(), Stub::new(PinHash::of("2468", SMALL).unwrap()));
    let all: Vec<NoEntry> = std::thread::scope(|s| {
        let running: Vec<_> = (0..12).map(|_| s.spawn(|| desk.sign_in(&book, KEY, "0000", None).unwrap_err())).collect();
        running.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(all.iter().filter(|e| e.attempts_left.is_some()).count(), MAX_WRONG_PINS as usize);
    assert_eq!(all.iter().filter(|e| e.locked).count(), 12 - MAX_WRONG_PINS as usize + 1);
}

// ts: GuestTickets › the worker-thread verifier agrees with the inline one and keeps the event loop free
#[test]
fn slow_pins() {
    let slow = PinHash::of("Pin 2468", Cost { memory_kib: 8192, iterations: 2, parallelism: 1 }).unwrap();
    let (desk, book) = (Desk::default(), Stub::new(slow));
    std::thread::scope(|s| {
        let right = s.spawn(|| desk.sign_in(&book, KEY, "PIN 2468", None));
        let wrong = s.spawn(|| desk.sign_in(&book, KEY, "pin2469", None));
        // Meanwhile the rest goes on.
        assert!(desk.check(&book, KEY).unwrap().unwrap().is_ok());
        assert!(right.join().unwrap().is_ok());
        assert_eq!(wrong.join().unwrap().unwrap_err().attempts_left, Some(4));
    });
}

// ---- on a real server

struct Setup {
    net: Net,
    karsten: Member,
    jane: Member,
    /// Jane's mailbox and what she shares.
    mail: String,
    share: String,
    key: DepositKey,
    other_key: DepositKey,
}
/// A mailbox: a document whose readers can open what arrives, and a key for that.
fn mailbox(of: &Member, db: &str, readers: &[&str]) -> (String, DepositKey) {
    let readers = Some(readers.iter().map(|r| Reader::from(*r)).collect());
    let group = of.make(db, NewDoc { readers, values: values(json!({ "name": "Mailbox" })), ..Default::default() });
    let key = of.db(db).create_deposit_key(&group).unwrap();
    (group, key)
}
impl Setup {
    fn new(policy: Value) -> Self {
        let net = Net::new();
        let (karsten, jane) = (net.join("karsten"), net.join("jane"));
        net.policy(json!({ "disableAllAccessChecksAndPolicies": true }));
        net.policy(policy);
        net.tell(&[&karsten, &jane]);
        let (mail, share) = (format!("mmail_{}", jane.grant), format!("mshare_{}", jane.grant));
        let (group, key) = mailbox(&jane, &mail, &[]);
        let other_key = jane.db(&mail).create_deposit_key(&group).unwrap();
        assert_eq!(jane.push(&mail).rejected, []);
        Self { net, karsten, jane, mail, share, key, other_key }
    }
    fn plain() -> Self {
        Self::new(json!({ "guestTickets": "members" }))
    }
    fn deposit_ticket(&self) -> NewTicket<'_> {
        ticket(TicketMode::Deposit, &self.mail)
    }
    fn read_ticket<'a>(&'a self, doc: &'a str) -> NewTicket<'a> {
        NewTicket { doc_id: Some(doc), ..ticket(TicketMode::Read, &self.share) }
    }
    fn issue(&self, new: NewTicket) -> CreatedTicket {
        issue(&self.jane, new).unwrap()
    }
    fn at<'a>(&'a self, private_key: &'a str) -> At<'a> {
        At { server: &self.net.url, tenant: T, private_key }
    }
    fn sign_in(&self, private_key: &str, pin: &str) -> anyhow::Result<GuestSession> {
        GuestSession::sign_in(&self.at(private_key), pin, None)
    }
    fn enter(&self, t: &CreatedTicket) -> GuestSession {
        self.sign_in(t.private_key.as_ref().unwrap(), PIN).unwrap()
    }
    fn guest(&self) -> Guest {
        let id = self.net.device_id("CN=guest/O=outside".into());
        // Its own tenant, where it is known. What it writes there it sends elsewhere.
        let t = Tenant::open(T, admin_pem(), &id, PW, bag(), None).unwrap();
        t.register_user(admin(), &id.to_public(), None).unwrap();
        let key = unlock_key(&id.user_signing_key_pair.private_key, PW, "signing").unwrap();
        Guest { t, public_key: id.user_signing_key_pair.public_key, private_key: b64url(&key), sent: RefCell::default() }
    }
    fn status(&self, t: &Ticket) -> Value {
        self.jane.at(&self.mail).ticket_status(&[&t.ticket_id]).unwrap().remove(0)
    }
}
fn ticket(mode: TicketMode, db: &str) -> NewTicket<'_> {
    NewTicket { pin: Some(PIN), pin_cost: SMALL, ..NewTicket::new(mode, db, "Jane Doe", now_ms() + DAY) }
}
fn issue(by: &Member, new: NewTicket) -> anyhow::Result<CreatedTicket> {
    let t = by.t.create_ticket(&new)?;
    assert_eq!(by.push(UD).rejected, []);
    Ok(t)
}

/// Someone outside the tenant who makes sealed documents with a program of their own.
struct Guest {
    t: Tenant,
    public_key: String,
    private_key: String,
    sent: RefCell<HashSet<String>>,
}
/// Bytes of an attachment, and whether it is sealed for a second key.
#[derive(Default)]
struct Extra {
    bytes: usize,
    twice: bool,
}
impl Guest {
    /// Returns what the server refuses: document and reason.
    fn deposit(&self, s: &Setup, at: &HttpClient, key: &DepositKey, docs: &[(&str, Extra)]) -> anyhow::Result<Vec<(String, String)>> {
        let drafts = self.t.open_db("guestdrafts").unwrap();
        let reader = |k: &DepositKey| Reader::Key { pem: k.public_key.clone(), label: "mailbox".into() };
        for (id, extra) in docs {
            let mut readers = vec![reader(key)];
            readers.extend(extra.twice.then(|| reader(&s.other_key)));
            let data = vec![7; extra.bytes];
            let file = NewFile { name: "scan.pdf", mime_type: "application/pdf", data: &data };
            let new = NewDoc {
                id: Some(id),
                assume_unique_id: true,
                readers: Some(readers),
                without_me: true,
                values: values(json!({ "type": "message", "subject": hello(id) })),
                attachments: if extra.bytes > 0 { vec![file] } else { vec![] },
                ..Default::default()
            };
            drafts.create_doc(new).unwrap();
        }
        let mut refused = vec![];
        for kind in [Kind::Docs, Kind::Attachments] {
            let entries = {
                let store = self.t.store("guestdrafts", kind).unwrap();
                let store = store.lock().unwrap();
                let mut ids = store.all_ids().unwrap();
                ids.retain(|id| self.sent.borrow_mut().insert(id.clone()));
                store.get(&ids).unwrap()
            };
            if entries.is_empty() {
                continue;
            }
            let doc_of = |id: &str| entries.iter().find(|e| e.meta.id == id).unwrap().meta.doc_id.clone();
            let docs: Vec<(String, String)> = entries.iter().map(|e| (e.meta.id.clone(), doc_of(&e.meta.id))).collect();
            for r in at.clone().of(kind).put(entries)?.rejected {
                refused.push((docs.iter().find(|(id, _)| *id == r.id).unwrap().1.clone(), r.reason));
            }
        }
        Ok(refused)
    }
}
fn hello(id: &str) -> String {
    format!("hello from the guest ({id})")
}
fn doc_id(t: &Ticket, name: &str) -> String {
    format!("{}_{name}", deposit_prefix(&t.ticket_id))
}
fn plain() -> Extra {
    Extra::default()
}

// ts: GuestTicketsHttp › deposit: the guest delivers a sealed message, Jane reads it and sees who sent it
#[test]
fn deposits() {
    let s = Setup::plain();
    let guest = s.guest();
    let t = s.issue(NewTicket { max_docs: Some(2), public_key: Some(&guest.public_key), ..s.deposit_ticket() }).ticket;
    assert_eq!(t.doc_id_prefix, Some(deposit_prefix(&t.ticket_id)));
    let session = s.sign_in(&guest.private_key, PIN).unwrap();
    let id = doc_id(&t, "one");
    let sent = guest.deposit(&s, &session.at(&s.mail), &s.key, &[(&id, Extra { bytes: 2000, twice: false })]).unwrap();
    assert_eq!(sent, []);

    // Not even its own.
    assert!(denied(session.at(&s.mail).new_entries(&[])));
    assert!(denied(session.at(&s.mail).entries_of(&id, &[])));
    assert!(denied(session.at(UD).new_entries(&[])));
    assert!(denied(session.at("directory").new_entries(&[])));

    s.jane.pull_all(&s.mail);
    assert_eq!(s.jane.read(&s.mail, &id)["subject"], hello(&id));
    let entries = s.jane.db(&s.mail).store().doc_entries(&id).unwrap();
    let signer = s.jane.t.ticket_of(&entries[0].meta.created_by_public_key).unwrap().unwrap().ticket;
    assert_eq!((signer.ticket_id, signer.display_name.as_str()), (t.ticket_id.clone(), "Jane Doe"));
    let mine: Vec<String> = s.jane.t.tickets(None).unwrap().into_iter().map(|i| i.ticket.ticket_id).collect();
    assert_eq!(mine, std::slice::from_ref(&t.ticket_id));

    let status = s.status(&t);
    assert_eq!(
        (&status["docs"], &status["uses"], &status["locked"], &status["failedPinAttempts"]),
        (&json!(1), &json!(1), &json!(false), &json!(0))
    );
    assert!(status["bytes"].as_u64().unwrap() > 2000);
    // Karsten learns nothing about it.
    assert!(s.karsten.at(UD).ticket_status(&[&t.ticket_id]).unwrap().is_empty());
}

// ts: GuestTicketsHttp › wrong PIN, lock after five, a new PIN unlocks
#[test]
fn wrong_pins() {
    let s = Setup::plain();
    let issued = s.issue(s.deposit_ticket());
    let (t, key) = (&issued.ticket, issued.private_key.as_ref().unwrap());
    let wrong = |_| s.sign_in(key, "0000").err().unwrap().downcast::<GuestRefused>().unwrap();
    let all: Vec<GuestRefused> = (0..MAX_WRONG_PINS).map(wrong).collect();
    assert_eq!(all.iter().map(|e| e.attempts_left).collect::<Vec<_>>(), [Some(4), Some(3), Some(2), Some(1), Some(0)]);
    assert!(all[4].locked);
    has(s.sign_in(key, PIN), "locked");
    let status = s.status(t);
    assert_eq!((&status["locked"], &status["failedPinAttempts"], &status["uses"]), (&json!(true), &json!(5), &json!(0)));
    assert!(status["lockedAt"].as_i64().unwrap() > 0);

    // The lock belongs to the old PIN.
    s.jane.t.set_ticket_pin(&t.ticket_id, "neue pin 99", None, None, SMALL).unwrap();
    s.jane.push(UD);
    has(s.sign_in(key, PIN), "wrong PIN");
    assert!(s.sign_in(key, "NEUE PIN99").is_ok());
    let status = s.status(t);
    assert_eq!((&status["locked"], &status["failedPinAttempts"], &status["uses"]), (&json!(false), &json!(1), &json!(1)));
}

// ts: GuestTicketsHttp › a PIN is required and the signature comes first
#[test]
fn signature_first() {
    let s = Setup::plain();
    let guest = s.guest();
    let t = s.issue(NewTicket { public_key: Some(&guest.public_key), ..s.deposit_ticket() }).ticket;
    has(s.sign_in(&guest.private_key, ""), "PIN is required");
    // Whoever knows only the public key cannot use up the attempts.
    let post = |path: &str, body: Value| {
        let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
        let url = format!("{}/{T}/auth/{path}", s.net.url);
        let mut res = agent.post(&url).header("content-type", "application/json").send(body.to_string()).unwrap();
        (res.status().as_u16(), serde_json::from_str::<Value>(&res.body_mut().read_to_string().unwrap()).unwrap())
    };
    let (_, v) = post("challenge", json!({ "signingPublicKey": guest.public_key }));
    // With a name that nobody has it is about devices of the tenant only, as the guide says for services beside the server.
    let (status, _) = post("challenge", json!({ "username": "nobody has this name", "signingPublicKey": guest.public_key }));
    assert_eq!(status, 404);
    let forged = json!({ "challenge": v["challenge"], "signature": mindoodb_core::crypto::b64(&[0; 64]), "pin": "0000" });
    assert_eq!(post("authenticate", forged).0, 401);
    assert_eq!(s.status(&t)["failedPinAttempts"], 0);
}

// ts: GuestTicketsHttp › expiry and revocation end the ticket, also for a session already signed in
#[test]
fn end_of_a_ticket() {
    let s = Setup::plain();
    let over = "Invalid or expired token";
    let guest = s.guest();
    let new = NewTicket { public_key: Some(&guest.public_key), expires_at: now_ms() + 6000, ..s.deposit_ticket() };
    let t = s.issue(new).ticket;
    let session = s.sign_in(&guest.private_key, PIN).unwrap();
    let left = (t.expires_at - now_ms()).max(0) as u64;
    std::thread::sleep(std::time::Duration::from_millis(left + 100));
    has(s.sign_in(&guest.private_key, PIN), "expired");
    has(guest.deposit(&s, &session.at(&s.mail), &s.key, &[(&doc_id(&t, "late"), plain())]), over);

    let guest = s.guest();
    let t = s.issue(NewTicket { public_key: Some(&guest.public_key), max_docs: Some(5), ..s.deposit_ticket() }).ticket;
    let session = s.sign_in(&guest.private_key, PIN).unwrap();
    let at = session.at(&s.mail);
    assert_eq!(guest.deposit(&s, &at, &s.key, &[(&doc_id(&t, "a"), plain())]).unwrap(), []);
    s.jane.t.revoke_ticket(&t.ticket_id).unwrap();
    s.jane.push(UD);
    has(guest.deposit(&s, &at, &s.key, &[(&doc_id(&t, "b"), plain())]), over);
    has(s.sign_in(&guest.private_key, PIN), "revoked");
    // What was delivered before stays readable.
    s.jane.pull(&s.mail).unwrap();
    assert!(s.jane.ids(&s.mail).contains(&doc_id(&t, "a")));
    assert_eq!(s.jane.read(&s.mail, &doc_id(&t, "a"))["subject"], hello(&doc_id(&t, "a")));
}

// ts: GuestTicketsHttp › quotas, prefix and wraps: what a deposit ticket may not push
#[test]
fn refused_deposits() {
    let s = Setup::plain();
    let guest = s.guest();
    let new = NewTicket { public_key: Some(&guest.public_key), max_docs: Some(2), max_bytes: Some(20_000), ..s.deposit_ticket() };
    let t = s.issue(new).ticket;
    let at = s.sign_in(&guest.private_key, PIN).unwrap().at(&s.mail);
    let event = format!("event_{}", t.ticket_id);
    let twice = Extra { bytes: 0, twice: true };
    let two = doc_id(&t, "two");
    let refused = guest.deposit(&s, &at, &s.key, &[("memo_not_mine", plain()), (&event, plain()), (&two, twice)]).unwrap();
    let reason = |doc: &str| refused.iter().find(|(d, _)| d == doc).unwrap().1.as_str();
    assert!(reason("memo_not_mine").contains("must start with"));
    assert!(reason(&event).contains("must start with"));
    assert!(reason(&two).contains("1 to 1 recipient wraps (has 2)"));

    let big = guest.deposit(&s, &at, &s.key, &[(&doc_id(&t, "big"), Extra { bytes: 50_000, twice: false })]).unwrap();
    assert!(big.iter().any(|(_, r)| r.contains("allows 20000 bytes")), "{big:?}");
    // The big one counts as the first.
    let docs = guest.deposit(&s, &at, &s.key, &[(&doc_id(&t, "a"), plain()), (&doc_id(&t, "b"), plain())]).unwrap();
    assert!(docs.len() == 1 && docs[0].1.contains("allows 2 document"), "{docs:?}");
}

// ts: GuestTicketsHttp › read: exactly one document, only maxUses sign-ins, nothing else
#[test]
fn reads_one_document() {
    let s = Setup::plain();
    let make =
        |body: &str| s.jane.make(&s.share, NewDoc { values: values(json!({ "form": "share", "body": body })), ..Default::default() });
    let (shared, other) = (make("for the guest"), make("not for the guest"));
    s.jane.send(&s.share);
    let t = s.issue(NewTicket { max_uses: Some(2), ..s.read_ticket(&shared) });
    let session = s.enter(&t);
    let at = session.at(&s.share);
    let mine = at.entries_of(&shared, &[]).unwrap();
    assert!(!mine.is_empty());
    assert!(at.entries_of(&other, &[]).unwrap().is_empty());
    assert!(at.new_entries(&[]).unwrap().iter().all(|m| m.doc_id == shared));
    let entries = at.get(&mine).unwrap();
    assert!(entries.len() == mine.len() && entries.iter().all(|e| e.meta.doc_id == shared && !e.data.is_empty()));
    let others: Vec<_> = s.jane.db(&s.share).store().doc_entries(&other).unwrap().into_iter().map(|e| e.meta).collect();
    let ids: Vec<&str> = others.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(at.sync("getEntries", json!({ "ids": ids })).unwrap()["entries"], json!([]));
    assert!(denied(at.sync("getAllIds", json!({}))));
    assert!(denied(at.bloom()));
    // The answer to a push names each entry.
    let pushed = at.put(entries);
    assert!(pushed.as_ref().map_or(true, |ack| ack.rejected.len() == mine.len()), "{pushed:?}");
    assert!(denied(session.at(&s.mail).new_entries(&[])));

    s.enter(&t);
    has(s.sign_in(t.private_key.as_ref().unwrap(), PIN), "uses of the guest ticket are spent");
}

// ts: GuestTicketsHttp › a ticket someone else writes for Jane's mailbox counts for nothing
#[test]
fn forged_ticket() {
    let s = Setup::plain();
    let guest = s.guest();
    let new = NewTicket { public_key: Some(&guest.public_key), ..s.deposit_ticket() };
    has(issue(&s.karsten, new), "not a database of the current user");
    let id = "forgedticket0000000a";
    let v = json!({ "form": "guestticket", "ticketId": id, "mode": "deposit", "publicKey": guest.public_key, "dbId": s.mail,
        "docIdPrefix": deposit_prefix(id), "maxDocs": 1, "expiresAt": now_ms() + HOUR, "pin": PinHash::of(PIN, SMALL).unwrap(),
        "displayName": "Jane Doe", "revoked": false, "createdAt": now_ms() });
    let doc = format!("ptkt_{id}");
    s.karsten.make(
        UD,
        NewDoc { id: Some(&doc), assume_unique_id: true, key_id: Some(PUBLIC_INFOS_KEY), values: values(v), ..Default::default() },
    );
    s.karsten.push(UD);
    assert!(s.karsten.t.ticket(id).unwrap().is_none());
    let text = why(s.sign_in(&guest.private_key, PIN));
    assert!(text.contains("No active access grant") || text.contains("not found"), "{text}");
}

// ts: GuestTicketsHttp › policy "off" (the default) refuses guest tickets
#[test]
fn switched_off() {
    let s = Setup::plain();
    let t = s.issue(NewTicket { max_uses: None, ..s.deposit_ticket() });
    s.enter(&t);
    s.net.policy(json!({ "guestTickets": "off" }));
    s.net.push_directory();
    has(s.sign_in(t.private_key.as_ref().unwrap(), PIN), "switched off");
    s.jane.pull("directory").unwrap();
    has(issue(&s.jane, s.deposit_ticket()), "switched off");
}

// ts: GuestTicketsHttp › policy limits: lifetime and size
#[test]
fn limits() {
    let s = Setup::new(json!({ "guestTickets": "members", "guestTicketLimits": { "maxLifetimeMs": HOUR, "maxBytes": 1000 } }));
    let short = || NewTicket { expires_at: now_ms() + HOUR / 2, ..s.deposit_ticket() };
    has(issue(&s.jane, NewTicket { expires_at: now_ms() + 2 * HOUR, ..s.deposit_ticket() }), "at most");
    has(issue(&s.jane, NewTicket { max_bytes: Some(5000), ..short() }), "at most 1000 bytes");
    assert_eq!(s.issue(NewTicket { max_bytes: Some(1000), ..short() }).ticket.max_bytes, Some(1000));
}

// ts: GuestTicketsHttp › "rules" with access control on: only owners a rule names; Jane still reads the delivery
#[test]
fn with_rules() {
    let s = Setup::new(json!({ "guestTickets": "rules", "disableAllAccessChecksAndPolicies": false }));
    let guest = s.guest();
    let t = s.issue(NewTicket { public_key: Some(&guest.public_key), ..s.deposit_ticket() }).ticket;
    has(s.sign_in(&guest.private_key, PIN), "no rule lets this member issue guest tickets");
    let jane = [s.jane.name.as_str()];
    let rule = Rule { id: "staff_guest_tickets", op: "doc_deposit", db: "mmail_*", users: &jane, ..Default::default() };
    s.net.host.set_rule(admin(), &rule).unwrap();
    s.net.push_directory();
    let at = s.sign_in(&guest.private_key, PIN).unwrap().at(&s.mail);
    let id = doc_id(&t, "acl");
    assert_eq!(guest.deposit(&s, &at, &s.key, &[(&id, plain())]).unwrap(), []);
    s.jane.pull("directory").unwrap();
    s.jane.pull(&s.mail).unwrap();
    assert_eq!(s.jane.read(&s.mail, &id)["subject"], hello(&id));
}

fn document<'a>(kind: &'a str, fields: Value, files: Vec<NewFile<'a>>) -> Deposit<'a> {
    let fields: Map<String, Value> = values(fields);
    Deposit { content: DepositContent::Document { kind, fields }, files }
}
fn file_names(v: &Value) -> Vec<&str> {
    v["attachments"].as_array().unwrap().iter().map(|a| a["fileName"].as_str().unwrap()).collect()
}

// ts: GuestTicketsHttp › mindoodb/guest: a guest builds and deposits a message, Jane reads it as a delivery
#[test]
fn leaves_a_message() {
    let s = Setup::plain();
    let t = s.issue(NewTicket { max_docs: Some(2), ..s.deposit_ticket() });
    let session = s.enter(&t);
    assert_eq!(session.ticket_id(), t.ticket.ticket_id);
    let pdf: Vec<u8> = (0..300 * 1024).map(|i| (i % 251) as u8).collect(); // two chunks
    let message = GuestMessage {
        from_name: "Max Muster",
        from_email: "max@example.org",
        subject: "Unterlagen Steuererklärung",
        text: "Anbei die Belege.\nGruß Max",
        ticket_display_name: Some("Jane Doe"),
        ..Default::default()
    };
    let files = vec![
        NewFile { name: "belege.pdf", mime_type: "application/pdf", data: &pdf },
        NewFile { name: "note.txt", mime_type: "text/plain", data: b"hi" },
    ];
    let sent = session.deposit(&s.mail, &s.key.public_key, &Deposit { content: DepositContent::Message(message), files }).unwrap();
    assert_eq!(sent.rejected, []);
    assert!(sent.doc_id.starts_with(&deposit_prefix(&t.ticket.ticket_id)));

    s.jane.pull_all(&s.mail);
    let v = s.jane.read(&s.mail, &sent.doc_id);
    assert_eq!((&v["subject"], &v["type"], &v["fromEmail"]), (&json!(message.subject), &json!("message"), &json!("max@example.org")));
    assert!(v["textBody"].as_str().unwrap().contains("Anbei die Belege."));
    assert_eq!((&v["delivery"]["by"], &v["delivery"]["ticketId"]), (&json!(DELIVERED_BY), &json!(t.ticket.ticket_id)));
    assert_eq!(v["localOnly"], true);
    assert_eq!(file_names(&v), ["belege.pdf", "note.txt"]);
    let db = s.jane.db(&s.mail);
    let doc = db.get(&sent.doc_id).unwrap();
    let files = doc.attachments().unwrap();
    assert_eq!(files.iter().map(|f| f.file_name.as_str()).collect::<Vec<_>>(), ["belege.pdf", "note.txt"]);
    assert!(db.read_attachment(&doc, &files[0].attachment_id).unwrap() == pdf);
    assert_eq!(db.read_attachment(&doc, &files[1].attachment_id).unwrap(), b"hi");
    let by = db.store().doc_entries(&sent.doc_id).unwrap()[0].meta.created_by_public_key.clone();
    assert_eq!(s.jane.t.ticket_of(&by).unwrap().unwrap().ticket.ticket_id, t.ticket.ticket_id);
}

// ts: GuestTicketsHttp › mindoodb/guest: a guest reads the shared document with the content key from the link
#[test]
fn reads_with_the_links_key() {
    let s = Setup::plain();
    let (key_id, content_key) = s.jane.t.create_guest_share_key().unwrap();
    let v = values(json!({ "form": "share", "subject": "Ihr Befund", "textBody": "Alles in Ordnung." }));
    let file = NewFile { name: "befund.pdf", mime_type: "application/pdf", data: b"PDF bytes" };
    let shared = s.jane.make(&s.share, NewDoc { key_id: Some(&key_id), values: v, attachments: vec![file], ..Default::default() });
    {
        let db = s.jane.db(&s.share);
        let text = "Alles in Ordnung, Kontrolle in einem Jahr.";
        db.change(&mut db.get(&shared).unwrap(), &[("textBody", json!(text))]).unwrap();
    }
    s.jane.send(&s.share);
    let t = s.issue(s.read_ticket(&shared));
    let session = s.enter(&t);
    let doc = session.read(&s.share, &shared, &content_key).unwrap();
    assert_eq!(doc.values["subject"], "Ihr Befund");
    assert_eq!(doc.values["textBody"], "Alles in Ordnung, Kontrolle in einem Jahr.");
    let files: Vec<(&str, &[u8])> = doc.files.iter().map(|(f, data)| (f.file_name.as_str(), data.as_slice())).collect();
    assert_eq!(files, [("befund.pdf", &b"PDF bytes"[..])]);
    assert!(session.read(&s.share, &shared, &b64url(&[0; 32])).is_err());
}

// ts: GuestTicketsHttp › a read ticket and its reply ticket pushed together both sign in, in any order
#[test]
fn two_tickets_at_once() {
    let s = Setup::plain();
    let shared = s.jane.make(&s.share, NewDoc { values: values(json!({ "subject": "Ihr Befund" })), ..Default::default() });
    s.jane.push(&s.share);
    let read = s.jane.t.create_ticket(&NewTicket { max_uses: Some(25), ..s.read_ticket(&shared) }).unwrap();
    let reply = s.jane.t.create_ticket(&NewTicket { max_docs: Some(10), ..s.deposit_ticket() }).unwrap();
    s.jane.push(UD);
    for t in [read, reply] {
        assert_eq!(s.enter(&t).ticket_id(), t.ticket.ticket_id);
    }
}

// ts: GuestTicketsHttp › shared ticket database (gfolders_): any member who reads it issues tickets; hand-ins and the speaker's folder
#[test]
fn shared_folders() {
    let s = Setup::plain();
    let (team, key) = mailbox(&s.jane, FOLDERS, &[&s.karsten.name]);
    let (key_id, content_key) = s.jane.t.create_guest_share_key().unwrap();
    let v = values(json!({ "form": "speakerfolder", "name": "Dr. Lena Hoffmann" }));
    let folder = NewDoc { id: Some("gfolder_lena"), assume_unique_id: true, key_id: Some(&key_id), values: v, ..Default::default() };
    let folder = s.jane.make(FOLDERS, folder);
    s.jane.send(FOLDERS);

    // Karsten owns nothing here, but he reads the database.
    let guest = s.guest();
    s.karsten.pull(UD).unwrap();
    let new = NewTicket { max_docs: Some(5), public_key: Some(&guest.public_key), ..ticket(TicketMode::Deposit, FOLDERS) };
    let upload = issue(&s.karsten, new).unwrap().ticket;
    let at = s.sign_in(&guest.private_key, PIN).unwrap().at(FOLDERS);
    let id = doc_id(&upload, "slides");
    assert_eq!(guest.deposit(&s, &at, &key, &[(&id, Extra { bytes: 3000, twice: false })]).unwrap(), []);
    assert!(denied(at.new_entries(&[])));
    s.karsten.pull_all(FOLDERS);
    assert_eq!(s.karsten.read(FOLDERS, &id)["subject"], hello(&id));
    s.jane.pull(UD).unwrap();
    let seen: Vec<String> = s.jane.t.tickets(Some(FOLDERS)).unwrap().into_iter().map(|i| i.ticket.ticket_id).collect();
    assert_eq!(seen, [upload.ticket_id]);

    let read = s.issue(NewTicket { doc_id: Some(&folder), max_uses: Some(10), ..ticket(TicketMode::Read, FOLDERS) });
    let name = || s.enter(&read).read(FOLDERS, &folder, &content_key).unwrap().values["name"].clone();
    assert_eq!(name(), "Dr. Lena Hoffmann");
    assert!(s.enter(&read).at(FOLDERS).entries_of(&team, &[]).unwrap().is_empty());

    // Karsten changes the folder with the key from the team's record.
    s.karsten.t.import_guest_share_key(&key_id, &content_key).unwrap();
    has(s.karsten.t.import_guest_share_key("default", &content_key), "guest share key");
    s.karsten.pull(FOLDERS).unwrap();
    {
        let db = s.karsten.db(FOLDERS);
        db.change(&mut db.get(&folder).unwrap(), &[("name", json!("Lena Hoffmann"))]).unwrap();
    }
    s.karsten.send(FOLDERS);
    assert_eq!(name(), "Lena Hoffmann");
}

/// Whose tickets count goes by the groups of today, not by those of when they were made.
#[test]
fn tickets_of_a_former_member() {
    let s = Setup::plain();
    let host = &s.net.host;
    host.set_policy(admin(), None, &[("guestTickets", json!("members")), ("disableAllAccessChecksAndPolicies", json!(false))]).unwrap();
    host.set_policy(admin(), Some(FOLDERS), &[("denyDocRead", json!(true))]).unwrap();
    host.set_rule(admin(), &Rule { id: "crew", op: "doc_read", db: FOLDERS, groups: &["crew"], ..Default::default() }).unwrap();
    host.add_to_group(admin(), "crew", &[&s.karsten.name]).unwrap();
    s.net.tell(&[&s.karsten, &s.jane]);
    let t = issue(&s.karsten, ticket(TicketMode::Deposit, FOLDERS)).unwrap();
    let key = t.private_key.as_ref().unwrap();
    s.sign_in(key, PIN).unwrap();
    host.remove_from_group(admin(), "crew", &[&s.karsten.name]).unwrap();
    s.net.tell(&[&s.karsten, &s.jane]);
    assert!(s.sign_in(key, PIN).is_err());
}

// ts: GuestTicketsHttp › shared ticket databases: only who reads them issues tickets, and only with guest tickets on
#[test]
fn shared_folders_switched_off() {
    let s = Setup::new(json!({ "guestTickets": "off" }));
    has(issue(&s.jane, ticket(TicketMode::Deposit, FOLDERS)), "switched off");
    has(issue(&s.jane, ticket(TicketMode::Deposit, "evgw_events")), "not a database of the current user");
}

// ts: GuestTicketsHttp › app guest pages: a document of the app's own format, and a session that comes back without the PIN
#[test]
fn app_documents() {
    let s = Setup::plain();
    let (_, key) = mailbox(&s.jane, FOLDERS, &[]);
    s.jane.push(FOLDERS);
    let new = || NewTicket { max_docs: Some(3), ..ticket(TicketMode::Deposit, FOLDERS) };
    let t = s.issue(new());
    let session = s.enter(&t);
    // About 12 hours, not one.
    assert!(session.expires_at() - now_ms() > 11 * HOUR);
    let fields = json!({ "session": "s1", "note": "Version 2", "type": "forged", "delivery": { "by": "someone" } });
    let file = NewFile { name: "folien.pdf", mime_type: "application/pdf", data: b"%PDF" };
    let slides = document("speaker.slides", fields, vec![file]);
    assert_eq!(session.deposit(FOLDERS, &key.public_key, &slides).unwrap().rejected, []);

    let saved: SavedSession = serde_json::from_value(json!(session.save())).unwrap();
    let resume = |t: &CreatedTicket| GuestSession::resume(&s.at(t.private_key.as_ref().unwrap()), &saved).unwrap();
    let resumed = resume(&t).unwrap();
    assert_eq!(resumed.ticket_id(), t.ticket.ticket_id);
    assert!(resume(&s.issue(new())).is_none());
    let bio = |fields| document("speaker.bio", fields, vec![]);
    assert_eq!(resumed.deposit(FOLDERS, &key.public_key, &bio(json!({ "text": "Bio" }))).unwrap().rejected, []);

    s.jane.pull_all(FOLDERS);
    let prefix = deposit_prefix(&t.ticket.ticket_id);
    let mut docs: Vec<Value> = s.jane.ids(FOLDERS).iter().filter(|id| id.starts_with(&prefix)).map(|id| s.jane.read(FOLDERS, id)).collect();
    docs.sort_by_key(|d| d["type"].to_string());
    assert_eq!(docs.iter().map(|d| d["type"].as_str().unwrap()).collect::<Vec<_>>(), ["speaker.bio", "speaker.slides"]);
    let slides = &docs[1];
    assert_eq!((&slides["formatVersion"], &slides["session"], &slides["note"]), (&json!(1), &json!("s1"), &json!("Version 2")));
    assert_eq!((&slides["delivery"]["by"], &slides["delivery"]["ticketId"]), (&json!(DELIVERED_BY), &json!(t.ticket.ticket_id)));
    assert_eq!(file_names(slides), ["folien.pdf"]);

    // Revoking ends a session that came back as well.
    s.jane.t.revoke_ticket(&t.ticket.ticket_id).unwrap();
    s.jane.push(UD);
    has(resumed.deposit(FOLDERS, &key.public_key, &bio(json!({}))), "expired");
}

// ts: GuestTicketsHttp › remember this device: a browser key renews without the PIN until the ticket, a new PIN or the lock ends it
#[test]
fn remembered_devices() {
    let s = Setup::plain();
    let (key_id, content_key) = s.jane.t.create_guest_share_key().unwrap();
    let new = NewDoc { key_id: Some(&key_id), values: values(json!({ "subject": "Mappe" })), ..Default::default() };
    let shared = s.jane.make(&s.share, new);
    s.jane.push(&s.share);

    let read = NewTicket { max_uses: Some(3), ..s.read_ticket(&shared) };
    let t = s.issue(NewTicket { remember_days: Some(7), expires_at: now_ms() + 10 * DAY, ..read });
    let at = s.at(t.private_key.as_ref().unwrap());
    let device = DeviceKey::from_bytes(&DeviceKey::new().to_bytes()).unwrap();
    let first = GuestSession::sign_in(&at, PIN, Some(&device)).unwrap();
    let until = first.remembered_until.unwrap();
    assert!(until - now_ms() > 7 * DAY - HOUR && until <= t.ticket.expires_at);

    // Counts no use.
    let renew = |at: &At, d: &DeviceKey| GuestSession::renew(at, d);
    assert_eq!(renew(&at, &device).unwrap().read(&s.share, &shared, &content_key).unwrap().values["subject"], "Mappe");
    (0..3).for_each(|_| _ = renew(&at, &device).unwrap());
    has(renew(&at, &DeviceKey::new()), "not remembered");

    // One that does not allow it.
    let plain = s.issue(read);
    let plain_at = s.at(plain.private_key.as_ref().unwrap());
    assert_eq!(GuestSession::sign_in(&plain_at, PIN, Some(&device)).unwrap().remembered_until, None);
    has(renew(&plain_at, &device), "does not remember");

    s.jane.t.set_ticket_pin(&t.ticket.ticket_id, "neue-pin 99", None, None, SMALL).unwrap();
    s.jane.push(UD);
    has(renew(&at, &device), "not remembered");
    assert!(GuestSession::sign_in(&at, "neue-pin 99", Some(&device)).unwrap().remembered_until.is_some());
    s.jane.t.revoke_ticket(&t.ticket.ticket_id).unwrap();
    s.jane.push(UD);
    has(renew(&at, &device), "revoked");
}
