//! Live messages: between members, and with guests in calls and chats. Ported from
//! LiveChannelHttp and GuestCallsHttp.
use mindoodb_core::admissions::{Admission, GuestRight, NewAdmission, NewChat};
use mindoodb_core::db::NewDoc;
use mindoodb_core::files::NewFile;
use mindoodb_core::guest::*;
use mindoodb_core::guest_link::*;
use mindoodb_core::guests::{CreatedTicket, NewTicket, TicketMode};
use mindoodb_core::keys::{DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::live::*;
use mindoodb_core::lock::Mutex;
use mindoodb_core::pin::Cost;
use mindoodb_core::sealed::{Reader, ReaderOptions};
use mindoodb_core::{now_ms, HttpClient, Identity};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "../../core/tests/common/mod.rs"]
mod common;
#[path = "../../core/tests/common/crew.rs"]
mod crew;
#[path = "common/net.rs"]
mod net;
use common::*;
use net::*;

const ROOM: &str = "mchat_meeting";
const SMALL: Cost = Cost { memory_kib: 1024, iterations: 1, parallelism: 1 };
const HOUR: i64 = 60 * 60_000;
const DAY: i64 = 24 * HOUR;

fn has<T>(r: anyhow::Result<T>, part: &str) {
    let text = why(r);
    assert!(text.contains(part), "{part}: {text}");
}

