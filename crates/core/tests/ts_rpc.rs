//! Direct connections between two devices, within one process. Ported from
//! IrohPeerSyncGuards, IrohNetworkTransport, IrohRpcArrayArgs and IrohMultiStream.
use anyhow::{anyhow, Result};
use mindoodb_core::lock::Mutex;
use mindoodb_core::rpc::loopback::Loopback;
use mindoodb_core::rpc::*;
use mindoodb_core::tenant::Kind;
use mindoodb_core::transfer::Peer;
use mindoodb_core::{Entry, Store};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc::channel;
use std::sync::Arc;
use std::time::Duration;

mod common;
use common::*;

/// Two devices; the second one answers.
fn pair(handler: impl Fn(&Call) -> Result<Value> + Send + Sync + 'static, o: Listening) -> (Arc<Loopback>, Arc<Loopback>) {
    let (a, b) = (Arc::new(Loopback::default()), Arc::new(Loopback::default()));
    let to = b.clone();
    std::thread::spawn(move || listen(&*to, Arc::new(move |c: &Call| handler(c).map(Reply::Value)), o));
    (a, b)
}
fn peer(a: &Arc<Loopback>, b: &Loopback, db: &str, kind: Kind) -> PeerStore {
    PeerStore::new(a.clone(), &b.ticket().unwrap(), T, db, kind)
}
/// The entries of one document.
fn entries() -> Vec<Entry> {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let id = db.create(None, &[("a", json!(1))]).unwrap().id;
    let all = db.store().doc_entries(&id).unwrap();
    all
}
fn store_of(entries: &[Entry]) -> Arc<Mutex<Store>> {
    let mut s = Store::in_memory().unwrap();
    s.put(entries).unwrap();
    Arc::new(Mutex::new(s))
}
fn ids(s: &Mutex<Store>) -> Vec<String> {
    s.lock().unwrap().all_ids().unwrap()
}
fn serves(s: &Arc<Mutex<Store>>) -> impl Fn(&Call) -> Result<Value> + Send + Sync + 'static {
    let s = s.clone();
    move |c| answer_for_store(c, "main", &s, &*s, &STORE_METHODS)
}
fn all_ids(p: &PeerStore) -> Result<Value> {
    p.call("getAllIds", json!([]))
}

// ts: IrohPeerSyncGuards › the peer store names the replica it is talking about
// ts: IrohPeerSyncGuards › the handler learns which peer is calling
#[test]
fn what_a_call_says() {
    let (tx, rx) = channel();
    let says = move |c: &Call| {
        tx.send((c.method.to_string(), c.scope.clone(), c.peer.map(String::from))).unwrap();
        Ok(json!([]))
    };
    let (a, b) = pair(says, Default::default());
    all_ids(&peer(&a, &b, "app", Kind::Docs)).unwrap();
    let scope = Scope { tenant_id: Some(T.into()), db_id: Some("app".into()), store_kind: Some("docs".into()) };
    assert_eq!(rx.recv().unwrap(), ("store.getAllIds".into(), scope, Some(a.id().into())));
}

// ts: IrohPeerSyncGuards › the scan cursor is keyed on the endpoint id, not on a ticket
#[test]
fn name_of_a_peer() {
    let (a, b) = (Arc::new(Loopback::default()), Loopback::default());
    let name = |address: &str| PeerStore::new(a.clone(), address, T, "db", Kind::Docs).identity().unwrap();
    let id = b.id();
    assert_eq!(name(id), format!("iroh:{id}:db:docs"));
    for same in [format!("iroh:{id}"), b.ticket().unwrap(), format!("iroh:{}", b.ticket().unwrap())] {
        assert_eq!(name(&same), name(id));
    }
}

