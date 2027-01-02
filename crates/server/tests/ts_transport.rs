//! The client's side of HTTP: signing in again, pauses, limits and live changes. Ported
//! from HttpTransport, NetworkSync, SyncEvents and TokenExpiryHttp.
use mdb_server::http;
use mindoodb_core::db::NewDoc;
use mindoodb_core::framing::{Message, GET_FORMAT, PUT_FORMAT};
use mindoodb_core::keys::{DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::live::{Event, Listen, News, StoreChange, Subscription};
use mindoodb_core::lock::Mutex;
use mindoodb_core::sync::CompactionStatus;
use mindoodb_core::tenant::Kind;
use mindoodb_core::transfer::{AccessDenied, Class, InvalidToken, Peer, RateLimited, Rejected, SignInRefused, TooLarge};
use mindoodb_core::{clock, now_ms, Entry, HttpClient, Identity};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

#[path = "../../core/tests/common/mod.rs"]
mod common;
#[path = "../../core/tests/common/crew.rs"]
mod crew;
#[path = "common/fake.rs"]
mod fake;
#[path = "common/net.rs"]
mod net;
use common::*;
use fake::*;
use net::*;

const HOUR: i64 = 60 * 60_000;

fn me() -> &'static Identity {
    static ME: OnceLock<Identity> = OnceLock::new();
    ME.get_or_init(|| people().me.unlock(PW).unwrap())
}
fn at(f: &Fake, db: &str) -> HttpClient {
    HttpClient::connect(&f.url, T, db, me()).with_attempts(1)
}
fn until(what: impl Fn() -> bool) {
    let start = Instant::now();
    while !what() {
        assert!(start.elapsed() < Duration::from_secs(20), "waited too long");
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn unique() -> String {
    format!("d{}", mindoodb_core::ids::object_id())
}
/// Entries of about the same size.
fn entries(n: usize) -> Vec<Entry> {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    for i in 0..n {
        db.create_doc(NewDoc { id: Some(&unique()), assume_unique_id: true, values: values(json!({ "n": i })), ..Default::default() })
            .unwrap();
    }
    let store = db.peer(Kind::Docs).unwrap();
    let all = store.get(&store.scan(None, 100).unwrap().entries).unwrap();
    assert_eq!(all.len(), n);
    all
}
fn ids_in(a: &Asked) -> Vec<String> {
    Message::decode(&a.body).unwrap().entries.iter().map(|(m, _)| m["id"].as_str().unwrap().to_string()).collect()
}
/// Takes requests up to `limit` bytes and tells it, or only refuses larger ones.
fn picky(limit: usize, tells: bool) -> Fake {
    Fake::new(move |a| {
        if a.is("server-info") {
            return Some(reply(200, if tells { json!({ "maxJsonRequestBodyBytes": limit }) } else { json!({}) }));
        }
        let ok = a.body.len() <= limit;
        a.is("putEntriesBinary").then(|| {
            if ok {
                reply(200, json!({ "receipts": [], "rejected": [] }))
            } else {
                reply(413, json!({ "error": "too large" }))
            }
        })
    })
}

// ts: HttpTransport › batches putEntries to stay within the advertised server body limit
// ts: HttpTransport › putEntriesBinary partitions batches against the advertised body limit
// ts: HttpTransport › fails clearly when a single entry exceeds the advertised server body limit
// ts: HttpTransport › splits and retries putEntries batches after a 413 response
// ts: HttpTransport › putEntriesBinary sends octet-stream framing with raw payload bytes
#[test]
fn as_much_as_the_server_takes() {
    let all = entries(5);
    let ids: Vec<String> = all.iter().map(|e| e.meta.id.clone()).collect();
    let free = picky(usize::MAX >> 1, true);
    at(&free, "main").put(all.clone()).unwrap();
    let [one] = &free.asked("putEntriesBinary")[..] else { panic!("one request") };
    assert_eq!((one.path.as_str(), one.kind.as_str()), ("/test-tenant/sync/docs/putEntriesBinary", "application/octet-stream"));
    assert_eq!(one.auth, "Bearer token");
    let m = Message::decode(&one.body).unwrap();
    assert_eq!(m.header, json!({ "format": PUT_FORMAT, "tenantId": T, "dbId": "main" }));
    assert!(m.entries.iter().zip(&all).all(|((meta, data), e)| meta["id"] == json!(e.meta.id) && *data == e.data));

    // Room for two.
    let limit = one.body.len() / 2;
    let two = picky(limit, true);
    let c = at(&two, "main");
    c.put(all.clone()).unwrap();
    c.put(all[..2].to_vec()).unwrap();
    let sent = two.asked("putEntriesBinary");
    assert_eq!(sent.iter().map(|a| ids_in(a).len()).collect::<Vec<_>>(), [2, 2, 1, 2]);
    assert!(sent.iter().all(|a| a.body.len() <= limit));
    assert_eq!(sent[..3].iter().flat_map(ids_in).collect::<Vec<_>>(), ids);
    assert_eq!(two.count("server-info"), 1);

    let e = at(&picky(100, true), "main").put(all.clone()).err().unwrap();
    assert_eq!(e.downcast_ref::<TooLarge>().unwrap().0, format!("Single entry {} exceeds remote request body limit of 100 bytes", ids[0]));

    // It finds out.
    let quiet = picky(limit, false);
    at(&quiet, "main").put(all.clone()).unwrap();
    assert_eq!(quiet.asked("putEntriesBinary").iter().map(|a| ids_in(a).len()).collect::<Vec<_>>(), [5, 3, 2, 1, 2]);
    let small = picky(100, false);
    assert!(at(&small, "main").put(all[..1].to_vec()).err().unwrap().is::<TooLarge>());
    assert_eq!(small.count("putEntriesBinary"), 1);
}

// ts: HttpTransport › does not retry 429 responses
// ts: HttpTransport › captures Retry-After metadata for 429 responses
// ts: HttpTransport › a 429 in one database holds back the others on that server
#[test]
fn a_busy_server() {
    let f = Fake::new(|a| {
        let busy = a.is("hasEntries") && a.json()["dbId"] == "busy";
        let r = if busy { reply(429, json!({ "error": "slow down" })).with("retry-after", "1") } else { reply(200, json!({ "ids": [] })) };
        a.is("hasEntries").then_some(r)
    });
    let e = at(&f, "busy").with_attempts(3).has(&[]).err().unwrap();
    let paused = Instant::now();
    let e = e.downcast_ref::<RateLimited>().unwrap();
    assert_eq!((e.wait, e.message.contains("slow down")), (Some(Duration::from_secs(1)), true));
    assert_eq!(f.count("hasEntries"), 1);
    at(&f, "calm").has(&[]).unwrap();
    assert!(paused.elapsed() >= Duration::from_millis(900));
}

// ts: HttpTransport › requests to one server queue instead of bursting past the gate
#[test]
fn not_all_at_once() {
    let (now, most) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (n, m) = (now.clone(), most.clone());
    let f = Fake::new(move |a| {
        a.is("hasEntries").then(|| {
            m.fetch_max(n.fetch_add(1, SeqCst) + 1, SeqCst);
            std::thread::sleep(Duration::from_millis(40));
            n.fetch_sub(1, SeqCst);
            reply(200, json!({ "ids": [] }))
        })
    });
    std::thread::scope(|s| {
        (0..20).for_each(|i| {
            _ = s.spawn({
                let c = at(&f, &format!("db{i}"));
                move || c.has(&[]).unwrap()
            })
        })
    });
    assert_eq!((f.count("hasEntries"), most.load(SeqCst), f.count("auth/challenge")), (20, 6, 1));
}

/// Nothing gets lost in a moment of trouble, but a decision stands.
#[test]
fn asks_again() {
    let left = Arc::new(AtomicUsize::new(1));
    let l = left.clone();
    let f = Fake::new(move |a| {
        a.is("hasEntries").then(|| match l.try_update(SeqCst, SeqCst, |n| n.checked_sub(1)) {
            Ok(_) => reply(503, json!({ "error": "restarting" })),
            Err(_) => reply(200, json!({ "ids": [] })),
        })
    });
    at(&f, "main").with_attempts(3).has(&[]).unwrap();
    assert_eq!(f.count("hasEntries"), 2);
    left.store(1, SeqCst);
    assert!(why(at(&f, "main").has(&[])).contains("restarting"));
    let e = why(at(&f, "main").with_attempts(3).bloom());
    assert!(e.contains("Not found") && f.count("getIdBloomSummary") == 1, "{e}");
}

// ts: HttpTransport › getEntriesBinary decodes the framed response into a session batch
// ts: NetworkSync › should fetch only payloads for entries the client just scanned
// ts: NetworkSync › two concurrent fetches of the same scanned entries both succeed
#[test]
fn only_what_is_not_known() {
    let net = Net::new();
    let f = Fake::before(&net.url, |_| None);
    let c = at(&f, "main");
    let all = entries(3);
    assert_eq!(c.put(all.clone()).unwrap().receipts.len(), 3);
    let metas = c.scan(None, 2).unwrap().entries;
    let same = |a: &[Entry], b: &[Entry]| {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.meta.id == b.meta.id && a.data == b.data && a.meta.doc_id == b.meta.doc_id)
    };
    assert!(same(&c.get(&metas).unwrap(), &all[..2]));
    let id = &all[2].meta.id;
    let full = c.entries(&[id, "unknown"]).unwrap();
    assert!(same(&full, &all[2..]) && full[0].meta.created_at == all[2].meta.created_at && full[0].verify().is_ok());
    let sent: Vec<(Value, Value)> =
        f.asked("getEntriesBinary").iter().map(|a| (a.json()["ids"].clone(), a.json()["payloadOnly"].clone())).collect();
    assert_eq!(sent, [(json!([metas[0].id, metas[1].id]), json!(true)), (json!([id, "unknown"]), json!(false))]);
    std::thread::scope(|s| {
        let both = [0, 1].map(|_| s.spawn(|| c.get(&metas).unwrap()));
        both.into_iter().for_each(|b| assert!(same(&b.join().unwrap(), &all[..2])));
    });
}

// ts: HttpTransport › getEntriesBinary rejects a response with an unknown format tag
#[test]
fn another_format() {
    let body = Message { header: json!({ "format": "mdb-entries-v9", "wrappedSessionKey": "" }), entries: vec![] }.encode().unwrap();
    let f = Fake::new(move |a| {
        a.is("getEntriesBinary").then(|| Reply { status: 200, headers: vec![], parts: vec![body.clone()], hold: false })
    });
    let e = why(at(&f, "main").entries(&["a"]));
    assert!(e.contains("mdb-entries-v9") && !e.contains(GET_FORMAT), "{e}");
}

// ts: HttpTransport › keeps the server's own error type on a 403
// ts: HttpTransport › falls back to USER_REVOKED on a 403 from a server that sends no type
// ts: HttpTransport › ignores an error type it does not know
// ts: HttpTransport › still maps a 401 to INVALID_TOKEN regardless of the type field
// ts: NetworkSync › should fail after a single retry when invalid token persists
#[test]
fn what_a_refusal_means() {
    let refused = |status: u16, kind: Value| {
        let f = Fake::new(move |a| a.is("hasEntries").then(|| reply(status, json!({ "error": "no", "type": kind }))));
        let e = at(&f, "main").with_attempts(3).has(&[]).err().unwrap();
        (e, f.count("hasEntries"), f.count("auth/authenticate"))
    };
    let (e, asked, _) = refused(403, json!("ACCESS_DENIED"));
    assert!(e.is::<AccessDenied>() && asked == 1);
    for kind in [Value::Null, json!("TOTALLY_MADE_UP"), json!("USER_REVOKED")] {
        assert!(refused(403, kind).0.is::<SignInRefused>());
    }
    for kind in [Value::Null, json!("ACCESS_DENIED")] {
        let (e, asked, signed_in) = refused(401, kind);
        assert!(e.is::<InvalidToken>() && e.to_string().contains("no"));
        assert_eq!((asked, signed_in), (2, 2));
    }
}

// ts: HttpTransport › carries a known rejection class through
// ts: HttpTransport › reads an omitted class as signature, which is all an older server could mean
// ts: HttpTransport › drops an unknown class rather than passing it on
#[test]
fn why_an_entry_was_refused() {
    let e = &entries(1)[0];
    let refused = |more: Value| {
        let mut r = json!({ "id": e.meta.id, "reason": "because" });
        r.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let f = Fake::new(move |a| {
            a.is("putEntriesBinary").then(|| reply(200, json!({ "receipts": [], "rejected": [r, { "id": "other", "reason": "x" }] })))
        });
        at(&f, "main").put(vec![e.clone()]).unwrap().rejected
    };
    for (sent, class) in [
        (json!({ "rejectionClass": "policy" }), Class::Policy),
        (json!({}), Class::Signature),
        (json!({ "rejectionClass": "new" }), Class::Signature),
    ] {
        assert_eq!(refused(sent), [Rejected { id: e.meta.id.clone(), reason: "because".into(), class }]);
    }
}

// ts: NetworkSync › should cache authentication token
// ts: NetworkSync › should re-authenticate after token clear
// ts: NetworkSync › should reuse one authentication across store instances for the same tenant identity
// ts: NetworkSync › a store that joined another store's authentication authenticates again once that token expires
#[test]
fn one_sign_in_for_all() {
    let net = Net::new();
    let f = Fake::before(&net.url, |_| None);
    let signed_in = || {
        let n = (f.count("auth/challenge"), f.count("auth/authenticate"));
        f.forget();
        assert_eq!(n.0, n.1);
        n.0
    };
    let (a, b) = (at(&f, "main"), at(&f, "notes").of(Kind::Attachments));
    std::thread::scope(|s| [&a, &b].map(|c| _ = s.spawn(|| c.head().unwrap())));
    a.head().unwrap();
    assert_eq!(signed_in(), 1);
    b.sign_out();
    a.head().unwrap();
    b.head().unwrap();
    assert_eq!(signed_in(), 1);
    // Another person, or another device of the same one, has a sign-in of its own.
    HttpClient::connect(&f.url, T, "main", admin()).head().unwrap();
    assert_eq!(signed_in(), 1);
    // `login` is there to find out whether it works.
    HttpClient::login(&f.url, T, "main", me()).unwrap();
    assert_eq!(signed_in(), 1);
    b.head().unwrap();
    assert_eq!(signed_in(), 0);
    clock::fix(Some(now_ms() + 2 * HOUR));
    b.head().unwrap();
    clock::fix(None);
    assert_eq!(signed_in(), 1);
    a.head().unwrap();
    assert_eq!(signed_in(), 0);
}

/// Refuses the first token.
fn forgetful(net: &Net) -> Fake {
    let first = OnceLock::new();
    Fake::before(&net.url, move |a| {
        let old = a.is("getStoreHead") && *first.get_or_init(|| a.auth.clone()) == a.auth;
        // Both are on their way before the first answer comes.
        old.then(|| std::thread::sleep(Duration::from_millis(100)));
        old.then(|| reply(401, json!({ "error": "Invalid or expired token" })))
    })
}
// ts: NetworkSync › should transparently re-authenticate once after invalid token
// ts: NetworkSync › should share a single re-authentication across parallel invalid-token retries
#[test]
fn signs_in_again() {
    let net = Net::new();
    let f = forgetful(&net);
    // Tokens of the same second are the same.
    let c = at(&f, "main");
    c.capabilities().unwrap();
    std::thread::sleep(Duration::from_millis(1100));
    std::thread::scope(|s| (0..2).for_each(|_| _ = s.spawn(|| c.head().unwrap())));
    assert_eq!((f.count("auth/authenticate"), f.count("getStoreHead")), (2, 4));
}

// ts: TokenExpiryHttp › stores that shared one sign-in sign in again after the token expired
#[test]
fn a_server_that_forgot_the_sign_in() {
    let net = Net::with(http::Options { token_ms: 3000, ..Default::default() });
    let jane = net.join("jane");
    // The clock of this device is behind, so it learns only from the server.
    clock::fix(Some(now_ms() - HOUR));
    let sync = || {
        for db in ["notes", UD] {
            jane.db(db).push_to(&HttpClient::connect(&net.url, T, db, &jane.key), &Default::default()).unwrap();
        }
    };
    let id = jane.make("notes", NewDoc { values: values(json!({ "title": "before" })), ..Default::default() });
    sync();
    std::thread::sleep(Duration::from_millis(4100));
    let mut doc = jane.db("notes").get(&id).unwrap();
    jane.db("notes").edit(&mut doc, |d| d.set("title", json!("after"))).unwrap();
    sync();
    let c = HttpClient::connect(&net.url, T, "notes", &jane.key);
    jane.db("notes").pull_from(&c, &Default::default()).unwrap();
    clock::fix(None);
    assert_eq!(jane.on_server("notes", &id), jane.entries("notes", &id));
}

fn can(v: Value) -> impl Fn(&Asked) -> Option<Reply> + Send + Sync + 'static {
    move |a| a.is("capabilities").then(|| reply(200, json!({ "capabilities": v })))
}
// ts: NetworkSync › should coalesce concurrent capability fetches
// ts: NetworkSync › shares capabilities across store instances only when the transport identity is known
// ts: NetworkSync › should return fallback compaction status when remote does not expose it
#[test]
fn what_a_server_can_do() {
    let f = Fake::new(can(json!({ "protocolVersion": "sync-v5" })));
    let (a, b) = (at(&f, "main"), at(&f, "main"));
    std::thread::scope(|s| [&a, &b].map(|c| _ = s.spawn(|| assert_eq!(c.capabilities().unwrap().protocol_version, "sync-v5"))));
    assert_eq!(f.count("capabilities"), 1);
    for other in [at(&f, "main").of(Kind::Attachments), at(&f, "a b"), HttpClient::connect(&f.url, T, "main", admin())] {
        other.capabilities().unwrap();
    }
    assert_eq!((f.count("capabilities"), f.asked("capabilities")[2].path.as_str()), (4, "/test-tenant/sync/docs/capabilities?dbId=a%20b"));
    assert_eq!(a.compaction_status().unwrap(), CompactionStatus::default());
    assert_eq!(f.count("getCompactionStatus"), 0);
    let net = Net::new();
    assert!(!net.at(me(), "main").compaction_status().unwrap().enabled);
}