/// Hears a stream in the background until the server ends it.
#[derive(Clone)]
struct Ear(Arc<Mutex<Vec<LiveEvent>>>);
impl Ear {
    fn new(mut events: Events) -> Self {
        assert_eq!(events.next(), Some(Event::Open));
        let ear = Self(Arc::default());
        let heard = ear.0.clone();
        std::thread::spawn(move || {
            for e in events {
                if let Event::Live(e) = e {
                    heard.lock().unwrap().push(e);
                }
            }
        });
        ear
    }
    fn all(&self) -> Vec<LiveEvent> {
        self.0.lock().unwrap().clone()
    }
    /// Waits for the message with this number, counted from 1.
    fn wait(&self, n: usize) -> LiveEvent {
        let start = Instant::now();
        loop {
            if let Some(e) = self.0.lock().unwrap().get(n - 1) {
                return e.clone();
            }
            assert!(start.elapsed() < Duration::from_secs(20), "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
/// Long enough for something that must not arrive.
fn settle_down() {
    std::thread::sleep(Duration::from_millis(200));
}

// ts: LiveChannelHttp › typing notices reach the other reader, encrypted, signed and never echoed
#[test]
fn typing() {
    let net = Net::new();
    let (karsten, jane) = (net.join("karsten"), net.join("jane"));
    net.tell(&[&karsten]);
    let (at_karsten, at_jane) = (karsten.at(ROOM), jane.at(ROOM));
    let k = LiveChannel::new(&karsten.t, at_karsten, DEFAULT_KEY);
    let j = LiveChannel::new(&jane.t, at_jane.clone(), DEFAULT_KEY);
    let (ear_k, ear_j) = (Ear::new(k.listen().unwrap()), Ear::new(j.listen().unwrap()));

    k.send("typing", json!({ "until": 123 })).unwrap();
    let m = j.open(&ear_j.wait(1), now_ms()).unwrap();
    assert_eq!((m.from.as_str(), m.kind.as_str(), m.data), (karsten.name.as_str(), "typing", json!({ "until": 123 })));
    assert!((now_ms() - m.sent_at).abs() < 5000);
    j.send("here", Value::Null).unwrap();
    let m = k.open(&ear_k.wait(1), now_ms()).unwrap();
    assert_eq!((m.from.as_str(), m.kind.as_str(), m.data), (jane.name.as_str(), "here", Value::Null));
    settle_down();
    assert_eq!((ear_k.all().len(), ear_j.all().len()), (1, 1));

    // The server never sees what it passes on.
    k.send("typing", json!({ "secret": "do not leak" })).unwrap();
    let e = ear_j.wait(2);
    let relayed = String::from_utf8(e.bytes()).unwrap();
    assert!(!relayed.contains("typing") && !relayed.contains("do not leak"));

    assert!(LiveChannel::new(&jane.t, at_jane, PUBLIC_INFOS_KEY).open(&e, now_ms()).is_none());
    assert!(j.open(&e, now_ms() + 10 * 60_000).is_none());
    assert!(j.open(&e, now_ms()).is_some());
    // Someone else's name on it.
    assert!(j.open(&LiveEvent { sender: jane.name.clone(), ..e }, now_ms()).is_none());

    has(k.send("blob", json!("x".repeat(20_000))), "at most");
    let refused: Vec<String> = (0..45).filter_map(|_| k.send("typing", Value::Null).err()).map(|e| e.to_string()).collect();
    assert!(!refused.is_empty() && refused.iter().all(|e| e.contains("slow down")), "{refused:?}");
    k.close();
    has(k.send("typing", Value::Null), "closed");
}

struct Call {
    net: Net,
    karsten: Member,
    jane: Member,
}
impl Call {
    fn new() -> Self {
        let net = Net::new();
        let (karsten, jane) = (net.join("karsten"), net.join("jane"));
        net.policy(json!({ "disableAllAccessChecksAndPolicies": true }));
        net.tell(&[&karsten, &jane]);
        karsten.make(ROOM, NewDoc { values: values(json!({ "text": "agenda" })), ..Default::default() });
        karsten.push(ROOM);
        jane.pull(ROOM).unwrap();
        Self { net, karsten, jane }
    }
    fn policy(&self, v: Value) {
        self.net.policy(v);
        self.net.tell(&[&self.karsten, &self.jane]);
    }
    fn ticket(&self, new: NewTicket) -> anyhow::Result<CreatedTicket> {
        let t = self.karsten.t.create_ticket(&new)?;
        assert_eq!(self.karsten.push(UD).rejected, []);
        Ok(t)
    }
    fn knock(&self, t: &CreatedTicket, pin: &str) -> anyhow::Result<GuestSession> {
        let at = At { server: &self.net.url, tenant: T, private_key: t.private_key.as_ref().unwrap() };
        GuestSession::sign_in(&at, pin, None)
    }
    fn admit(&self, new: NewAdmission) -> Admission {
        let a = self.karsten.t.admit_guest(&new).unwrap();
        assert_eq!(self.karsten.push(UD).rejected, []);
        a
    }
    fn sign_in(&self, keys: &Identity) -> anyhow::Result<AdmittedGuest> {
        AdmittedGuest::sign_in(&self.net.url, T, keys)
    }
}
fn knocking() -> NewTicket<'static> {
    NewTicket { pin_cost: SMALL, ..NewTicket::new(TicketMode::Knock, ROOM, "Meeting with Karsten", now_ms() + 2 * HOUR) }
}
fn call_only<'a>(t: &'a CreatedTicket, keys: &'a Identity) -> NewAdmission<'a> {
    NewAdmission {
        ticket_id: &t.ticket.ticket_id,
        signing_key: &keys.signing_public_pem,
        encryption_key: keys.encryption_public_pem().unwrap().leak(),
        rights: &[],
        read_from: None,
        chat: None,
        expires_at: None,
    }
}
fn on<'a>(channels: &'a [&'a str], stream: &'a str) -> Listen<'a> {
    Listen { stream: Some(stream), messages: false, channels }
}
fn to<'a>(channel: &'a str, to: Option<&'a str>) -> Publish<'a> {
    Publish { from: None, channel: Some(channel), to }
}

// ts: GuestCallsHttp › a guest knocks, is let in by its own key, talks in the call and is put out
#[test]
fn knock_and_enter() {
    let c = Call::new();
    let ticket = c.ticket(knocking()).unwrap();
    assert!(ticket.ticket.pin.is_none());
    let (at_k, at_j) = (c.karsten.at(ROOM), c.jane.at(ROOM));
    let (k_stream, j_stream, g_stream) = (stream_id(), stream_id(), stream_id());
    let both = ["lobby", "call:c1"];
    let (ear_k, ear_j) = (Ear::new(at_k.listen(&on(&both, &k_stream)).unwrap()), Ear::new(at_j.listen(&on(&both, &j_stream)).unwrap()));

    let keys = call_keys().unwrap();
    let lobby = c.knock(&ticket, "").unwrap().at(ROOM);
    let ear_g = Ear::new(lobby.listen(&on(&[], &g_stream)).unwrap());
    let knock =
        json!({ "name": "Herr Meier", "signingKey": keys.signing_public_pem, "encryptionKey": keys.encryption_public_pem().unwrap() });
    let from_guest = Publish { from: Some(&g_stream), ..to("lobby", None) };
    lobby.publish_live(knock.to_string().as_bytes(), &from_guest).unwrap();
    ear_j.wait(1);
    let heard = ear_k.wait(1);
    assert_eq!((heard.db_id.as_str(), heard.channel.as_deref()), (ROOM, Some("lobby")));
    assert_eq!((heard.sender.as_str(), heard.from.as_ref()), (format!("$guest:{}", ticket.ticket.ticket_id).as_str(), Some(&g_stream)));
    assert_eq!(serde_json::from_slice::<Value>(&heard.bytes()).unwrap()["name"], "Herr Meier");

    // It knocks, nothing else.
    has(lobby.publish_live(b"x", &to("call:c1", None)), "lobby");
    has(lobby.publish_live(b"x", &to("lobby", Some(&k_stream))), "lobby");
    has(lobby.publish_live(b"x", &Publish::default()), "lobby");
    has(lobby.listen(&on(&["call:c1"], &g_stream)).map(|_| ()), "may not listen");
    has(lobby.listen(&Listen::default()).map(|_| ()), "client id");
    assert!(denied(lobby.new_entries(&[])));

    let admission = c.admit(call_only(&ticket, &keys));
    assert_eq!(admission.rights, [GuestRight::Call]);
    let secret = json!({ "admit": admission.admission_id, "callId": "c1", "callKey": "call-key-for-c1" });
    let answer = seal_message(&keys.encryption_public_pem().unwrap(), secret.to_string().as_bytes()).unwrap();
    at_k.publish_live(answer.to_string().as_bytes(), &to("lobby", heard.from.as_deref())).unwrap();
    let e = ear_g.wait(1);
    assert_eq!((e.channel.as_deref(), e.addressed), (Some("lobby"), true));
    let opened = open_message(&keys, &serde_json::from_slice(&e.bytes()).unwrap()).unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&opened).unwrap(), secret);
    settle_down();
    assert_eq!(ear_j.all().len(), 1);