// ts: IrohPeerSyncGuards › a listener routes each caller to the replica its ctx names
#[test]
fn the_right_store() {
    let all = entries();
    let (docs, files) = (store_of(&all[..1]), store_of(&all[1..]));
    let (d, f) = (docs.clone(), files.clone());
    let route = move |c: &Call| {
        let s = match (c.scope.tenant_id.as_deref(), c.scope.db_id.as_deref(), c.scope.store_kind.as_deref()) {
            (Some(T), Some("main"), Some("docs")) => &d,
            (Some(T), Some("main"), Some("attachments")) => &f,
            _ => return Err(anyhow!("No such replica")),
        };
        answer_for_store(c, "main", s, &**s, &STORE_METHODS)
    };
    let (a, b) = pair(route, Default::default());
    assert_eq!(all_ids(&peer(&a, &b, "main", Kind::Docs)).unwrap(), json!(ids(&docs)));
    assert_eq!(all_ids(&peer(&a, &b, "main", Kind::Attachments)).unwrap(), json!(ids(&files)));
    assert_eq!(all_ids(&peer(&a, &b, "not-here", Kind::Docs)).unwrap_err().to_string(), "No such replica");
}

// ts: IrohPeerSyncGuards › an unauthorized peer is dropped before any RPC runs
// ts: IrohPeerSyncGuards › an authorized peer is served
#[test]
fn who_may_connect() {
    let (all, served) = (entries(), Arc::new(AtomicUsize::new(0)));
    let (store, n) = (store_of(&all), served.clone());
    let answer = serves(&store);
    let friend = Arc::new(Mutex::new(String::new()));
    let known = friend.clone();
    let authorize: Option<Box<Authorize>> = Some(Box::new(move |id| id == Some(known.lock().unwrap().as_str())));
    let count = move |c: &Call| {
        n.fetch_add(1, SeqCst);
        answer(c)
    };
    let (a, b) = pair(count, Listening { authorize, ..Default::default() });
    let p = peer(&a, &b, "main", Kind::Docs);
    assert!(all_ids(&p).is_err());
    assert_eq!(served.load(SeqCst), 0);
    *friend.lock().unwrap() = a.id().into();
    assert_eq!(all_ids(&p).unwrap(), json!(ids(&store)));
    assert_eq!(served.load(SeqCst), 1);
}

#[test]
fn only_so_many_at_a_time() {
    let (tx, rx) = channel::<()>();
    let rx = Mutex::new(rx);
    let started = Arc::new(AtomicUsize::new(0));
    let n = started.clone();
    let wait = move |_: &Call| {
        n.fetch_add(1, SeqCst);
        rx.lock().unwrap().recv()?;
        Ok(json!([]))
    };
    let (a, b) = pair(wait, Listening { per_peer: 1, ..Default::default() });
    let p = Arc::new(peer(&a, &b, "main", Kind::Docs));
    let first = std::thread::spawn({
        let p = p.clone();
        move || all_ids(&p)
    });
    while started.load(SeqCst) == 0 {
        std::thread::yield_now();
    }
    assert!(all_ids(&p).is_err());
    tx.send(()).unwrap();
    first.join().unwrap().unwrap();
}

// ts: IrohPeerSyncGuards › the store handler only dispatches sync methods
// ts: IrohPeerSyncGuards › a narrowed allowlist can refuse writes
#[test]
fn what_a_store_answers() {
    let all = entries();
    let (store, scope) = (store_of(&all[..1]), Scope::default());
    let read_only: Vec<&str> = STORE_METHODS.into_iter().filter(|m| *m != "putEntries").collect();
    let ask = |method: &str, args: Value, methods: &[&str]| {
        let c = Call { method, args: args.as_array().unwrap(), scope: &scope, peer: None };
        answer_for_store(&c, "main", &store, &*store, methods).map_err(|e| e.to_string())
    };
    for bad in ["store.purgeDocHistory", "purgeDocHistory", "store.deleteEntriesById", "store.clearAllLocalData", "store.store.getAllIds"] {
        // Not even if somebody allows it.
        let r = ask(bad, json!([all[0].meta.doc_id]), &["purgeDocHistory", "deleteEntriesById", "clearAllLocalData"]);
        assert_eq!(r, Err(format!("Iroh store method {bad} is not allowed")));
    }
    assert!(ask("store.putEntries", json!([[]]), &read_only).unwrap_err().contains("is not allowed"));
    assert_eq!(ask("store.getAllIds", json!([]), &read_only), Ok(json!([all[0].meta.id])));
}

