//! `DeviceKeyIndex`, `DeviceDiscovery`, and with real tenants `DeviceKeyIndexServer` and
//! `DeviceCertificatesServer`.
use mdb_server::devices::{Candidates, Discovery, Index, Settings, VERSION};
use mdb_server::{http, hub::Hub};
use mindoodb_core::crypto::challenge_bytes;
use mindoodb_core::join::{discover, Approval, Delivery, NewTenant};
use mindoodb_core::keys::{DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::lock::Mutex;
use mindoodb_core::login::{Denied, LegacySignatures};
use mindoodb_core::person::State;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{HttpClient, Identity, Tenant};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[path = "../../core/tests/common/mod.rs"]
mod common;
use common::*;

const A: &str = "-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----";
const B: &str = "-----BEGIN PUBLIC KEY-----\nBBBB\n-----END PUBLIC KEY-----";
const C: &str = "-----BEGIN PUBLIC KEY-----\nCCCC\n-----END PUBLIC KEY-----";

type Read = Arc<dyn Fn(&str) -> anyhow::Result<Vec<String>> + Send + Sync>;
struct Lab {
    dir: Dir,
    /// The tenants with their devices.
    keys: Arc<Mutex<BTreeMap<String, Vec<String>>>>,
    /// Instead of `keys`.
    read: Arc<Mutex<Option<Read>>>,
    asked: Arc<Mutex<Vec<String>>>,
}
impl Lab {
    fn new(tenants: &[(&str, &[&str])]) -> Self {
        let lab = Self { dir: Dir::new("devices"), keys: Arc::default(), read: Arc::default(), asked: Arc::default() };
        tenants.iter().for_each(|(id, keys)| lab.set(id, keys));
        lab
    }
    fn set(&self, id: &str, keys: &[&str]) {
        std::fs::create_dir_all(self.dir.0.join(id)).unwrap();
        std::fs::write(self.dir.0.join(id).join("config.json"), "{}").unwrap();
        self.keys.lock().unwrap().insert(id.into(), keys.iter().map(|k| k.to_string()).collect());
    }
    fn on_read(&self, read: impl Fn(&str) -> anyhow::Result<Vec<String>> + Send + Sync + 'static) {
        *self.read.lock().unwrap() = Some(Arc::new(read));
    }
    fn index_with(&self, settings: Settings) -> Arc<Index> {
        let (all, keys, read, asked) = (self.keys.clone(), self.keys.clone(), self.read.clone(), self.asked.clone());
        let tenants = move || Ok(all.lock().unwrap().keys().cloned().collect());
        let read = move |id: &str| {
            asked.lock().unwrap().push(id.into());
            let other = read.lock().unwrap().clone();
            other.map_or_else(|| Ok(keys.lock().unwrap()[id].clone()), |r| r(id))
        };
        Index::new(self.dir.0.clone(), Box::new(tenants), Box::new(read), settings)
    }
    fn index(&self) -> Arc<Index> {
        self.index_with(Settings::default())
    }
    /// With everything read.
    fn ready(&self) -> Arc<Index> {
        let index = self.index();
        index.start().unwrap();
        index.settle();
        index
    }
    fn times_asked(&self, id: &str) -> usize {
        self.asked.lock().unwrap().iter().filter(|a| *a == id).count()
    }
}
fn found(indexed: &[&str], pending: &[&str], silent: &[&str]) -> Candidates {
    let v = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
    Candidates { indexed: v(indexed), pending: v(pending), silent: v(silent) }
}

// ts: DeviceKeyIndex › unindexed tenants are pending, then only tenants holding the key are named
#[test]
fn unknown_tenants_first() {
    let lab = Lab::new(&[("t1", &[A]), ("t2", &[A, B]), ("t3", &[C])]);
    let index = lab.index();
    assert_eq!(index.candidates(A).unwrap(), found(&[], &["t1", "t2", "t3"], &[]));
    index.settle();
    assert_eq!(index.candidates(A).unwrap(), found(&["t1", "t2"], &[], &[]));
    assert_eq!(index.candidates(B).unwrap(), found(&["t2"], &[], &[]));
    assert_eq!(index.candidates(&C.replace('\n', "\r\n  ")).unwrap(), found(&["t3"], &[], &[]));
    assert_eq!(index.candidates(&C.replace("CCCC", "ZZZZ")).unwrap(), Candidates::default());
    assert_eq!(lab.asked.lock().unwrap().len(), 3);
}

// ts: DeviceKeyIndex › a stored index is reused after a restart without reading any tenant
// ts: DeviceKeyIndex › an index of an older format is read again
#[test]
fn stored_index() {
    let lab = Lab::new(&[("t1", &[A]), ("t2", &[B])]);
    lab.ready();
    let file = lab.dir.0.join("t1/device-key-index.json");
    let stored = std::fs::read_to_string(&file).unwrap();
    let v: Value = serde_json::from_str(&stored).unwrap();
    assert!(v["version"] == VERSION && !stored.contains("AAAA"));
    lab.asked.lock().unwrap().clear();
    let index = lab.index();
    assert_eq!(index.candidates(B).unwrap(), found(&["t2"], &[], &[]));
    index.settle();
    assert_eq!(lab.asked.lock().unwrap().len(), 0);

    std::fs::write(file, json!({ "version": VERSION - 1, "keys": [], "updatedAt": 0 }).to_string()).unwrap();
    let index = lab.index();
    assert_eq!(index.candidates(A).unwrap().pending, ["t1"]);
    index.settle();
    assert_eq!(index.candidates(A).unwrap(), found(&["t1"], &[], &[]));
}

// ts: DeviceKeyIndex › a directory write makes the tenant pending until its keys are read again
#[test]
fn a_device_is_added_and_revoked() {
    let lab = Lab::new(&[("t1", &[A]), ("t2", &[B])]);
    let index = lab.ready();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (keys, wait) = (lab.keys.clone(), Mutex::new(wait));
    lab.set("t2", &[B, A]);
    lab.on_read(move |id| {
        wait.lock().unwrap().recv()?;
        Ok(keys.lock().unwrap()[id].clone())
    });
    index.changed("t2");
    // Asked directly until it was read, so that the new device is found at once.
    assert_eq!(index.candidates(A).unwrap(), found(&["t1"], &["t2"], &[]));
    // A server that stops now has nothing outdated on disk.
    assert!(!lab.dir.0.join("t2/device-key-index.json").exists());
    go.send(()).unwrap();
    index.settle();
    assert_eq!(index.candidates(A).unwrap(), found(&["t1", "t2"], &[], &[]));
    lab.set("t2", &[B]);
    index.changed("t2");
    go.send(()).unwrap();
    index.settle();
    assert_eq!(index.candidates(A).unwrap(), found(&["t1"], &[], &[]));
}

// ts: DeviceKeyIndex › a change during a running refresh reads the tenant once more
#[test]
fn a_change_while_reading() {
    let lab = Lab::new(&[("t1", &[A])]);
    let (started, has_started) = std::sync::mpsc::channel();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let (keys, wait) = (lab.keys.clone(), Mutex::new(wait));
    lab.on_read(move |id| {
        let old = keys.lock().unwrap()[id].clone();
        started.send(())?;
        wait.lock().unwrap().recv()?;
        Ok(old)
    });
    let index = lab.index();
    index.start().unwrap();
    has_started.recv().unwrap();
    lab.set("t1", &[A, B]);
    index.changed("t1");
    go.send(()).unwrap();
    go.send(()).unwrap();
    index.settle();
    assert_eq!(index.candidates(B).unwrap(), found(&["t1"], &[], &[]));
    assert_eq!(lab.times_asked("t1"), 2);
}

// ts: DeviceKeyIndex › added and removed tenants are noticed
#[test]
fn tenants_come_and_go() {
    let lab = Lab::new(&[("t1", &[A])]);
    let index = lab.ready();
    lab.set("t2", &[A]);
    assert_eq!(index.candidates(A).unwrap(), found(&["t1"], &["t2"], &[]));
    index.settle();
    assert_eq!(index.candidates(A).unwrap(), found(&["t1", "t2"], &[], &[]));
    lab.keys.lock().unwrap().remove("t1");
    assert_eq!(index.candidates(A).unwrap(), found(&["t2"], &[], &[]));
}

// ts: DeviceKeyIndex › a tenant whose keys cannot be read stays pending and is not retried on every call
#[test]
fn a_damaged_tenant() {
    let lab = Lab::new(&[("t1", &[A]), ("t2", &[B])]);
    lab.on_read(|id| if id == "t2" { anyhow::bail!("directory broken") } else { Ok(vec![A.into()]) });
    let index = lab.ready();
    for _ in 0..2 {
        assert_eq!(index.candidates(A).unwrap(), found(&["t1"], &["t2"], &[]));
        index.settle();
    }
    assert_eq!(lab.times_asked("t2"), 1);
    *lab.read.lock().unwrap() = None;
    index.changed("t2");
    index.settle();
    assert_eq!(index.candidates(B).unwrap(), found(&["t2"], &[], &[]));
}

// ts: DeviceKeyIndex › a tenant that never answers does not block the others
#[test]
fn a_silent_tenant() {
    let lab = Lab::new(&[("t1", &[A]), ("t2", &[B]), ("t3", &[C])]);
    let keys = lab.keys.clone();
    lab.on_read(move |id| {
        if id == "t1" {
            std::thread::sleep(Duration::from_secs(3600));
        }
        Ok(keys.lock().unwrap()[id].clone())
    });
    let index = lab.index_with(Settings { at_once: 1, patience: Duration::from_millis(50), ..Default::default() });
    index.start().unwrap();
    index.settle();
    assert_eq!(index.candidates(C).unwrap(), found(&["t3"], &[], &["t1"]));
    index.changed("t1");
    assert_eq!(index.candidates(C).unwrap(), found(&["t3"], &["t1"], &[]));
}

// ---- DeviceDiscovery.test.ts

fn sign(who: &Identity, challenge: &str) -> Vec<u8> {
    who.sign(&challenge_bytes(challenge).unwrap())
}
fn delivery(id: &str) -> Delivery {
    Delivery { tenant_id: id.into(), wrapped_join_response: Some("device-join-blob".into()), ..Default::default() }
}

// ts: DeviceDiscovery › returns empty tenants when the signing key has no grant
// ts: DeviceDiscovery › rejects invalid signatures
// ts: DeviceDiscovery › device is reserved so it cannot collide with /device routes
#[test]
fn proof_of_the_key() {
    let (lab, me) = (Lab::new(&[]), &people().admin_key);
    let d = Discovery::new(lab.index(), Arc::new(|_, _| unreachable!()), Duration::from_secs(1));
    let c = d.challenge(&me.signing_public_pem);
    assert_eq!(d.discover(&c, &sign(me, &c), &LegacySignatures::new(Some("0"))).unwrap().len(), 0);
    assert_eq!(
        d.discover(&c, &sign(me, &c), &LegacySignatures::new(Some("0"))).unwrap_err(),
        Denied::Failed("Challenge already used".into())
    );
    let c = d.challenge(&me.signing_public_pem);
    assert_eq!(d.discover(&c, &[0; 16], &LegacySignatures::default()).unwrap_err(), Denied::Failed("Invalid signature".into()));
    // An old client signs the bare text.
    let c = d.challenge(&me.signing_public_pem);
    assert!(d.discover(&c, &me.sign(c.as_bytes()), &LegacySignatures::default()).is_ok());
    assert!(mindoodb_core::validate::tenant_id("device").is_err());
}

// ts: DeviceKeyIndex › asks only the tenants the index names
// ts: DeviceDiscovery › a tenant whose lookup hangs is skipped instead of holding the answer
#[test]
fn who_is_asked() {
    let me = &people().admin_key;
    let names: Vec<String> = (0..50).map(|i| format!("tenant-{i:02}")).collect();
    let mine = ["tenant-07", "tenant-42"];
    let devices = |id: &str| if mine.contains(&id) { vec![C, &me.signing_public_pem] } else { vec![C] };
    let lab = Lab::new(&[]);
    names.iter().for_each(|id| lab.set(id, &devices(id)));
    let asked: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = asked.clone();
    let ask = move |id: &str, _: &str| {
        log.lock().unwrap().push(id.into());
        if id == "tenant-07" {
            std::thread::sleep(Duration::from_secs(3600));
        }
        Ok(Some(delivery(id)))
    };
    let d = Discovery::new(lab.ready(), Arc::new(ask), Duration::from_millis(200));
    let (c, started) = (d.challenge(&me.signing_public_pem), Instant::now());
    let found = d.discover(&c, &sign(me, &c), &LegacySignatures::new(Some("0"))).unwrap();
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(found.iter().map(|f| f.tenant_id.as_str()).collect::<Vec<_>>(), ["tenant-42"]);
    asked.lock().unwrap().sort();
    assert_eq!(*asked.lock().unwrap(), mine);
}

// ---- over HTTP, with real tenants

struct Net {
    dir: Dir,
    url: String,
    server: Arc<http::Server>,
    _rt: tokio::runtime::Runtime,
}
impl Net {
    fn new() -> Self {
        let dir = Dir::new("discovery");
        std::fs::create_dir_all(&dir.0).unwrap();
        std::fs::write(dir.0.join("server.identity.json"), json!(people().other).to_string()).unwrap();
        let hub = Hub::open(&dir.0, PW).unwrap();
        let server = Arc::new(http::Server::new(hub, Default::default()).unwrap());
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = http::router(server.clone());
        rt.spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self { dir, url, server, _rt: rt }
    }
    /// A tenant that the server has as well.
    fn create(&self, id: &str, user: &PrivateUserId, who: &Identity) -> Tenant {
        let p = people();
        let t = Tenant::create(NewTenant {
            id,
            label: None,
            admin: &p.admin,
            admin_password: PW,
            user,
            password: PW,
            keys: user.new_key_bag(PW).unwrap(),
            at: None.into(),
            admin_adds_devices: false,
            accept_old_entries: false,
        })
        .unwrap();
        let admin = p.admin.to_public();
        let config = serde_json::from_value(json!({ "adminUsername": admin.username,
            "adminSigningPublicKey": admin.user_signing_public_key, "adminEncryptionPublicKey": admin.user_encryption_public_key }));
        let key = t.keys().get(id, PUBLIC_INFOS_KEY).unwrap().to_vec();
        self.server.hub.register(id, &config.unwrap(), key).unwrap();
        self.push(&t, "directory", &p.admin_key);
        self.push(&t, "userdirectory", who);
        t
    }
    fn push(&self, t: &Tenant, db: &str, who: &Identity) {
        let http = HttpClient::login(&self.url, t.id(), db, who).unwrap();
        let stats = t.open_db(db).unwrap().push_to(&http, &Default::default()).unwrap();
        assert_eq!(stats.rejected, []);
    }
    fn pull(&self, t: &Tenant, db: &str, who: &Identity) {
        let http = HttpClient::login(&self.url, t.id(), db, who).unwrap();
        t.open_db(db).unwrap().pull_from(&http, &Default::default()).unwrap();
    }
    fn find(&self, who: &Identity) -> Vec<String> {
        let d = &self.server.devices;
        let c = d.challenge(&who.signing_public_pem);
        d.discover(&c, &sign(who, &c), &LegacySignatures::new(Some("0"))).unwrap().into_iter().map(|d| d.tenant_id).collect()
    }
    /// Which of the tenants the server would ask.
    fn candidates(&self, who: &Identity) -> Candidates {
        self.server.devices.index.settle();
        self.server.devices.index.candidates(&who.signing_public_pem).unwrap()
    }
}
fn person(name: &str) -> PrivateUserId {
    let mut u = PrivateUserId::create(name, PW).unwrap();
    u.ensure_user_key(PW).unwrap();
    u
}
fn certify(t: &Tenant, device: &PrivateUserId, label: &str) {
    t.certify_device(&device.user_signing_key_pair.public_key, &device.user_encryption_key_pair.public_key, Some(label)).unwrap();
}

// ts: DeviceKeyIndexServer › finds every tenant of a person and loads no other tenant
// ts: DeviceCertificatesServer › Device 2, certified by Device 1, discovers the tenant, reads and writes
// ts: DeviceDiscovery › forwards wrappedJoinResponse from the grant lookup
#[test]
fn devices_find_their_tenants() {
    let net = Net::new();
    let made: Vec<PrivateUserId> = std::thread::scope(|s| {
        let all = [("cn=karsten", true), ("cn=stranger", true), ("cn=karsten", false), ("cn=stranger", false)];
        let make = |(name, whole)| move || if whole { person(name) } else { PrivateUserId::create(name, PW).unwrap() };
        let all = all.map(|a| s.spawn(make(a)));
        all.map(|t| t.join().unwrap()).into()
    });
    let [karsten, stranger, tablet, phone] = &made[..] else { unreachable!() };
    // Once, as opening them with a password is slow.
    let open: Vec<Identity> = std::thread::scope(|s| {
        let all: Vec<_> = made.iter().map(|u| s.spawn(|| u.unlock(PW).unwrap())).collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let id = |u: &PrivateUserId| &open[made.iter().position(|m| std::ptr::eq(m, u)).unwrap()];
    let a = net.create("a", karsten, id(karsten));
    let b = net.create("b", karsten, id(karsten));
    let other = net.create("other", stranger, id(stranger));
    a.open_db("main").unwrap().create(None, &[("title", json!("from device 1"))]).unwrap();
    net.push(&a, "main", id(karsten));
    certify(&a, tablet, "Tablet");
    net.push(&a, "userdirectory", id(karsten));

    assert_eq!(net.find(id(karsten)), ["a", "b"]);
    assert_eq!(net.candidates(id(karsten)), found(&["a", "b"], &[], &[]));
    // Only through the certificate.
    assert_eq!(net.find(id(tablet)), ["a"]);
    assert_eq!(net.candidates(id(tablet)), found(&["a"], &[], &[]));
    assert!(net.find(&people().admin_key).is_empty());
    assert_eq!(net.candidates(&people().admin_key), Candidates::default());
    // Added after the index was made.
    certify(&other, phone, "Phone");
    net.push(&other, "userdirectory", id(stranger));
    assert_eq!(net.find(id(phone)), ["other"]);
    assert_eq!(net.candidates(id(phone)), found(&["other"], &[], &[]));
    assert!(net.dir.0.join("other/device-key-index.json").is_file());

    // The tablet gets everything it needs from the server.
    let me = id(tablet);
    let d = discover(&net.url, me).unwrap().remove(0);
    assert!(d.wrapped_public_infos_keys.is_empty() && d.wrapped_join_response.is_none() && d.username_hash.is_some());
    assert_eq!(d.admin_encryption_public_key, people().admin.user_encryption_key_pair.public_key);
    let (t, _) = Tenant::from_delivery(&d, tablet, PW, tablet.new_key_bag(PW).unwrap(), None).unwrap();
    net.pull(&t, "directory", me);
    net.pull(&t, "userdirectory", me);
    t.note_user_directory_fetched();
    assert_eq!(t.reconcile_user_keys(false).unwrap().state, State::Approved);
    t.reconcile_keys().unwrap();
    assert!(t.keys().get("a", DEFAULT_KEY).is_some());
    net.pull(&t, "main", me);
    let db = t.open_db("main").unwrap();
    let ids = db.doc_ids(&[]).unwrap();
    assert_eq!(db.get(&ids[0]).unwrap().get("title").unwrap(), Some(json!("from device 1")));
    let mine = db.create(None, &[("title", json!("from device 2"))]).unwrap();
    net.push(&t, "main", me);
    net.pull(&a, "main", id(karsten));
    let back = a.open_db("main").unwrap().get(&mine.id).unwrap();
    assert_eq!(back.get("title").unwrap(), Some(json!("from device 2")));

    // Added by an administrator, who left word on the grant.
    let approval = Approval { username: Some("cn=karsten"), label: Some("Tablet"), tenant_label: Some("B"), ..Default::default() };
    b.approve_join(&people().admin_key, &tablet.join_request(None), &approval).unwrap();
    net.push(&b, "directory", &people().admin_key);
    let all = discover(&net.url, me).unwrap();
    assert_eq!(all.iter().map(|d| d.tenant_id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    let nameless = PrivateUserId { username: String::new(), ..tablet.clone() };
    let (t, welcome) = Tenant::from_delivery(&all[1], &nameless, PW, tablet.new_key_bag(PW).unwrap(), None).unwrap();
    assert_eq!((t.user().username.as_str(), welcome.unwrap().tenant_label.as_deref()), ("cn=karsten", Some("B")));

    // Two requests each time, ten in a minute.
    let more: Vec<_> = (0..4).map(|_| discover(&net.url, me)).collect();
    assert!(more[..3].iter().all(|r| r.is_ok()) && why(discover(&net.url, me)).contains("HTTP 429"));
}