    let admitted = c.sign_in(&keys).unwrap();
    assert_eq!(admitted.admission_id, admission.admission_id);
    let call = admitted.at(ROOM);
    let ear_c = Ear::new(call.listen(&on(&["call:c1"], &g_stream)).unwrap());
    at_k.publish_live(b"here:karsten", &to("call:c1", None)).unwrap();
    assert_eq!(ear_c.wait(1).bytes(), b"here:karsten");
    call.publish_live(b"here:guest", &to("call:c1", None)).unwrap();
    ear_j.wait(3);
    assert!(ear_j.all().iter().any(|e| e.channel.as_deref() == Some("call:c1") && e.bytes() == b"here:guest"));
    has(call.publish_live(b"x", &to("lobby", None)), "call channels");
    has(call.publish_live(b"x", &Publish::default()), "call channels");
    has(call.listen(&on(&["lobby"], &g_stream)).map(|_| ()), "may not listen");
    assert!(denied(call.new_entries(&[])));

    // Jane did not let the guest in, but she may put it out.
    c.jane.pull(UD).unwrap();
    c.jane.t.end_admission(&admission.admission_id).unwrap();
    c.jane.push(UD);
    assert!(call.publish_live(b"still here?", &to("call:c1", None)).is_err());
    assert!(c.sign_in(&keys).err().unwrap().is::<GuestRefused>());
}

// ts: GuestCallsHttp › a knock ticket with a PIN needs it, and the tenant can switch guests in calls off
#[test]
fn knocking_with_a_pin() {
    let c = Call::new();
    let t = c.ticket(NewTicket { pin: Some("4711 abc"), ..knocking() }).unwrap();
    has(c.knock(&t, ""), "PIN is required");
    assert!(c.knock(&t, "wrong").err().unwrap().is::<GuestRefused>());
    assert!(c.knock(&t, "4711ABC").is_ok());
    let later = c.ticket(NewTicket { valid_from: Some(now_ms() + HOUR), ..knocking() }).unwrap();
    has(c.knock(&later, ""), "not valid yet");
    c.policy(json!({ "guestMeetings": "off" }));
    has(c.knock(&t, "4711abc"), "switched off");
}

