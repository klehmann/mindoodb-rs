//! Records of guest tickets and admissions, and links for guests. What a server does with
//! them is tested there.
use mindoodb_core::admissions::*;
use mindoodb_core::crypto::{b64url, random};
use mindoodb_core::guest_link::*;
use mindoodb_core::guests::*;
use mindoodb_core::pin::{normalize, Cost, PinHash};
use mindoodb_core::policy::check_policy;
use mindoodb_core::{now_ms, EntryMeta};
use serde_json::{json, Value};

const SMALL: Cost = Cost { memory_kib: 1024, iterations: 1, parallelism: 1 };
const ID: &str = "abcdefghij0123456789";
const DAY: i64 = 24 * 60 * 60_000;

fn has(problem: Option<String>, part: &str) {
    assert!(problem.as_ref().is_some_and(|p| p.contains(part)), "{part}: {problem:?}");
}
fn ticket() -> Ticket {
    Ticket {
        ticket_id: ID.into(),
        mode: TicketMode::Deposit,
        public_key: "-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA\n-----END PUBLIC KEY-----".into(),
        db_id: "mmail_grant1".into(),
        doc_id_prefix: Some(deposit_prefix(ID)),
        doc_id: None,
        max_docs: Some(1),
        max_uses: None,
        max_bytes: None,
        expires_at: now_ms() + 1000,
        valid_from: None,
        max_call_ms: None,
        purpose: None,
        remember_days: None,
        pin: Some(PinHash::of("123456", SMALL).unwrap()),
        pin_kind: None,
        pin_hint: None,
        display_name: "Jane Doe".into(),
        revoked: false,
        created_at: now_ms(),
    }
}

// ts: GuestTickets › PIN normalization: case, spaces, Unicode compatibility
#[test]
fn pins() {
    assert_eq!(normalize(" Ab 12\t"), "ab12");
    assert_eq!(normalize("ＡＢ１２"), "ab12");
}

// ts: GuestTickets › hash and verify
#[test]
fn pin_hashes() {
    let hash = PinHash::of("Secret 99", SMALL).unwrap();
    assert!(hash.matches("secret99").unwrap());
    assert!(!hash.matches("secret98").unwrap());
    has(PinHash::of("12", SMALL).err().map(|e| e.to_string()), "at least 4");
    let costly = PinHash { memory_kib: 1 << 22, ..hash };
    has(costly.matches("secret99").err().map(|e| e.to_string()), "out of bounds");
}

// ts: GuestTickets › structure: deposit prefix, mailbox target, read needs a document
#[test]
fn ticket_structure() {
    let problem = |change: &dyn Fn(&mut Ticket)| {
        let mut t = ticket();
        change(&mut t);
        t.problem(&[])
    };
    assert_eq!(problem(&|_| {}), None);
    assert_eq!(problem(&|t| t.remember_days = Some(30)), None);
    has(problem(&|t| t.remember_days = Some(31)), "rememberDays");
    let mut half = ticket().to_value();
    half["rememberDays"] = json!(1.5);
    has(Ticket::read(&half).unwrap().problem(&[]), "rememberDays");
    has(problem(&|t| t.doc_id_prefix = Some("memo_".into())), "memo_tabcdefghij0123456789");
    has(problem(&|t| t.db_id = "mcal_grant1".into()), "mailbox");
    has(problem(&|t| t.db_id = "contacts".into()), "not a personal, team or shared ticket database");
    // Folders of speakers in Mindoo Events.
    assert_eq!(problem(&|t| t.db_id = "gfolders_events".into()), None);
    let read = |t: &mut Ticket, db: &str, doc: Option<&str>| {
        (t.mode, t.db_id, t.doc_id) = (TicketMode::Read, db.into(), doc.map(String::from));
        (t.doc_id_prefix, t.max_docs) = (None, None);
    };
    assert_eq!(problem(&|t| read(t, "gfolders_events", Some("gfolder_lena"))), None);
    has(problem(&|t| t.db_id = "gfolders_".into()), "not a personal");
    has(problem(&|t| read(t, "mshare_grant1", None)), "one document");
    assert_eq!(problem(&|t| read(t, "mshare_grant1", Some("msg_1"))), None);
    has(problem(&|t| t.pin.as_mut().unwrap().iterations = 99), "PIN");
}