// ts: NetworkSync › silently omits entries whose decryptionKeyId is revoked on pull
// ts: NetworkSync › rejects a push carrying a revoked decryptionKeyId
// ts: NetworkSync › never blacklists the directory store (its policy must always sync)
#[test]
fn a_key_that_was_taken_away() {
    let net = Net::new();
    let jane = net.join("jane");
    let make = |key_id| {
        jane.make(
            "main",
            NewDoc { key_id, id: Some(&unique()), values: values(json!({ "a": 1 })), assume_unique_id: true, ..Default::default() },
        )
    };
    let (keep, gone) = (make(Some(PUBLIC_INFOS_KEY)), make(None));
    jane.push("main");
    let c = jane.at("main");
    let metas = c.new_entries(&[]).unwrap();
    assert_eq!(metas.len(), 2);
    let hash = net.host.grants(&jane.name).unwrap()[0].1["username_hash"].clone();
    let fields = [
        ("form", json!("accesscontrol")),
        ("type", json!("keydistribution")),
        ("keyId", json!(DEFAULT_KEY)),
        ("pullfrom_users_hashes", json!([hash])),
    ];
    write_as_admin(&net.host, "acl_keydistribution_1", &fields);
    net.push_directory();

    let docs = |all: Vec<mindoodb_core::EntryMeta>| all.into_iter().map(|m| m.doc_id).collect::<Vec<_>>();
    assert_eq!(docs(c.new_entries(&[]).unwrap()), [keep.as_str()]);
    let ids: Vec<&str> = metas.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(docs(c.entries(&ids).unwrap().into_iter().map(|e| e.meta).collect()), [keep.as_str()]);
    for m in &metas {
        assert_eq!(c.entry_meta(&m.id).unwrap().is_some(), m.doc_id == keep, "{gone}");
    }
    let (_, refused) = (make(Some(PUBLIC_INFOS_KEY)), make(None));
    let out = jane.push("main");
    // The server does not say that it has the first one, so that is offered again.
    assert_eq!(out.transferred, 1);
    assert!(!out.rejected.is_empty());
    assert!(out.rejected.iter().all(|r| r.class == Class::RevokedKey && r.reason.contains("revoked decryptionKeyId")));
    assert_eq!(jane.on_server("main", &refused), 0);

    let hidden = net
        .host
        .open_db("directory")
        .unwrap()
        .create_doc(NewDoc {
            key_id: Some(DEFAULT_KEY),
            signer: Some(admin()),
            values: values(json!({ "form": "note" })),
            ..Default::default()
        })
        .unwrap();
    net.push_directory();
    assert!(jane.on_server("directory", &hidden.id) > 0);
}