// ts: GuestCallsHttp › signed sub-channel messages: members see who knocked and which guest speaks; forgeries are dropped
#[test]
fn signed_messages() {
    let c = Call::new();
    let t = c.ticket(knocking()).unwrap();
    let (at_k, k_stream, g_stream) = (c.karsten.at(ROOM), stream_id(), stream_id());
    // Both channels share one stream.
    let ear = Ear::new(at_k.listen(&on(&["lobby", "call:c2"], &k_stream)).unwrap());
    assert_eq!(c.net.server.listeners(), 1);
    let heard = |n| (ear.wait(n).channel, c.karsten.t.call_message(&ear.wait(n), now_ms()));

    let keys = call_keys().unwrap();
    let lobby = c.knock(&t, "").unwrap().at(ROOM);
    let ear_g = Ear::new(lobby.listen(&on(&[], &g_stream)).unwrap());
    publish(&lobby, &keys, "lobby", b"knock knock", Some(&g_stream)).unwrap();
    let (channel, m) = heard(1);
    let (sender, m) = m.unwrap();
    assert_eq!((channel.as_deref(), sender), (Some("lobby"), CallSender::Knock(t.ticket.ticket_id.clone())));
    assert_eq!((&m.signing_key, m.payload.as_slice()), (&keys.signing_public_pem, &b"knock knock"[..]));

    // The guest sees that Karsten's device signed the answer.
    c.karsten.t.publish_in_call(&at_k, "lobby", b"come in", &Publish { to: Some(&g_stream), ..Default::default() }).unwrap();
    let answer = open_signed(&ear_g.wait(1), now_ms()).unwrap();
    assert_eq!((answer.payload.as_slice(), &answer.signing_key), (&b"come in"[..], &c.karsten.key.signing_public_pem));

    let admission = c.admit(call_only(&t, &keys));
    let call = c.sign_in(&keys).unwrap().at(ROOM);
    let said = |n| heard(n).1.map(|(who, m)| (who, m.payload));
    let guest = CallSender::Guest(admission.admission_id);
    publish(&call, &keys, "call:c2", b"hello from the guest", None).unwrap();
    assert_eq!(said(2), Some((guest.clone(), b"hello from the guest".to_vec())));
    // The same sign-in, but another key or none.
    publish(&call, &call_keys().unwrap(), "call:c2", b"I am Karsten", None).unwrap();
    call.publish_live(b"raw", &to("call:c2", None)).unwrap();
    publish(&call, &keys, "call:c2", b"second", None).unwrap();
    assert_eq!((said(3), said(4), said(5)), (None, None, Some((guest, b"second".to_vec()))));
}