// ts: IrohNetworkTransport › IrohPeerStore syncs encrypted entries over loopback streams
#[test]
fn two_devices_sync() {
    let one = tenant();
    let two = second_device(&one);
    let (here, there) = (one.open_db("main").unwrap(), two.open_db("main").unwrap());
    let doc = here.create(None, &[("title", json!("Hello"))]).unwrap().id;
    let (a, b) = pair(serves(&there.peer(Kind::Docs).unwrap()), Default::default());
    let p = peer(&a, &b, "main", Kind::Docs);
    let out = here.push_to(&p, &Default::default()).unwrap();
    assert_eq!((out.rejected.len(), there.get(&doc).unwrap().to_json().unwrap()["title"].clone()), (0, json!("Hello")));
    let back = there.create(None, &[("title", json!("Back"))]).unwrap().id;
    here.pull_from(&p, &Default::default()).unwrap();
    assert!(here.get(&back).is_ok());
    // One connection for all of it.
    let (connections, streams) = a.opened();
    assert_eq!(connections, 1);
    assert!(streams > 3);
}
#[test]
fn a_store_from_afar() {
    let t = tenant();
    let db = t.open_db("main").unwrap();
    let doc = db.create(None, &[("n", json!(0))]).unwrap().id;
    let store = db.peer(Kind::Docs).unwrap();
    let (a, b) = pair(serves(&store), Default::default());
    let p = peer(&a, &b, "main", Kind::Docs);
    let metas = db.store().doc_metas(&doc).unwrap();
    let all: Vec<String> = metas.iter().map(|m| m.id.clone()).collect();
    assert_eq!(p.head().unwrap(), store.head().unwrap());
    assert_eq!(p.has(&[all[0].clone(), "x".into()]).unwrap(), [all[0].clone()].into());
    assert_eq!(p.needed().unwrap(), store.needed().unwrap());
    let first = |p: &dyn Peer| json!(p.scan(None, 1).unwrap().entries);
    assert_eq!(first(&p), first(&*store));
    let (far, near) = (p.get(&metas).unwrap(), store.get(&metas).unwrap());
    assert_eq!(far.iter().map(|e| &e.data).collect::<Vec<_>>(), near.iter().map(|e| &e.data).collect::<Vec<_>>());
    assert_eq!(p.call("getEntryMetadata", json!([all[0]])).unwrap()["signature"]["$bytes"], json!(metas[0].signature));
    assert_eq!(p.call("getEntryMetadata", json!(["x"])).unwrap(), Value::Null);
    let new = p.call("findNewEntriesForDoc", json!([[all[0]], doc])).unwrap();
    assert_eq!(new.as_array().unwrap().len(), all.len() - 1);
    assert_eq!(p.call("resolveDependencies", json!([all.last(), {}])).unwrap().as_array().unwrap().len(), all.len());
    // Somebody else's entry that was changed on the way stays out.
    let mut e = near.into_iter().next().unwrap();
    e.meta.id += "0";
    assert_eq!(p.put(vec![e]).unwrap().rejected.len(), 1);
}