// ts: GuestTickets › parse round trip and entry shape
#[test]
fn ticket_round_trip() {
    let t = ticket();
    assert_eq!(Ticket::read(&t.to_value()).unwrap().to_value(), t.to_value());
    assert!(Ticket::read(&json!({ "form": "personalshares" })).is_none());
    let doc = format!("{}_1", deposit_prefix(ID));
    let key = format!("$sealed:{doc}");
    assert!(t.allows("doc_create", &doc, &key, "mmail_grant1"));
    assert!(!t.allows("doc_create", &doc, &key, "mmail_other"));
    assert!(!t.allows("doc_change", &doc, &key, "mmail_grant1"));
    assert!(!t.allows("doc_create", &doc, "default", "mmail_grant1"));
    assert!(!t.allows("doc_create", "memo_x", "$sealed:memo_x", "mmail_grant1"));
}

// ts: GuestTickets › tenant policy fields
#[test]
fn policy() {
    let refused = |v: Value| check_policy(&v, false).err().map(|e| e.to_string());
    assert_eq!(refused(json!({ "guestTickets": "members", "guestTicketLimits": { "maxLifetimeMs": 1000, "maxBytes": 10 } })), None);
    has(refused(json!({ "guestTickets": "all" })), "guestTickets");
    has(refused(json!({ "guestTicketLimits": { "maxBytes": -1 } })), "positive");
    has(refused(json!({ "guestTicketLimits": { "other": 1 } })), "unknown");
    // A limit that is no number counts as not set.
    let limits = json!({ "guestTickets": "rules", "guestTicketLimits": { "maxBytes": 5, "maxLifetimeMs": "x" } });
    assert_eq!(policy_limits(&limits), (90 * DAY, 5));
}

fn link(mode: LinkMode) -> GuestLink {
    GuestLink::new(mode, "https://sync.example.com", "acme", "Mindoo Events")
}
fn round(l: &GuestLink) -> Option<GuestLink> {
    GuestLink::decode(&l.encode().unwrap())
}
fn deposit(id: &str, key: &str, db: &str) -> LinkDeposit {
    // 52 bytes, as base64 in lines
    let pem = format!("-----BEGIN PUBLIC KEY-----\n{}\n{}\n-----END PUBLIC KEY-----", "A".repeat(64), "A".repeat(8));
    let (ticket_id, private_key, db_id) = (id.into(), key.into(), db.into());
    LinkDeposit { ticket_id, private_key, db_id, deposit_key: pem, account_id: None, mailbox_id: None }
}
fn read() -> LinkRead {
    LinkRead {
        ticket_id: "abcdefghij0123456780".into(),
        private_key: "MC4CAQAwBQYDK2VwBCIEJ".into(),
        db_id: "gfolders_events".into(),
        doc_id: "gfolder_lena".into(),
        content_key: Some("a".repeat(43)),
        wrapped_key: None,
    }
}
fn bare(pem: &str) -> String {
    pem.split_whitespace().collect()
}

// ts: GuestTickets › round trip; only https or loopback http servers
#[test]
fn links() {
    let l = GuestLink {
        pin_hint: Some("Ihr Geburtsdatum".into()),
        deposit: Some(deposit(ID, "MC4CAQAwBQYDK2VwBCIEI", "mmail_g1")),
        ..link(LinkMode::Upload)
    };
    let fragment = l.encode().unwrap();
    assert!(fragment.starts_with("v1."));
    let mut decoded = GuestLink::decode(&format!("#{fragment}")).unwrap();
    let (new, old) = (decoded.deposit.as_mut().unwrap(), l.deposit.as_ref().unwrap());
    assert_eq!(bare(&new.deposit_key), bare(&old.deposit_key));
    new.deposit_key = old.deposit_key.clone();
    assert_eq!(decoded, l);
    let at = |url: &str| round(&GuestLink { server_url: url.into(), ..l.clone() });
    assert!(at("http://sync.example.com").is_none());
    assert_eq!(at("http://127.0.0.1:1661").unwrap().server_url, "http://127.0.0.1:1661");
    assert!(at("javascript:alert(1)").is_none());
    assert!(GuestLink::decode("v1.garbage").is_none());
    assert!(round(&GuestLink { deposit: None, ..l }).is_none());
}

