//! People with several devices each, and what they sync.
#![allow(dead_code)]
use crate::common::*;
use mindoodb_core::lock::Mutex;
use mindoodb_core::people::UserChange;
use mindoodb_core::person::State;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::Tenant;
use std::rc::Rc;
use std::sync::OnceLock;

pub const UD: &str = "userdirectory";

/// Identities to use again in every test: making their keys is slow. All have keys of a
/// person as well.
pub fn identity(i: usize) -> PrivateUserId {
    static POOL: Mutex<Vec<&'static OnceLock<PrivateUserId>>> = Mutex::new(vec![]);
    let slot = {
        let mut pool = POOL.lock().unwrap();
        while pool.len() <= i {
            pool.push(Box::leak(Box::default()));
        }
        pool[i]
    };
    let make = || {
        let mut id = PrivateUserId::create("", PW).unwrap();
        id.ensure_user_key(PW).unwrap();
        id
    };
    slot.get_or_init(make).clone()
}

pub struct Fixture {
    pub host: Rc<Tenant>,
    pub all: Vec<Rc<Tenant>>,
    pub used: usize,
}
impl Fixture {
    pub fn new() -> Self {
        let host = Rc::new(tenant());
        Self { all: vec![host.clone()], host, used: 0 }
    }
    /// Without keys of a person.
    pub fn bare(&mut self, name: &str) -> PrivateUserId {
        self.used += 1;
        PrivateUserId { username: name.into(), user_key_pair: None, device_self_grant_key_pair: None, ..identity(self.used - 1) }
    }
    pub fn with_keys(&mut self, name: &str) -> PrivateUserId {
        self.used += 1;
        PrivateUserId { username: name.into(), ..identity(self.used - 1) }
    }
    pub fn open(&mut self, id: &PrivateUserId) -> Rc<Tenant> {
        let t = Rc::new(Tenant::open(T, admin_pem(), id, PW, bag(), None).unwrap());
        self.all.push(t.clone());
        t
    }
    /// A person with a first device, not synced yet.
    pub fn person(&mut self, name: &str, label: &str) -> Rc<Tenant> {
        let id = self.with_keys(&format!("CN={name}/O=testtenant"));
        self.host.register_user(&people().admin_key, &id.to_public(), Some(label)).unwrap();
        self.open(&id)
    }
    pub fn device_with(&mut self, id: PrivateUserId, label: &str) -> Rc<Tenant> {
        self.host.register_user(&people().admin_key, &id.to_public(), Some(label)).unwrap();
        self.open(&id)
    }
    /// One more device of a person, without keys of its own.
    pub fn device(&mut self, of: &Tenant, label: &str) -> Rc<Tenant> {
        let id = self.bare(&of.user().username);
        self.device_with(id, label)
    }
    pub fn sync(&self, db: &str) {
        for from in &self.all {
            for to in self.all.iter().filter(|to| !Rc::ptr_eq(from, to)) {
                pull(&to.open_db(db).unwrap(), &from.open_db(db).unwrap());
            }
        }
    }
    pub fn sync_all(&self) {
        self.sync("directory");
        self.sync(UD);
    }
    /// A person whose key is published.
    pub fn enrolled(&mut self, name: &str, label: &str) -> Rc<Tenant> {
        let t = self.person(name, label);
        self.sync("directory");
        assert_eq!(settle(&t), State::Approved);
        self.sync(UD);
        t
    }
    pub fn change(&self, of: &Tenant, c: &UserChange) {
        self.host.update_user(&people().admin_key, &of.user().username, c).unwrap();
        self.sync("directory");
    }
    pub fn revoke(&self, device: &Tenant) {
        self.change(device, &UserChange { revoke: &[&device.user().user_signing_public_key], ..Default::default() });
    }
}
/// After `userdirectory` was synced.
pub fn settle(t: &Tenant) -> State {
    t.note_user_directory_fetched();
    t.reconcile_user_keys(false).unwrap().state
}

/// A person with a published key for each name.
pub fn crew(names: &[&str]) -> (Fixture, Vec<Rc<Tenant>>) {
    std::thread::scope(|s| (0..names.len()).for_each(|i| _ = s.spawn(move || identity(i))));
    let mut f = Fixture::new();
    let all: Vec<Rc<Tenant>> = names.iter().map(|n| f.person(n, "device")).collect();
    f.sync("directory");
    for t in &all {
        assert_eq!(settle(t), State::Approved);
    }
    f.sync(UD);
    (f, all)
}

/// One more device of a person that already has their key.
pub fn approved(f: &mut Fixture, of: &Tenant, by: &Tenant, label: &str) -> Rc<Tenant> {
    let t = f.device(of, label);
    f.sync_all();
    settle(by);
    let row = by.pending_user_key_devices().unwrap().into_iter().find(|r| r.label.as_deref() == Some(label)).unwrap();
    by.approve_device(&row.fingerprint).unwrap();
    f.sync(UD);
    assert_eq!(settle(&t), State::Approved);
    t
}
/// The same device after a restart: with what is stored, but nothing in memory.
pub fn restarted(t: &Tenant, dbs: &[&str]) -> Tenant {
    let again = Tenant::open(T, admin_pem(), &t.private_user(PW).unwrap(), PW, bag(), None).unwrap();
    for db in ["directory", UD].iter().chain(dbs) {
        pull(&again.open_db(db).unwrap(), &t.open_db(db).unwrap());
    }
    settle(&again);
    again
}