// ---- live changes

fn change(db: &str, kind: &str, epoch: Option<&str>, max_receipt_order: Option<i64>) -> Event {
    Event::Change(StoreChange {
        tenant_id: None,
        db_id: db.into(),
        store_kind: kind.into(),
        epoch: epoch.map(String::from),
        max_receipt_order,
    })
}
fn streaming(parts: &'static [&'static str]) -> Fake {
    Fake::new(move |a| a.is("events").then(|| events(parts)))
}
// ts: SyncEvents › parses change events, ignores heartbeats and unknown events
// ts: SyncEvents › reports the open stream before the first event
// ts: SyncEvents › ignores malformed change payloads instead of failing the stream
#[test]
fn reads_the_stream() {
    let heard = |f: &Fake| at(f, "contacts").listen(&Listen::default()).unwrap().filter(|e| *e != Event::Idle).collect::<Vec<_>>();
    let f = streaming(&[
        "event: hello\ndata: {\"protocolVersion\":\"sync-v5\"}\n\n",
        ": heartbeat\n\n",
        "event: change\ndata: {\"dbId\":\"contacts\",\"storeKind\":\"docs\",\"epoch\":\"e1\",\"maxReceiptOrder\":5}\n\n",
        "event: something-else\ndata: {\"dbId\":\"other\"}\n\n",
        "event:change\ndata:{\"dbId\":\"contacts\",",
        "\"storeKind\":\"docs\",\ndata: \"maxReceiptOrder\":6}\n\n",
    ]);
    assert_eq!(heard(&f), [Event::Open, change("contacts", "docs", Some("e1"), Some(5)), change("contacts", "docs", None, Some(6))]);
    let [a] = &f.asked("events")[..] else { panic!("one request") };
    assert_eq!(
        (a.path.as_str(), a.accept.as_str(), a.auth.as_str()),
        ("/test-tenant/sync/docs/events?dbId=contacts", "text/event-stream", "Bearer token")
    );
    let f = streaming(&[
        "event: change\ndata: {not-json\n\n",
        "event: change\ndata: {\"storeKind\":\"docs\"}\n\n",
        "event: change\ndata: {\"dbId\":\"contacts\",\"storeKind\":\"docs\"}\n\n",
    ]);
    assert_eq!(heard(&f), [change("contacts", "docs", None, None)]);
}