// ts: GuestCallsHttp › a guest with chat rights reads the chat from its admission on and writes only its own messages
#[test]
fn chats() {
    let c = Call::new();
    let k = &c.karsten;
    let group = NewDoc { id: Some("group"), assume_unique_id: true, readers: Some(vec![Reader::from(&c.jane.name)]), ..Default::default() };
    k.make(ROOM, NewDoc { values: values(json!({ "form": "chat" })), ..group });
    let say = |id: &str, text: &str, files| {
        let values = values(json!({ "text": text }));
        k.make(
            ROOM,
            NewDoc { id: Some(id), assume_unique_id: true, group: Some("group"), values, attachments: files, ..Default::default() },
        )
    };
    say("m_202612_before", "before the guest", vec![]);
    k.push(ROOM);

    let (t, keys) = (c.ticket(knocking()).unwrap(), call_keys().unwrap());
    let rights = [GuestRight::Call, GuestRight::ChatRead, GuestRight::ChatWrite, GuestRight::Attachments];
    let admission = c.admit(NewAdmission {
        rights: &rights,
        read_from: Some(now_ms()),
        chat: Some(NewChat { group_doc_id: "group", read_prefixes: &["m_", "mg_"], write_prefix: Some("mg_") }),
        expires_at: Some(now_ms() + 7 * DAY),
        ..call_only(&t, &keys)
    });
    let own = format!("mg_{}_", admission.admission_id);
    assert_eq!(admission.chat.unwrap().write_prefix.as_ref(), Some(&own));
    {
        // The guest gets the key, but not the earlier ones.
        let db = k.db(ROOM);
        let guest = Reader::Key { pem: keys.encryption_public_pem().unwrap(), label: "guest".into() };
        let o = ReaderOptions { without_history: true, ..Default::default() };
        db.add_readers(&mut db.get("group").unwrap(), &[guest], &o).unwrap();
    }
    say("m_202612_after", "welcome", vec![NewFile { name: "agenda.txt", mime_type: "text/plain", data: b"agenda from karsten" }]);
    say("gl_secretlobbykey1", "lobby", vec![]);
    k.send(ROOM);
    // An edit does not bring an earlier message in.
    {
        let db = k.db(ROOM);
        db.change(&mut db.get("m_202612_before").unwrap(), &[("text", json!("edited later"))]).unwrap();
    }
    k.push(ROOM);

    let admitted = c.sign_in(&keys).unwrap();
    let mut chat = admitted.chat(ROOM, "group", Some(&own)).unwrap();
    let docs = chat.refresh().unwrap();
    assert!(chat.can_read());
    let seen: Vec<(&str, &Value)> = docs.iter().map(|d| (d.id.as_str(), &d.values["text"])).collect();
    assert_eq!(seen, [("m_202612_after", &json!("welcome"))]);
    // Nor does the guest learn that something else is there.
    let hidden = k.db(ROOM).store().doc_entries("gl_secretlobbykey1").unwrap()[0].meta.id.clone();
    let at: HttpClient = admitted.at(ROOM);
    assert_eq!(at.sync("getEntryMetadata", json!({ "id": hidden })).unwrap()["entry"], Value::Null);
    assert_eq!(at.sync("hasEntries", json!({ "ids": [hidden] })).unwrap()["ids"], json!([]));

    let agenda = chat.attachments("m_202612_after").unwrap().remove(0);
    assert_eq!(agenda.file_name, "agenda.txt");
    assert_eq!(chat.read_attachment("m_202612_after", &agenda.attachment_id).unwrap(), b"agenda from karsten");

    // More than one chunk.
    let big: Vec<u8> = (0..300 * 1024).map(|i| (i % 251) as u8).collect();
    let slides = NewFile { name: "slides.bin", mime_type: "application/octet-stream", data: &big };
    let with_file = chat.create("202612_g0", &[("form", json!("message")), ("text", json!("my slides"))], &[slides]).unwrap();
    k.pull_all(ROOM);
    {
        let db = k.db(ROOM);
        let doc = db.get(&with_file).unwrap();
        let file = doc.attachments().unwrap().remove(0);
        assert_eq!(file.file_name, "slides.bin");
        assert!(db.read_attachment(&doc, &file.attachment_id).unwrap() == big);
    }

    let mine = chat.create("202612_g1", &[("text", json!("hello from the guest"))], &[]).unwrap();
    assert_eq!(mine, format!("{own}202612_g1"));
    chat.update(&mine, &[("text", json!("hello from the guest (edited)"))], &[]).unwrap();
    k.pull(ROOM).unwrap();
    assert_eq!(k.read(ROOM, &mine)["text"], "hello from the guest (edited)");
    // Not as if it were a member's.
    let mut impostor = admitted.chat(ROOM, "group", Some("m_")).unwrap();
    impostor.refresh().unwrap();
    has(impostor.create("202612_fake", &[("text", json!("I am Karsten"))], &[]), "own documents");

    let docs = chat.refresh().unwrap();
    assert_eq!(docs.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["m_202612_after", &with_file, &mine]);
    assert!(docs[2].mine && !docs[0].mine);

    k.t.end_admission(&admission.admission_id).unwrap();
    k.push(UD);
    assert!(chat.refresh().is_err());
}