// ts: GuestTickets › folder: a folder to read, with hand-ins
#[test]
fn folder_links() {
    let hand_in = deposit("abcdefghij0123456781", "MC4CAQAwBQYDK2VwBCIEK", "gfolders_events");
    let l = GuestLink { read: Some(read()), deposit: Some(hand_in.clone()), ..link(LinkMode::Folder) };
    let decoded = round(&l).unwrap();
    assert_eq!((decoded.mode, decoded.read), (LinkMode::Folder, Some(read())));
    assert_eq!(decoded.deposit.unwrap().ticket_id, hand_in.ticket_id);
    // Without hand-ins it still opens; without the folder it is no link.
    assert_eq!(round(&GuestLink { deposit: None, ..l.clone() }).unwrap().deposit, None);
    assert!(round(&GuestLink { read: None, ..l }).is_none());
}

// ts: GuestTickets › ui: the app page for the link, only https origins and plain relative paths
#[test]
fn app_pages() {
    let base = GuestLink { read: Some(read()), ..link(LinkMode::Folder) };
    let page = LinkPage {
        app: "mindoodb-app-events".into(),
        entry: "speaker".into(),
        origin: "https://app-events.mindoodb.com".into(),
        path: "guest/speaker.html".into(),
    };
    let with = |page: LinkPage| round(&GuestLink { page: Some(page), ..base.clone() }).unwrap();
    assert_eq!(with(page.clone()).page, Some(page.clone()));
    let days = |n| round(&GuestLink { remember_days: Some(n), ..base.clone() }).unwrap().remember_days;
    assert_eq!((days(30), days(99)), (Some(30), None));
    let local = LinkPage { origin: "http://localhost:4840".into(), ..page.clone() };
    assert_eq!(with(local.clone()).page, Some(local));
    let bad = [
        LinkPage { origin: "http://evil.example.com".into(), ..page.clone() },
        LinkPage { origin: "javascript:alert(1)".into(), ..page.clone() },
        LinkPage { origin: "https://app.example.com/sub".into(), ..page.clone() },
        LinkPage { path: "/guest.html".into(), ..page.clone() },
        LinkPage { path: "../guest.html".into(), ..page.clone() },
        LinkPage { path: "guest.html?x=1".into(), ..page.clone() },
        LinkPage { app: "a b".into(), ..page },
    ];
    for p in bad {
        // The link still opens, with the host's own page.
        let decoded = with(p.clone());
        assert_eq!(decoded.page, None, "{p:?}");
        assert_eq!(decoded.read, Some(read()));
    }
}

// ts: GuestTickets › the password opens it, normalized like the PIN; another one does not
#[test]
fn wrapped_keys() {
    let key = b64url(&random::<32>());
    let wrapped = WrappedKey::new(&key, "Sommer Regen 2027", SMALL).unwrap();
    assert!(!json!(wrapped).to_string().contains(&key));
    assert_eq!(wrapped.open("sommerregen2027").unwrap(), key);
    let refused = |k: &WrappedKey, pw: &str| has(k.open(pw).err().map(|e| e.to_string()), "does not open");
    refused(&wrapped, "Winter Regen 2027");
    refused(&WrappedKey { iv: "A".repeat(16), ..wrapped }, "Sommer Regen 2027");
}