// ts: SyncEvents › does not report an open stream on a failed subscribe
// ts: SyncEvents › rejects with INVALID_TOKEN on a 401 response
// ts: SyncEvents › treats environments without response streaming as unsupported
#[test]
fn no_stream() {
    let f = Fake::new(|a| a.is("events").then(|| reply(401, json!({ "error": "Unauthorized" }))));
    assert!(at(&f, "main").listen(&Listen::default()).err().unwrap().is::<InvalidToken>());
    let f = Fake::new(|a| a.is("events").then(|| reply(200, json!({}))));
    assert!(why(at(&f, "main").listen(&Listen::default()).map(|_| ())).contains("streaming"));
}

/// What a subscription reports.
struct Ear(Arc<Mutex<Vec<News>>>, Option<Subscription>);
impl Ear {
    fn new(c: &HttpClient) -> Self {
        let heard = Arc::new(Mutex::new(vec![]));
        let h = heard.clone();
        Self(heard, Some(c.subscribe(&Listen::default(), move |n| h.lock().unwrap().push(n))))
    }
    fn all(&self) -> Vec<News> {
        self.0.lock().unwrap().clone()
    }
    fn changes(&self) -> usize {
        self.all().iter().filter(|n| matches!(n, News::Change(_))).count()
    }
    fn connected(&self) -> usize {
        self.all().iter().filter(|n| **n == News::Connected).count()
    }
}