// ts: GuestCallsHttp › chat invitations need the policy and a PIN, last up to 90 days and can be extended or ended
#[test]
fn chat_invitations() {
    let c = Call::new();
    let chat = || NewTicket { chat: true, pin: Some("4711"), expires_at: now_ms() + 80 * DAY, ..knocking() };
    has(c.ticket(chat()), "switched off");
    c.policy(json!({ "guestChats": "members" }));
    has(c.ticket(NewTicket { pin: None, ..chat() }), "need a PIN");
    let t = c.ticket(chat()).unwrap();
    assert!(t.ticket.is_chat());
    let admit = |t: &CreatedTicket| {
        let keys = call_keys().unwrap();
        let a = c.admit(NewAdmission {
            rights: &[GuestRight::Call, GuestRight::ChatRead, GuestRight::ChatWrite],
            read_from: Some(now_ms()),
            chat: Some(NewChat { group_doc_id: "group", read_prefixes: &["m_", "mg_"], write_prefix: Some("mg_") }),
            expires_at: Some(now_ms() + 80 * DAY),
            ..call_only(t, &keys)
        });
        (keys, a)
    };
    let (invited, a) = admit(&t);
    assert!(a.expires_at > now_ms() + 79 * DAY);
    assert_eq!(c.sign_in(&invited).unwrap().admission_id, a.admission_id);
    // To a meeting: a month at most.
    let (meeting, b) = admit(&c.ticket(knocking()).unwrap());
    assert!(b.expires_at < now_ms() + 31 * DAY);

    let extend = |by: &Member, until: i64| by.t.extend_admission(&a.admission_id, now_ms() + until);
    assert!(extend(&c.karsten, -1000).unwrap() < now_ms());
    c.karsten.push(UD);
    has(c.sign_in(&invited), "expired");
    let renewed = extend(&c.karsten, 200 * DAY).unwrap();
    assert!((now_ms() + 89 * DAY..now_ms() + 90 * DAY).contains(&renewed));
    c.karsten.push(UD);
    assert_eq!(c.sign_in(&invited).unwrap().until, Some(renewed));
    assert_eq!(c.karsten.t.admission(&a.admission_id).unwrap().unwrap().admission.expires_at, renewed);
    c.jane.pull(UD).unwrap();
    assert!(extend(&c.jane, 10 * DAY).unwrap() > now_ms());

    c.policy(json!({ "guestChats": "off" }));
    has(c.sign_in(&invited), "switched off");
    assert!(c.sign_in(&meeting).is_ok());
}

// ---- with the TypeScript implementation on the other side, see interop/guests.cjs

const PIN: &str = "4711 abc";
const PASSWORD: &str = "Sommer Regen 2027";
fn big() -> Vec<u8> {
    (0..300 * 1024).map(|i| (i % 251) as u8).collect()
}