// ts: GuestTickets › the link carries kw instead of the key; a malformed or too costly one drops the read part
#[test]
fn links_with_wrapped_keys() {
    let key = b64url(&random::<32>());
    let wrapped = WrappedKey::new(&key, "Sommer Regen 2027", SMALL).unwrap();
    // The page adds the rest, so that the link counts without the part to read.
    let hand_in = deposit(ID, "MC4CAQAwBQYDK2VwBCIEK", "gfolders_events");
    let with = |mode, content_key: Option<&String>, wrapped_key: Option<WrappedKey>| {
        let read = LinkRead { content_key: content_key.cloned(), wrapped_key, ..read() };
        GuestLink { read: Some(read), deposit: Some(hand_in.clone()), ..link(mode) }
    };
    let l = with(LinkMode::Folder, None, Some(wrapped.clone()));
    assert!(!l.encode().unwrap().contains(&key));
    assert_eq!(round(&l).unwrap().read, l.read);
    // Even if someone passes both.
    let both = with(LinkMode::Folder, Some(&key), Some(wrapped.clone())).encode().unwrap();
    assert_eq!(GuestLink::decode(&both).unwrap().read.unwrap().content_key, None);
    for bad in [WrappedKey { memory_kib: 1 << 20, ..wrapped.clone() }, WrappedKey { key: "short".into(), ..wrapped }] {
        assert!(round(&with(LinkMode::Folder, None, Some(bad.clone()))).is_none());
        assert_eq!(round(&with(LinkMode::Upload, None, Some(bad))).unwrap().read, None);
    }
    assert_eq!(round(&with(LinkMode::Folder, Some(&key), None)).unwrap().read.unwrap().content_key, Some(key));
}

const KEY: &str = "-----BEGIN PUBLIC KEY-----\nabc\n-----END PUBLIC KEY-----";
fn admission(change: impl Fn(&mut Admission)) -> Admission {
    let mut a = Admission {
        admission_id: "abcdefghijkl0123".into(),
        ticket_id: "ticket0123456789".into(),
        db_id: "mchat_room".into(),
        guest_signing_key: KEY.into(),
        guest_encryption_key: KEY.into(),
        rights: vec![GuestRight::Call, GuestRight::ChatRead, GuestRight::ChatWrite],
        read_from: Some(1000),
        chat: Some(chat("group", &["m_", "mg_"], Some("mg_abcdefghijkl0123_"))),
        expires_at: 10_000,
        created_at: 0,
    };
    change(&mut a);
    a
}
fn chat(group: &str, read: &[&str], write: Option<&str>) -> GuestChat {
    let read_prefixes = read.iter().map(|p| p.to_string()).collect();
    GuestChat { group_doc_id: group.into(), read_prefixes, write_prefix: write.map(String::from) }
}

// ts: GuestAdmissionsChat › a record with chat rights names the group, what to read and a write prefix with the admission
#[test]
fn chat_rights() {
    use GuestRight::*;
    let own = Some("mg_abcdefghijkl0123_");
    let with = |c: Option<GuestChat>| admission(|a| a.chat = c.clone()).problem();
    assert_eq!(admission(|_| {}).problem(), None);
    has(with(None), "group document");
    // An id that was made up is one as well.
    assert_eq!(with(Some(chat("6a1f00aa11bb22cc33dd44ee", &["m_", "mg_"], own))), None);
    has(with(Some(chat("group", &[], None))), "prefixes");
    has(with(Some(chat("group", &["m_"], Some("m_")))), "names the admission");
    has(with(Some(chat("group", &["m_"], own))), "read what it writes");
    has(admission(|a| a.rights = vec![Call, ChatRead]).problem(), "chatWrite");
    has(admission(|a| a.rights = vec![Call]).problem(), "chatRead");
    assert_eq!(max_lifetime(&[Call], false), MAX_CALL_LIFETIME);
    assert_eq!(max_lifetime(&[Call, ChatRead], false), MAX_CHAT_LIFETIME);
    let a = admission(|_| {});
    assert_eq!(Admission::read(&a.to_value()), Some(a));
}

// ts: GuestAdmissionsChat › the guest reads the group document always, the chat's documents from readFrom on, nothing else
#[test]
fn chat_reading() {
    let chat = admission(|_| {}).chat.unwrap();
    let may = |doc, at| chat.may_read(Some(1000), doc, at);
    assert!(may("group", 0));
    assert!(!may("m_202612_x", 999));
    assert!(may("m_202612_x", 1000));
    assert!(!may("gl_ticket", 5000));
}