// ts: NetworkSync › should forward change events from the transport and stop on unsubscribe
// ts: SyncEvents › delivers published events to all subscribers
// ts: SyncEvents › unsubscribe stops delivery and updates listenerCount
// ts: SyncEvents › a throwing subscriber never affects the publisher or other subscribers
// ts: SyncEvents › resolves quietly when the caller aborts mid-stream
#[test]
fn hears_of_changes() {
    let net = Net::new();
    let c = net.at(me(), "main");
    let write = |n: usize| assert_eq!(c.put(entries(n)).unwrap().rejected, []);
    let (mut a, b) = (Ear::new(&c), Ear::new(&c));
    let broken = c.subscribe(&Listen::default(), |n| assert!(!matches!(n, News::Change(_)), "this subscriber is broken"));
    until(|| a.connected() == 1 && b.connected() == 1 && net.server.listeners() == 3);
    write(1);
    until(|| a.changes() == 1 && b.changes() == 1);
    let News::Change(heard) = &a.all()[1] else { panic!("{:?}", a.all()) };
    assert_eq!((heard.db_id.as_str(), heard.store_kind.as_str()), ("main", "docs"));
    assert_eq!(heard.max_receipt_order, Some(c.head().unwrap().max_receipt_order));
    drop((a.1.take(), broken));
    write(1);
    until(|| b.changes() == 2 && net.server.listeners() == 1);
    assert_eq!((a.all().len(), b.all().len()), (2, 3));
}