/// Needs Node and a build of MindooDB.
#[test]
#[ignore]
fn guest_from_typescript() {
    let c = Call::new();
    let k = &c.karsten;
    c.policy(json!({ "guestTickets": "members" }));
    let (mail, share) = (format!("mmail_{}", k.grant), format!("mshare_{}", k.grant));
    let group = k.make(&mail, NewDoc { readers: Some(vec![]), ..Default::default() });
    let deposit_key = k.db(&mail).create_deposit_key(&group).unwrap().public_key;
    let (key_id, content_key) = k.t.create_guest_share_key().unwrap();
    let pdf = NewFile { name: "a.pdf", mime_type: "application/pdf", data: b"PDF" };
    let v = values(json!({ "name": "Mappe" }));
    let folder = k.make(&share, NewDoc { key_id: Some(&key_id), values: v, attachments: vec![pdf], ..Default::default() });
    let ticket = |mode, db| NewTicket { pin: Some(PIN), pin_cost: SMALL, ..NewTicket::new(mode, db, "Karsten", now_ms() + DAY) };
    let drop = c.ticket(NewTicket { max_docs: Some(5), remember_days: Some(7), ..ticket(TicketMode::Deposit, &mail) }).unwrap();
    let read = c.ticket(NewTicket { doc_id: Some(&folder), ..ticket(TicketMode::Read, &share) }).unwrap();
    let knock = c.ticket(knocking()).unwrap();

    let link = |mode| GuestLink::new(mode, &c.net.url, T, "Karsten");
    let id_and_key = |t: &CreatedTicket| (t.ticket.ticket_id.clone(), t.private_key.clone().unwrap());
    let (ticket_id, private_key) = id_and_key(&drop);
    let hand_in =
        LinkDeposit { ticket_id, private_key, db_id: mail.clone(), deposit_key: deposit_key.clone(), account_id: None, mailbox_id: None };
    let (ticket_id, private_key) = id_and_key(&read);
    let wrapped_key = Some(WrappedKey::new(&content_key, PASSWORD, SMALL).unwrap());
    let read = LinkRead { ticket_id, private_key, db_id: share.clone(), doc_id: folder, content_key: None, wrapped_key };
    let (ticket_id, private_key) = id_and_key(&knock);
    let gateway_url = "https://media.example.com".into();
    let meet = LinkMeet {
        ticket_id,
        private_key,
        db_id: ROOM.into(),
        lobby_key: deposit_key,
        gateway_url,
        title: None,
        needs_pin: false,
        max_call_ms: None,
    };
    let encode = |l: GuestLink| l.encode().unwrap();
    let info = json!({ "pin": PIN, "password": PASSWORD,
        "upload": encode(GuestLink { deposit: Some(hand_in), remember_days: Some(7), ..link(LinkMode::Upload) }),
        "folder": encode(GuestLink { read: Some(read), ..link(LinkMode::Folder) }),
        "meet": encode(GuestLink { meet: Some(meet), ..link(LinkMode::Meet) }) });

    k.make(ROOM, NewDoc { id: Some("group"), assume_unique_id: true, readers: Some(vec![]), ..Default::default() });
    let say = |id: &str, text: &str, attachments| {
        let values = values(json!({ "text": text }));
        k.make(ROOM, NewDoc { id: Some(id), assume_unique_id: true, group: Some("group"), values, attachments, ..Default::default() })
    };
    say("m_before", "before", vec![]);
    [&mail, &share, ROOM].iter().for_each(|db| k.send(db));

    let (at, stream) = (k.at(ROOM), stream_id());
    let ear = Ear::new(at.listen(&on(&["lobby", "call:c1"], &stream)).unwrap());
    let file = c.net.dir.0.join("info.json");
    std::fs::write(&file, info.to_string()).unwrap();
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../interop/guests.cjs");
    let mut node = std::process::Command::new("node").args([script, "guest"]).arg(&file).spawn().unwrap();

    let e = ear.wait(1);
    let (who, m) = k.t.call_message(&e, now_ms()).unwrap();
    assert_eq!(who, CallSender::Knock(knock.ticket.ticket_id.clone()));
    let v: Value = serde_json::from_slice(&m.payload).unwrap();
    assert_eq!(v["signingKey"], m.signing_key);
    let encryption_key = v["encryptionKey"].as_str().unwrap();
    let a = c.admit(NewAdmission {
        ticket_id: &knock.ticket.ticket_id,
        signing_key: &m.signing_key,
        encryption_key,
        rights: &[GuestRight::Call, GuestRight::ChatRead, GuestRight::ChatWrite, GuestRight::Attachments],
        read_from: Some(now_ms()),
        chat: Some(NewChat { group_doc_id: "group", read_prefixes: &["m_", "mg_"], write_prefix: Some("mg_") }),
        expires_at: Some(now_ms() + DAY),
    });
    {
        let (db, guest) = (k.db(ROOM), Reader::Key { pem: encryption_key.into(), label: "guest".into() });
        let o = ReaderOptions { without_history: true, ..Default::default() };
        db.add_readers(&mut db.get("group").unwrap(), &[guest], &o).unwrap();
    }
    say("m_after", "welcome", vec![NewFile { name: "agenda.txt", mime_type: "text/plain", data: b"agenda" }]);
    k.send(ROOM);
    let own = a.chat.as_ref().unwrap().write_prefix.clone().unwrap();
    let answer = seal_message(encryption_key, json!({ "own": own }).to_string().as_bytes()).unwrap();
    k.t.publish_in_call(&at, "lobby", answer.to_string().as_bytes(), &to("lobby", e.from.as_deref())).unwrap();
    assert!(node.wait().unwrap().success());

    let (who, m) = k.t.call_message(&ear.wait(2), now_ms()).unwrap();
    assert_eq!(who, CallSender::Guest(a.admission_id));
    let mine = String::from_utf8(m.payload).unwrap();
    k.pull_all(ROOM);
    k.pull_all(&mail);
    let has_big = |db: &str, id: &str| {
        let db = k.db(db);
        let doc = db.get(id).unwrap();
        let file = doc.attachments().unwrap().remove(0);
        db.read_attachment(&doc, &file.attachment_id).unwrap() == big()
    };
    assert_eq!(k.read(ROOM, &mine)["text"], "hello (edited)");
    assert!(has_big(ROOM, &mine));
    let prefix = mindoodb_core::guests::deposit_prefix(&drop.ticket.ticket_id);
    let mut left: Vec<(String, Value)> =
        k.ids(&mail).into_iter().filter(|id| id.starts_with(&prefix)).map(|id| (id.clone(), k.read(&mail, &id))).collect();
    left.sort_by_key(|(_, v)| v["type"].to_string());
    assert_eq!((left.len(), &left[0].1["text"], &left[1].1["subject"]), (2, &json!("zwei"), &json!("Größe")));
    assert!(has_big(&mail, &left[1].0));
}