// ts: IrohNetworkTransport › IrohNetworkTransport RPC reaches a custom handler
// ts: IrohNetworkTransport › a NetworkError from the handler keeps its type across the link
// ts: IrohNetworkTransport › a plain error from the handler still arrives as a network failure
#[test]
fn a_handler_of_ones_own() {
    let answer = |c: &Call| match (c.method, c.args.first().and_then(Value::as_str)) {
        ("requestChallenge", Some("bob")) => {
            Err(Refused { message: "denied by Tier 1 policy".into(), kind: Some("ACCESS_DENIED".into()), status: None }.into())
        }
        ("requestChallenge", Some(who)) => Ok(json!(format!("challenge-for-{who}"))),
        _ => Err(anyhow!("the handler blew up")),
    };
    let (a, b) = pair(answer, Default::default());
    let line = Line::new(a, &b.ticket().unwrap());
    let ask = |method: &str, who: &str| line.call(method, json!([who]), &Scope::default());
    assert_eq!(ask("requestChallenge", "alice").unwrap(), "challenge-for-alice");
    let refused = |r: Result<Value>| r.unwrap_err().downcast::<Refused>().unwrap();
    let no = refused(ask("requestChallenge", "bob"));
    assert_eq!((no.message.as_str(), no.kind.as_deref()), ("denied by Tier 1 policy", Some("ACCESS_DENIED")));
    let no = refused(ask("other", "alice"));
    assert_eq!((no.message.as_str(), no.kind), ("the handler blew up", None));
}
// ts: IrohNetworkTransport › isBenignIrohClose treats peer disconnects as clean
#[test]
fn when_the_other_side_leaves() {
    let (a, b) = (Loopback::default(), Loopback::default());
    let here = a.connect(&b.ticket().unwrap()).unwrap().open().unwrap();
    let there = b.accept().unwrap();
    here.send(b"last").unwrap();
    here.close();
    // What was sent before still arrives, and the end is no error.
    assert_eq!(there.recv(None).unwrap().unwrap(), b"last");
    let nothing: Arc<Handler> = Arc::new(|_: &Call| Ok(Reply::Value(Value::Null)));
    serve(&there, &*nothing, HEARTBEAT).unwrap();
    assert!(mindoodb_core::sync::is_network_error(&there.send(b"x").unwrap_err()));
    assert!(!mindoodb_core::sync::is_network_error(&anyhow!("Unknown Iroh RPC method foo")));
    assert!(there.recv(Some(Duration::ZERO)).unwrap().is_none());
}

// ts: IrohRpcArrayArgs › an array-like object is refused before any handler runs
// ts: IrohRpcArrayArgs › the store handler refuses an array-like object on its own too
// ts: IrohRpcArrayArgs › a real array still goes through
#[test]
fn arguments_are_a_list() {
    let (all, store) = (entries(), store_of(&[]));
    let (answer, ran) = (serves(&store), Arc::new(AtomicUsize::new(0)));
    let n = ran.clone();
    let count = move |c: &Call| {
        n.fetch_add(1, SeqCst);
        answer(c)
    };
    let (a, b) = pair(count, Default::default());
    let mut e = serde_json::to_value(&all[0].meta).unwrap();
    e["signature"] = json!({ "$bytes": e["signature"] });
    e["encryptedData"] = json!({ "$bytes": mindoodb_core::crypto::b64(&all[0].data) });
    let line = Line::new(a, &b.ticket().unwrap());
    let send = |args: Value| {
        let s = line.stream().unwrap();
        s.send(json!({ "id": 1, "method": "store.putEntries", "args": args, "ctx": { "dbId": "db" } }).to_string().as_bytes()).unwrap();
        serde_json::from_slice::<Value>(&s.recv(None).unwrap().unwrap()).unwrap()
    };
    let no = send(json!({ "0": [e], "length": 1 }));
    assert_eq!(no["ok"], false);
    assert!(no["error"].as_str().unwrap().contains("arguments as an array"));
    assert_eq!(ran.load(SeqCst), 0);
    // The store gets a list by its type. What is in it can still pretend to be one.
    assert_eq!(send(json!([{ "0": e, "length": 1 }]))["ok"], false);
    assert_eq!((ran.load(SeqCst), ids(&store).len()), (1, 0));
    assert_eq!(send(json!([[e]]))["ok"], true);
    assert_eq!((ran.load(SeqCst), ids(&store)), (2, vec![all[0].meta.id.clone()]));
}

// ts: IrohMultiStream › openConnection runs two RPCs in parallel on separate streams
#[test]
fn two_calls_at_a_time() {
    let both = std::sync::Barrier::new(2);
    let answer = move |c: &Call| {
        // Neither gets an answer before the other one is here.
        both.wait();
        Ok(json!(format!("ok-{}", c.args[0].as_str().unwrap())))
    };
    let (a, b) = pair(answer, Default::default());
    let line = &Line::new(a.clone(), &b.ticket().unwrap());
    std::thread::scope(|s| {
        let calls = ["one", "two"].map(|w| (w, s.spawn(move || line.call("requestChallenge", json!([w]), &Scope::default()))));
        for (w, c) in calls {
            assert_eq!(c.join().unwrap().unwrap(), format!("ok-{w}"));
        }
    });
    assert_eq!(a.opened(), (1, 2));
}
