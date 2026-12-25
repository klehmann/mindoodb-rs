//! Looking things up in a directory that grows and changes: DirectoryTrustCache,
//! DirectoryGrantIndex, RegisterUserScaling and DirectoryLegacyEntriesNoDeadlock.
mod common;
use common::*;
use mindoodb_core::crypto::{random, Witness};
use mindoodb_core::people::UserChange;
use mindoodb_core::tenant::Kind;
use mindoodb_core::trust::HEAD;
use mindoodb_core::user::PublicUserId;
use mindoodb_core::{Identity, Tenant};
use serde_json::json;

fn admin() -> &'static Identity {
    &people().admin_key
}
/// Someone with a new signing key. Making an encryption key takes long.
fn user(name: &str) -> PublicUserId {
    PublicUserId {
        username: format!("CN={name}/O=testtenant"),
        user_signing_public_key: Witness::from_seed(&random::<32>()).unwrap().public_pem.clone(),
        ..people().me.to_public()
    }
}
fn register(t: &Tenant, name: &str) -> PublicUserId {
    let u = user(name);
    t.register_user(admin(), &u, None).unwrap();
    u
}
fn payloads_read(t: &Tenant) -> u64 {
    t.store("directory", Kind::Docs).unwrap().lock().unwrap().payloads_read()
}
/// The writer's, and another device that has the same directory.
fn two() -> (Tenant, Tenant) {
    let t = tenant();
    let b = second_device(&t);
    (t, b)
}

// ts: DirectoryTrustCache › applies a revocation that is already in the directory index on the next validation
#[test]
fn a_revocation_counts_at_once() {
    let (t, b) = two();
    let alice = register(&t, "alice");
    copy_directory(&t, &b);
    let trusted = || b.is_trusted(&alice.user_signing_public_key).unwrap();
    assert!(trusted());
    t.revoke_user(admin(), &alice.username, None).unwrap();
    assert!(trusted());
    copy_directory(&t, &b);
    assert!(!trusted());
}

// ts: DirectoryTrustCache › does not poll the store again for a repeatedly missed key, but trusts it once its grant is in the index
#[test]
fn an_unknown_key_is_not_looked_for_again() {
    let (t, b) = two();
    let bob = user("bob");
    let trusted = || b.is_trusted(&bob.user_signing_public_key).unwrap();
    assert!(!trusted());
    let read = payloads_read(&b);
    assert!(!trusted() && !trusted());
    assert_eq!(payloads_read(&b), read);
    t.register_user(admin(), &bob, None).unwrap();
    copy_directory(&t, &b);
    assert!(trusted());
}

// ts: DirectoryTrustCache › keeps registered keys trusted and runs one rebuild pass at a time
// ts: DirectoryTrustCache › keeps group membership visible for reads that overlap a rebuild
// ts: DirectoryTrustCache › advances the time-travel chain in one pass at a time and every head sees the new grant
#[test]
fn many_read_while_one_writes() {
    let t = tenant();
    let users: Vec<_> = ["u1", "u2", "u3"].iter().map(|n| register(&t, n)).collect();
    let names: Vec<&str> = users.iter().map(|u| u.username.as_str()).collect();
    t.add_to_group(admin(), "sales", &names).unwrap();
    for round in 0..10 {
        let new = register(&t, &format!("tt{round}")).user_signing_public_key;
        t.change_settings(admin(), &[("note", json!(round))]).unwrap();
        let look = |i: usize| {
            assert!(t.is_trusted(&users[i % 3].user_signing_public_key).unwrap());
            assert_eq!(t.group_members("sales").unwrap(), names);
            assert!(t.directory().unwrap().is_granted_at(&new, HEAD));
        };
        let read = |readers: usize, writes: bool| {
            let before = payloads_read(&t);
            std::thread::scope(|s| {
                let look = &look;
                (0..readers).for_each(|i| _ = s.spawn(move || look(i)));
                if writes {
                    s.spawn(|| t.change_settings(admin(), &[("note", json!(-1))]).unwrap());
                }
            });
            payloads_read(&t) - before
        };
        let one = read(1, false);
        t.change_settings(admin(), &[("note", json!(-2))]).unwrap();
        // Whoever asks first reads the change, the others wait for it and read nothing.
        let many = read(12, false);
        assert!(many <= one + 2, "{one} payloads for one reader, {many} for twelve");
        read(12, true);
    }
}