/// Started by `node interop/guests.cjs host`.
#[test]
#[ignore]
fn guest_of_typescript() {
    let info: Value = serde_json::from_slice(&std::fs::read(std::env::var("MDB_GUEST").unwrap()).unwrap()).unwrap();
    let link = |k: &str| GuestLink::decode(info[k].as_str().unwrap()).unwrap();
    let (upload, folder, meet) = (link("upload"), link("folder"), link("meet"));
    let (server, tenant) = (upload.server_url.as_str(), upload.tenant_id.as_str());
    let at = |private_key| At { server, tenant, private_key };

    let (d, device, data) = (upload.deposit.unwrap(), DeviceKey::new(), big());
    let first = GuestSession::sign_in(&at(&d.private_key), PIN, Some(&device)).unwrap();
    assert!(first.remembered_until.unwrap() > now_ms());
    let message =
        GuestMessage { from_name: "Max", from_email: "max@example.org", subject: "Größe", text: "Anbei.", ..Default::default() };
    let file = NewFile { name: "belege.bin", mime_type: "application/octet-stream", data: &data };
    let mail = Deposit { content: DepositContent::Message(message), files: vec![file] };
    assert_eq!(first.deposit(&d.db_id, &d.deposit_key, &mail).unwrap().rejected, []);
    let again = GuestSession::renew(&at(&d.private_key), &device).unwrap();
    let note = DepositContent::Document { kind: "app.note", fields: values(json!({ "text": "zwei" })) };
    let note = Deposit { content: note, files: vec![] };
    assert_eq!(again.deposit(&d.db_id, &d.deposit_key, &note).unwrap().rejected, []);

    let r = folder.read.unwrap();
    let content_key = r.wrapped_key.unwrap().open(PASSWORD).unwrap();
    let doc = GuestSession::sign_in(&at(&r.private_key), PIN, None).unwrap().read(&r.db_id, &r.doc_id, &content_key).unwrap();
    assert_eq!((&doc.values["name"], doc.files[0].1.as_slice()), (&json!("Mappe"), &b"PDF"[..]));

    let (m, keys, stream) = (meet.meet.unwrap(), call_keys().unwrap(), stream_id());
    let lobby = GuestSession::sign_in(&at(&m.private_key), "", None).unwrap().at(&m.db_id);
    let ear = Ear::new(lobby.listen(&on(&[], &stream)).unwrap());
    let knock = json!({ "signingKey": keys.signing_public_pem, "encryptionKey": keys.encryption_public_pem().unwrap() });
    publish(&lobby, &keys, "lobby", knock.to_string().as_bytes(), Some(&stream)).unwrap();
    let answer = open_signed(&ear.wait(1), now_ms()).unwrap();
    let answer = open_message(&keys, &serde_json::from_slice(&answer.payload).unwrap()).unwrap();
    let answer: Value = serde_json::from_slice(&answer).unwrap();

    let admitted = AdmittedGuest::sign_in(server, tenant, &keys).unwrap();
    let mut chat = admitted.chat(&m.db_id, "group", answer["own"].as_str()).unwrap();
    let docs = chat.refresh().unwrap();
    assert_eq!(docs.iter().map(|d| (d.id.as_str(), &d.values["text"])).collect::<Vec<_>>(), [("m_after", &json!("welcome"))]);
    let agenda = chat.attachments("m_after").unwrap().remove(0);
    assert_eq!(chat.read_attachment("m_after", &agenda.attachment_id).unwrap(), b"agenda");
    let file = NewFile { name: "slides.bin", mime_type: "application/octet-stream", data: &data };
    let mine = chat.create("one", &[("text", json!("hello"))], &[file]).unwrap();
    chat.update(&mine, &[("text", json!("hello (edited)"))], &[]).unwrap();
    publish(&admitted.at(&m.db_id), &keys, "call:c1", mine.as_bytes(), None).unwrap();
}