// ts: NetworkSync › should report every (re)connect so callers can catch up on missed changes
#[test]
fn connects_again() {
    let n = AtomicUsize::new(0);
    let caps = can(json!({ "supportsChangeEvents": true }));
    let f = Fake::new(move |a| {
        let hold = a.is("events") && n.fetch_add(1, SeqCst) > 0;
        caps(a).or_else(|| a.is("events").then(|| Reply { hold, ..events(&["event: hello\ndata: {}\n\n"]) }))
    });
    let ear = Ear::new(&at(&f, "main"));
    until(|| ear.connected() == 2);
    assert_eq!((ear.all(), f.count("events")), (vec![News::Connected, News::Lost, News::Connected], 2));
}

// ts: NetworkSync › should silently disable the subscription when change events are unsupported
#[test]
fn a_server_without_streams() {
    let f = Fake::new(can(json!({})));
    let ear = Ear::new(&at(&f, "main"));
    until(|| !ear.all().is_empty());
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!((ear.all(), f.count("events")), (vec![News::Unavailable], 0));
}

// ---- what only newer servers can do

// ts: Materialization › v3 client → old server (no materialization support) → clear error
// ts: Materialization › client attachment planner delegates to transport when remote support exists
#[test]
fn servers_without_plans() {
    let old = Fake::new(can(json!({ "protocolVersion": "sync-v3" })));
    let c = at(&old, "main");
    let e = c.needed().err().unwrap().to_string();
    assert!(e.contains("does not support required batch materialization planning protocol"), "{e}");
    let e = c.plan_attachment("chunk-1", 1000, 100, 200).err().unwrap().to_string();
    assert!(e.contains("does not support required attachment read planning protocol"), "{e}");
    assert_eq!(old.count("findEntries") + old.count("plan"), 0);

    let plan = json!({ "attachmentSize": 1000, "startByte": 100, "endByteExclusive": 200, "offsetInFirstChunk": 100,
        "chunkPlans": [{ "id": "chunk-1", "startByte": 0, "endByteExclusive": 256, "originalSize": 256 }] });
    let answer = plan.clone();
    let new = Fake::new(move |a| {
        if a.is("planAttachmentReadByWalkingMetadata") {
            return Some(reply(200, json!({ "plan": answer })));
        }
        a.is("capabilities").then(|| reply(200, json!({ "capabilities": { "supportsAttachmentReadPlanning": true } })))
    });
    let found = at(&new, "main").plan_attachment("chunk-1", 1000, 100, 200).unwrap();
    assert_eq!(serde_json::to_value(found).unwrap(), plan);
}