// ts: DirectoryGrantIndex › lookups match the full scan for more grants than the document cache holds
// ts: DirectoryGrantIndex › a lookup reads only the matching grants, never the whole directory
// ts: DirectoryGrantIndex › revocation, wipe and re-registration keep index and scan identical
#[test]
fn lookups_in_a_large_directory() {
    let t = tenant();
    let users: Vec<_> = (0..140).map(|i| register(&t, &format!("user{i}"))).collect();
    // The same, read from nothing.
    let check = || {
        let again = open_in(None);
        copy_directory(&t, &again);
        for u in &users {
            assert_eq!(t.grants(&u.username).unwrap(), again.grants(&u.username).unwrap());
            assert_eq!(t.device_keys(&u.username).unwrap().active, again.device_keys(&u.username).unwrap().active);
        }
        assert!(t.grants("CN=nobody/O=testtenant").unwrap().is_empty());
    };
    check();
    let trusted = |k: &str| t.is_trusted(k).unwrap();
    let read = payloads_read(&t);
    for u in &users[..20] {
        assert_eq!(t.grants(&u.username).unwrap().len(), 1);
        assert_eq!(t.user_devices(&u.username).unwrap()[0].signing_public_key, u.user_signing_public_key);
        assert!(trusted(&u.user_signing_public_key));
    }
    assert_eq!(payloads_read(&t), read);
    // One more grant: only that is read.
    register(&t, "one-more");
    let read = payloads_read(&t);
    assert!(trusted(&users[0].user_signing_public_key));
    assert!(payloads_read(&t) - read <= 4);

    let (gone, two) = (&users[3], &users[7]);
    t.revoke_user(admin(), &gone.username, None).unwrap();
    let second = PublicUserId { username: two.username.clone(), ..user("") };
    t.register_user(admin(), &second, None).unwrap();
    let old = [two.user_signing_public_key.as_str()];
    t.update_user(admin(), &two.username, &UserChange { revoke: &old, wipe: Some(&old), ..Default::default() }).unwrap();
    check();
    assert!(!trusted(&gone.user_signing_public_key) && !trusted(old[0]) && trusted(&second.user_signing_public_key));
    assert!(t.device_keys(&gone.username).unwrap().active.is_empty());
    assert_eq!(t.device_keys(&two.username).unwrap().wipe, old);

    let back = PublicUserId { username: gone.username.clone(), ..user("") };
    t.register_user(admin(), &back, None).unwrap();
    check();
    assert!(trusted(&back.user_signing_public_key) && !trusted(&gone.user_signing_public_key));
}

// Who registers someone unlocks the administrator's key before. That it happens once is
// the caller's choice, and with a wrong password there is nothing to register with.
// ts: RegisterUserScaling › registerUser decrypts once per registration
// ts: RegisterUserScaling › registerUsers decrypts once per batch and registers like single calls
// ts: RegisterUserScaling › a wrong password still fails and registers nobody
#[test]
fn many_are_registered_with_one_key() {
    let t = tenant();
    assert!(people().admin.unlock("not-the-password").is_err());
    let admin = people().admin.unlock(PW).unwrap();
    let users: Vec<_> = ["batch1", "batch2", "batch3"].iter().map(|n| (user(n), Some(*n))).collect();
    t.register_users(&admin, &users).unwrap();
    for (u, label) in &users {
        assert!(t.is_trusted(&u.user_signing_public_key).unwrap());
        let d = t.user_devices(&u.username).unwrap().remove(0);
        assert_eq!((&d.signing_public_key, d.label.as_deref()), (&u.user_signing_public_key, *label));
    }
    let single = user("single");
    t.register_user(&admin, &single, None).unwrap();
    assert!(t.is_trusted(&single.user_signing_public_key).unwrap());
    let nobody = user("nobody");
    assert!(t.register_users(&people().me.unlock(PW).unwrap(), &[(nobody.clone(), None)]).is_err());
    assert!(!t.is_trusted(&nobody.user_signing_public_key).unwrap());
}

// ts: DirectoryLegacyEntriesNoDeadlock › an unknown signing key is answered instead of hanging
#[test]
fn a_directory_from_an_old_version() {
    let t = tenant();
    let old = Tenant::open(T, admin_pem(), &people().other, PW, bag(), None).unwrap();
    let mut entries = {
        let db = t.open_db("directory").unwrap();
        let store = db.store();
        store.get(&store.all_ids().unwrap()).unwrap()
    };
    for e in &mut entries {
        e.meta.metadata_signature = None;
        e.meta.extra.remove("entryVersion");
    }
    old.open_db("directory").unwrap().store().put(&entries).unwrap();
    let find = |key: &str| old.device_by_signing_key(key).unwrap();
    assert!(find(&user("stranger").user_signing_public_key).is_none());
    assert!(find(&people().me.user_signing_key_pair.public_key).is_some());
    assert!(old.is_trusted(&people().me.user_signing_key_pair.public_key).unwrap());
}

// The administrator's own identity cannot open a tenant here, only another administrator's.
// ts: TrustModel › should allow the admin user to open a regular database without a directory grant
// ts: TrustModel › should allow a granted non-admin user to open a regular database
#[test]
fn who_opens_a_database() {
    use mindoodb_core::admins::NewAdmin;
    let t = tenant();
    assert!(!t.open_db("my-regular-db").unwrap().is_admin_only());
    let b = Tenant::open(T, admin_pem(), &people().other, PW, bag(), None).unwrap();
    copy_directory(&t, &b);
    assert!(b.open_db("admin-db").is_err());
    let u = people().other.to_public();
    let new = NewAdmin {
        signing_public_key: &u.user_signing_public_key,
        encryption_public_key: &u.user_encryption_public_key,
        name: "Admin",
        ..Default::default()
    };
    t.add_admin_key(admin(), &new).unwrap();
    copy_directory(&t, &b);
    assert!(b.grants(&u.username).unwrap().is_empty());
    assert!(!b.open_db("admin-db").unwrap().is_admin_only());
}
