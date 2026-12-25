//! People and an open tenant for tests. Created once per test program: RSA keys
//! and passwords are slow.
#![allow(dead_code)]
use mindoodb_core::db::Db;
use mindoodb_core::keys::{KeyBag, WrappingKey, DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{Identity, Tenant};
use std::path::PathBuf;
use std::sync::OnceLock;

pub const PW: &str = "userpassword123";
pub const T: &str = "test-tenant";

pub struct People {
    pub admin: PrivateUserId,
    pub admin_key: Identity,
    pub me: PrivateUserId,
    pub other: PrivateUserId,
    pub wrapping: WrappingKey,
}
pub fn people() -> &'static People {
    static P: OnceLock<People> = OnceLock::new();
    P.get_or_init(|| {
        let new = |name: &str| kept(name).unwrap_or_else(|| PrivateUserId::create(name, PW).unwrap());
        let (admin, me) = (new("CN=admin/O=testtenant"), new("CN=testuser/O=testtenant"));
        let wrapping = WrappingKey::derive(&me.user_encryption_key_pair.private_key, PW).unwrap();
        People { admin_key: admin.unlock(PW).unwrap(), admin, me, other: new("CN=otheruser/O=testtenant"), wrapping }
    })
}
/// The same people the next time, for measurements that leave their stores in BENCH_KEEP.
fn kept(name: &str) -> Option<PrivateUserId> {
    let dir = PathBuf::from(std::env::var("BENCH_KEEP").ok()?);
    let file = dir.join(format!("{}.json", name.replace(['=', '/'], "-")));
    if !file.exists() {
        std::fs::create_dir_all(&dir).unwrap();
        let new = dir.join(mindoodb_core::ids::uuid_v4());
        std::fs::write(&new, serde_json::to_vec(&PrivateUserId::create(name, PW).unwrap()).unwrap()).unwrap();
        // Another program may have been faster.
        let _ = std::fs::hard_link(&new, &file);
        std::fs::remove_file(new).unwrap();
    }
    Some(serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap())
}
pub fn bag() -> KeyBag {
    let mut b = KeyBag::new(people().wrapping.clone());
    b.set(T, DEFAULT_KEY, vec![1; 32], None).unwrap();
    b.set(T, PUBLIC_INFOS_KEY, vec![2; 32], None).unwrap();
    b
}
pub fn admin_pem() -> &'static str {
    &people().admin.user_signing_key_pair.public_key
}
pub fn open_in(dir: Option<PathBuf>) -> Tenant {
    Tenant::open(T, admin_pem(), &people().me, PW, bag(), dir).unwrap()
}
/// With the current user registered.
pub fn tenant() -> Tenant {
    let t = open_in(None);
    t.register_user(&people().admin_key, &people().me.to_public(), Some("desktop")).unwrap();
    t
}
/// Another user's view of the same directory, for example a server's.
pub fn copy_directory(from: &Tenant, to: &Tenant) {
    let (from, to) = (from.open_db("directory").unwrap(), to.open_db("directory").unwrap());
    let ids = from.store().all_ids().unwrap();
    let entries = from.store().get(&ids).unwrap();
    to.store().put(&entries).unwrap();
}
/// A server's: it has no tenant key.
pub fn server_of(t: &Tenant) -> Tenant {
    let mut keys = bag();
    keys.delete(T, DEFAULT_KEY);
    let server = Tenant::open(T, admin_pem(), &people().other, PW, keys, None).unwrap();
    copy_directory(t, &server);
    server
}
/// A directory document as an older client wrote it.
pub fn write_as_admin(t: &Tenant, id: &str, fields: &[(&str, serde_json::Value)]) {
    let (_, entry) = mindoodb_core::doc::Document::create_as(id, PUBLIC_INFOS_KEY, &bag().ring(T), &people().admin_key, fields).unwrap();
    t.open_db("directory").unwrap().store().put(&[entry]).unwrap();
}
/// Gives every entry that has no receipt yet one from a server's clock.
pub fn stamp(t: &Tenant, db: &str, at: i64) {
    stamp_by(t, db, |_| at)
}
pub fn stamp_by(t: &Tenant, db: &str, at: impl Fn(&mindoodb_core::EntryMeta) -> i64) {
    stamp_some(t, db, |m| Some(at(m)))
}
pub fn stamp_some(t: &Tenant, db: &str, at: impl Fn(&mindoodb_core::EntryMeta) -> Option<i64>) {
    let witness = mindoodb_core::crypto::Witness::from_seed(&[7; 32]).unwrap();
    let store = t.store(db, mindoodb_core::tenant::Kind::Docs).unwrap();
    let mut store = store.lock().unwrap();
    let mut metas = store.scan(None, usize::MAX >> 1).unwrap().0;
    metas.retain(|m| m.received_at.is_none() && at(m).is_some());
    metas.iter_mut().for_each(|m| {
        let at = at(m).unwrap();
        witness.stamp(m, db, at)
    });
    store.apply_receipts(&metas).unwrap();
}
/// Another person's device with its own stores. They are registered in both.
pub fn second_device(t: &Tenant) -> Tenant {
    t.register_user(&people().admin_key, &people().other.to_public(), Some("laptop")).unwrap();
    let b = Tenant::open(T, admin_pem(), &people().other, PW, bag(), None).unwrap();
    copy_directory(t, &b);
    b
}
pub fn pull(to: &Db, from: &Db) {
    let entries = {
        let store = from.store();
        store.get(&store.all_ids().unwrap()).unwrap()
    };
    to.store().put(&entries).unwrap();
}
/// How the text of an error reads.
pub fn why<T>(r: anyhow::Result<T>) -> String {
    r.err().expect("must fail").to_string()
}
/// The attachment chunks of a database.
pub fn pull_files(to: &Tenant, from: &Tenant, db: &str) {
    use mindoodb_core::tenant::Kind::Attachments;
    let entries = {
        let store = from.store(db, Attachments).unwrap();
        let store = store.lock().unwrap();
        store.get(&store.all_ids().unwrap()).unwrap()
    };
    to.store(db, Attachments).unwrap().lock().unwrap().put(&entries).unwrap();
}
/// A directory of its own that goes away again.
pub struct Dir(pub PathBuf);
impl Dir {
    pub fn new(name: &str) -> Self {
        Self(std::env::temp_dir().join(format!("mdbrs-{name}-{}", mindoodb_core::ids::uuid_v4())))
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Breaks a file, except for its first pages, which have what is needed to open it.
pub fn damage(file: &std::path::Path) {
    let mut bytes = std::fs::read(file).unwrap();
    assert!(bytes.len() > 32768, "{} bytes", bytes.len());
    bytes[16384..].iter_mut().for_each(|b| *b ^= 1);
    std::fs::write(file, bytes).unwrap();
}