fn info(a: Admission, invited: bool) -> AdmissionInfo {
    AdmissionInfo::new("pgst_x".into(), a, KEY.into(), 1000, invited)
}

// ts: GuestAdmissionsChat › members trust a guest's entry only under its prefix, the group's key and while the admission lasted
#[test]
fn chat_entries() {
    let allows = |i: &AdmissionInfo, db: &str, change: Value| {
        let mut v = json!({ "entryType": "doc_create", "docId": "mg_abcdefghijkl0123_1", "decryptionKeyId": "$sealed:group", "receivedAt": 2000,
            "id": "x", "contentHash": "", "dependencyIds": [], "createdAt": 0, "createdByPublicKey": KEY, "signature": "",
            "originalSize": 0, "encryptedSize": 0 });
        v.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        i.allows(&serde_json::from_value::<EntryMeta>(v).unwrap(), db)
    };
    let i = info(admission(|_| {}), false);
    let ok = |change: Value| allows(&i, "mchat_room", change);
    assert!(ok(json!({})));
    assert!(!ok(json!({ "docId": "m_202612_fake" })));
    assert!(!ok(json!({ "decryptionKeyId": "default" })));
    assert!(!ok(json!({ "entryType": "doc_delete" })));
    assert!(!ok(json!({ "entryType": "attachment_chunk" })));
    let files = info(admission(|a| a.rights.push(GuestRight::Attachments)), false);
    assert!(allows(&files, "mchat_room", json!({ "entryType": "attachment_chunk" })));
    assert!(!ok(json!({ "receivedAt": 20_000 })));
    assert!(!allows(&i, "mchat_other", json!({})));
    // No keys from a guest, and nothing without a receipt.
    assert!(!ok(json!({ "recipients": { "epoch": 999, "bundle": "", "wraps": [] } })));
    assert!(!ok(json!({ "receivedAt": null })));
    // Never past the longest lifetime, whatever the record says.
    let long = info(admission(|a| a.expires_at = 10_000_000_000_000), false);
    assert!(!allows(&long, "mchat_room", json!({ "receivedAt": 1000 + 40 * DAY })));
}

// ts: GuestAdmissionsChat › chat invitations: PIN required, longer lifetime, extensions move the end
#[test]
fn chat_invitations() {
    use GuestRight::*;
    let knock = |purpose: Option<&str>| {
        let mut v = json!({ "form": "guestticket", "ticketId": "ticket0123456789", "mode": "knock", "publicKey": KEY, "dbId": "mchat_room",
            "expiresAt": 10_000, "displayName": "Chat", "revoked": false, "createdAt": 0 });
        if let Some(p) = purpose {
            v["purpose"] = p.into();
        }
        Ticket::read(&v).unwrap()
    };
    assert_eq!(knock(None).problem(&[]), None);
    has(knock(Some("chat")).problem(&[]), "need a PIN");
    has(knock(Some("other")).problem(&[]), "unknown purpose");
    assert!(knock(Some("chat")).is_chat());

    assert_eq!(max_lifetime(&[Call, ChatRead], true), MAX_INVITED_LIFETIME);
    // Without the chat it is a call like any other.
    assert_eq!(max_lifetime(&[Call], true), MAX_CALL_LIFETIME);
    let long = || admission(|a| a.expires_at = 10_000_000_000_000);
    assert_eq!(info(long(), false).end(), 1000 + MAX_CHAT_LIFETIME);
    assert_eq!(AdmissionInfo { valid_since: 5000, ..info(long(), true) }.end(), 5000 + MAX_INVITED_LIFETIME);
    let extension =
        |id: &str, until: Value| extended_until(&json!({ "form": "guestadmissionextension", "admissionId": id, "expiresAt": until }));
    assert_eq!(extension("abcdefghijkl0123", json!(99)), Some(99));
    assert_eq!(extension("x", json!(99)), None);
    assert_eq!(extension("abcdefghijkl0123", Value::Null), None);
}