// ts: Materialization › capabilities correctly report v3 protocol with materialization support
#[test]
fn plans_of_a_server() {
    use mindoodb_core::transfer::Options;
    let net = Net::new();
    let jane = net.join("jane");
    let c = jane.at("main");
    let can = c.capabilities().unwrap();
    assert!(can.supports_batch_materialization_planning && can.supports_attachment_read_planning);
    assert_eq!(can.protocol_version, "sync-v5");

    let db = jane.db("main").with_chunk_bytes(128).with_snapshots(mindoodb_core::doc::Snapshots { min_changes: 5, cooldown_ms: 0 });
    let mut doc = db.create(None, &[("n", json!(0))]).unwrap();
    for n in 1..12 {
        db.change(&mut doc, &[("n", json!(n))]).unwrap();
    }
    db.edit(&mut doc, |d| d.add_attachment("a.bin", "application/octet-stream", &[7u8; 1000][..]).map(|_| ())).unwrap();
    let gone = db.create(None, &[]).unwrap().id;
    db.delete(&gone).unwrap();
    jane.push("main");
    jane.push_files("main");
    let files = jane.files_at("main");
    let file = doc.attachments().unwrap().pop().unwrap();
    let p = files.plan_attachment(&file.last_chunk_id, 1000, 200, 300).unwrap();
    assert_eq!(p.chunk_plans.iter().map(|c| (c.start_byte, c.end_byte_exclusive)).collect::<Vec<_>>(), [(128, 256), (256, 384)]);
    assert_eq!(p.offset_in_first_chunk, 72);
    assert!(files.plan_attachment(&file.last_chunk_id, 1000, 200, 1001).is_err());
    assert!(files.plan_attachment("nothing", 1000, 0, 10).is_err());

    // Only what the present state needs.
    let bob = net.join("bob");
    let (c, copy) = (bob.at("main"), bob.db("main"));
    let o = Options { latest_only: true, ..Default::default() };
    let out = copy.pull_from(&c, &o).unwrap();
    let (few, many) = (copy.store().count().unwrap(), db.store().count().unwrap());
    assert!(few < many && out.transferred == few as usize, "{few} of {many}");
    assert_eq!(copy.get(&doc.id).unwrap().to_json().unwrap(), db.get(&doc.id).unwrap().to_json().unwrap());
    assert!(copy.get(&gone).is_err());
    copy.pull_from(&c, &Default::default()).unwrap();
    assert_eq!(copy.store().count().unwrap(), many);
}

/// Whoever lost their access hears nothing more, also on a stream that was open before.
#[test]
fn a_removed_device_stops_listening() {
    let net = Net::new();
    let (jane, bob) = (net.join("jane"), net.join("bob"));
    let listen = |m: &Member| {
        let mut events = m.at("main").listen(&Listen::default()).unwrap();
        assert_eq!(events.next(), Some(Event::Open));
        events
    };
    let (of_jane, mut of_bob) = (listen(&jane), listen(&bob));
    until(|| net.server.listeners() == 2);
    net.host.revoke_user(admin(), &jane.name, None).unwrap();
    net.push_directory();
    until(|| net.server.listeners() == 1);
    // Her stream is over, his goes on.
    assert!(!of_jane.into_iter().any(|e| matches!(e, Event::Change(c) if c.db_id == "main")));
    bob.make("main", mail(&bob.name, "Hello"));
    bob.push("main");
    assert!(of_bob.any(|e| matches!(e, Event::Change(c) if c.db_id == "main")));
    assert!(jane.t.id() == T && net.server.listeners() == 1);
}

/// Sends the head of an upload, then `n` times 16 KB and the end. Returns the answer.
fn upload(net: &Net, head: &str, n: usize, end: &str) -> std::io::Result<String> {
    let mut s = TcpStream::connect(net.url.trim_start_matches("http://"))?;
    s.set_read_timeout(Some(Duration::from_secs(60)))?;
    write!(
        s,
        "POST /{T}/sync/docs/putEntriesBinary HTTP/1.1\r\nhost: x\r\nauthorization: Bearer old\r\nconnection: close\r\n{head}\r\n\r\n"
    )?;
    let chunked = head.contains("chunked");
    for _ in 0..n {
        if chunked {
            s.write_all(b"4000\r\n")?;
        }
        s.write_all(&[b'x'; 16 * 1024])?;
        if chunked {
            s.write_all(b"\r\n")?;
        }
        // Like a network, so that the answer could come in between.
        std::thread::sleep(Duration::from_millis(1));
    }
    s.write_all(end.as_bytes())?;
    let mut answer = String::new();
    s.read_to_string(&mut answer)?;
    Ok(answer)
}

/// The server refuses an upload without reading it, and the client still learns why: after 401 it signs in again.
#[test]
fn a_refusal_arrives_during_an_upload() {
    let net = Net::new();
    for _ in 0..5 {
        let answer = upload(&net, &format!("content-length: {}", 64 * 16 * 1024), 64, "").unwrap();
        assert!(answer.starts_with("HTTP/1.1 401 "), "{answer}");
    }
    let answer = upload(&net, "transfer-encoding: chunked", 64, "0\r\n\r\n").unwrap();
    assert!(answer.starts_with("HTTP/1.1 401 "), "{answer}");
    // Whoever waits to be asked for the body is not asked.
    let answer = upload(&net, "content-length: 1000000\r\nexpect: 100-continue", 0, "").unwrap();
    assert!(answer.starts_with("HTTP/1.1 401 "), "{answer}");
    // More than any request may have is not read to the end.
    assert!(upload(&net, "transfer-encoding: chunked", 4096, "0\r\n\r\n").is_err());

    let jane = net.join("jane");
    let at = jane.at("main").with_attempts(1);
    for _ in 0..5 {
        let noise: Vec<u8> = (0..500).flat_map(|_| mindoodb_core::crypto::random::<4096>()).collect();
        jane.make("main", NewDoc { values: values(json!({ "text": mindoodb_core::crypto::b64(&noise) })), ..Default::default() });
        // Ends all sign-ins of the tenant, like a restart.
        for kind in ["file", "sqlite"] {
            net.server.hub.set_store_type(T, kind).unwrap();
        }
        let out = jane.db("main").push_to(&at, &Default::default()).unwrap();
        assert_eq!((out.transferred, reasons(&out)), (1, vec![]));
    }
}
