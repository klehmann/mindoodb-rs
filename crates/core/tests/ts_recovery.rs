//! `RecoveryShamirAndPackages.test.ts` and `RecoveryProtectionState.test.ts` of the
//! TypeScript repo, and what TypeScript made of the same formats.
mod common;
#[path = "common/crew.rs"]
mod crew;
use common::*;
use crew::*;
use mindoodb_core::crypto::{b64, random, seal_for, unb64, verify_ed25519};
use mindoodb_core::recovery::{ContactsState, Options, Protection, Status};
use mindoodb_core::rescue::*;
use mindoodb_core::{now_ms, shamir};
use serde_json::{json, Value};

/// Every choice of `k` items.
fn subsets<T: Clone>(items: &[T], k: usize) -> Vec<Vec<T>> {
    match items.split_first() {
        _ if k == 0 => vec![vec![]],
        None => vec![],
        Some((head, rest)) => {
            let with = subsets(rest, k - 1).into_iter().map(|s| [vec![head.clone()], s].concat());
            with.chain(subsets(rest, k)).collect()
        }
    }
}

// ts: RecoveryShamirAndPackages › any 2 of n shares recover the secret; one share is not the secret
// ts: RecoveryShamirAndPackages › k-of-n for larger thresholds; k-1 shares give a wrong value
// ts: RecoveryShamirAndPackages › x-coordinates are distinct and non-zero
// ts: RecoveryShamirAndPackages › rejects bad parameters and inputs
#[test]
fn sharing_a_secret() {
    let secret = random::<32>();
    for n in [2, 3, 5, 8] {
        let shares = shamir::split(&secret, n, 2).unwrap();
        assert!(shares.len() == n && shares.iter().all(|s| s.len() == 33 && s[..32] != secret));
        assert!(subsets(&shares, 2).iter().all(|pair| shamir::combine(pair).unwrap() == secret));
        assert_eq!(shamir::combine(&shares).unwrap(), secret);
    }
    let shares = shamir::split(&secret, 5, 3).unwrap();
    assert!(subsets(&shares, 3).iter().all(|s| shamir::combine(s).unwrap() == secret));
    assert!(subsets(&shares, 2).iter().all(|s| shamir::combine(s).unwrap() != secret));

    let mut xs: Vec<u8> = shamir::split(&[1, 2, 3], 255, 2).unwrap().iter().map(|s| s[3]).collect();
    xs.sort();
    assert_eq!(xs, (1..=255).collect::<Vec<u8>>());

    assert!([(1, 2), (3, 1), (256, 2)].iter().all(|(n, k)| shamir::split(&[7], *n, *k).is_err()));
    assert!(shamir::split(&[], 3, 2).is_err());
    let shares = shamir::split(&[7], 3, 2).unwrap();
    assert!(shamir::combine(&shares[..1]).is_err());
    assert!(why(shamir::combine(&[shares[0].clone(), shares[0].clone()])).contains("duplicate"));
    assert!(shamir::combine(&[shares[0].clone(), vec![1, 2, 3]]).is_err());
}

fn works(d: &RescueDevice) {
    let who = d.user("CN=a", "pw").unwrap().unlock("pw").unwrap();
    assert!(verify_ed25519(d.signing_public_key(), b"hello", &who.sign(b"hello")).unwrap());
    assert_eq!(who.open_sealed(&seal_for(d.encryption_public_key(), b"probe").unwrap()).unwrap(), b"probe");
}

// ts: RecoveryShamirAndPackages › opens with the secret into the same working keys, and only with it
#[test]
fn rescue_device_comes_back() {
    let (made, secret, blob) = RescueDevice::generate().unwrap();
    assert!(unb64(&blob).unwrap().len() < 500);
    let opened = RescueDevice::open(&secret, &blob).unwrap();
    let public = |d: &RescueDevice| (d.signing_public_key().to_string(), d.encryption_public_key().to_string(), d.fingerprint());
    assert_eq!(public(&opened), public(&made));
    works(&opened);
    assert!(RescueDevice::open(&random::<32>(), &blob).is_err());
}

// ts: RecoveryShamirAndPackages › passwords are 12 unambiguous characters in groups of four
#[test]
fn passwords_of_packages() {
    let ok = |c: char| "abcdefghjkmnpqrstuvwxyz23456789".contains(c);
    for _ in 0..50 {
        let p = package_password();
        let groups: Vec<&str> = p.split('-').collect();
        assert!(groups.len() == 3 && groups.iter().all(|g| g.len() == 4 && g.chars().all(ok)), "{p}");
    }
    assert_eq!(clean_password(" ABCD efgh-JKMN "), "abcdefghjkmn");
}

fn packages(n: usize) -> (RescueDevice, Vec<HelperPackage>) {
    let (device, secret, blob) = RescueDevice::generate().unwrap();
    let package = |(i, share): (usize, &Vec<u8>)| HelperPackage {
        v: 1,
        kind: "mindoodb-recovery-share".into(),
        tenant_id: "acme".into(),
        server_url: Some("https://sync.example.com".into()),
        username: "cn=alice/o=acme".into(),
        setup_doc_id: "rcv_1".into(),
        threshold: 2,
        rescue_signing_key_fingerprint: device.fingerprint(),
        rescue_approval: None,
        rescue_blob: blob.clone(),
        share: b64(share),
        helper: format!("cn=helper{i}/o=acme"),
        created_at: now_ms(),
    };
    let all = shamir::split(&secret, n, 2).unwrap().iter().enumerate().map(package).collect();
    (device, all)
}
fn problem<T>(r: Result<T, RecoveryError>) -> Problem {
    r.err().expect("an error").problem
}

// ts: RecoveryShamirAndPackages › round trip through text and password; any two combine; one alone fails
// ts: RecoveryShamirAndPackages › packages of different setups do not combine; a forged share does not open
#[test]
fn helper_packages() {
    let (device, all) = packages(3);
    let password = package_password();
    let text = all[0].lock(&password).unwrap();
    assert!(text.starts_with("mdbrescue1.") && text.len() < 1700);
    assert_eq!(find_package(&format!("mdbrescue1. Here you go:\n{text}\nGood luck")), Some(text.as_str()));
    assert_eq!(HelperPackage::unlock(&format!(" {text} "), &password.to_uppercase()).unwrap(), all[0]);
    assert_eq!(problem(HelperPackage::unlock(&text, "abcd-efgh-jkmn")), Problem::WrongPassword);
    for damaged in ["nonsense", "mdbrescue1.AAAA", &text[..60]] {
        assert_eq!(problem(HelperPackage::unlock(damaged, &password)), Problem::Malformed);
    }
    assert!(all[0].lock("short").is_err());
    for pair in subsets(&all, 2) {
        let r = Recovery::combine(&pair).unwrap();
        assert_eq!(r.device.signing_public_key(), device.signing_public_key());
        assert_eq!((r.tenant_id.as_str(), r.username.as_str(), r.by_admin), ("acme", "cn=alice/o=acme", false));
        assert_eq!(r.server_url.as_deref(), Some("https://sync.example.com"));
    }
    assert_eq!(problem(Recovery::combine(&all[..1])), Problem::TooFew);
    assert_eq!(problem(Recovery::combine(&[])), Problem::TooFew);
    let forged = |share: String| [all[0].clone(), HelperPackage { share, ..all[1].clone() }];
    assert_eq!(problem(Recovery::combine(&forged(all[0].share.clone()))), Problem::Duplicate);
    assert_eq!(problem(Recovery::combine(&forged(b64(&random::<33>())))), Problem::CannotOpen);
    assert_eq!(problem(Recovery::combine(&[all[0].clone(), packages(2).1[1].clone()])), Problem::Mismatch);
}

// ts: RecoveryProtectionState › needs enough reachable contacts and an active rescue device
#[test]
fn enough_contacts_who_can_help() {
    let state = |status, reachable_contacts| {
        let c = ContactsState { status, contacts: 3, reachable_contacts };
        let p = Protection::new(1, true, Some((c.clone(), 2)), None);
        assert_eq!(p.recovery_contacts, Some(c));
        p.protected
    };
    assert!(!state(Status::Active, 1));
    assert!(!state(Status::WaitingForAdmin, 2));
    assert!(state(Status::Active, 2));
}

// ts: RecoveryProtectionState › counts own devices, contacts and paper; rescue devices are no own devices
#[test]
fn how_well_a_person_is_protected() {
    let (mut f, people_) = crew(&["alice", "bob", "carol"]);
    let [alice, bob, carol] = &people_[..] else { unreachable!() };
    let name = |t: &mindoodb_core::Tenant| t.user().username.clone();
    f.host.set_device_self_grant(&people().admin_key, &name(alice), alice.device_self_grant_key().unwrap().as_deref()).unwrap();
    f.sync("directory");
    let state = || alice.recovery_protection().unwrap();
    let none = Protection { own_devices: 1, self_grant: true, recovery_contacts: None, paper_rescue: None, protected: false };
    assert_eq!(state(), none);

    alice.create_paper_rescue(&Options { label: Some("sheet"), ..Default::default() }).unwrap();
    assert_eq!(state(), Protection { paper_rescue: Some(Status::Active), protected: true, ..none.clone() });
    assert_eq!(alice.remove_paper_rescues().unwrap(), 1);
    assert_eq!(state(), none);

    alice.setup_recovery_contacts(&[&name(bob), &name(carol)], &Options::default()).unwrap();
    let contacts = ContactsState { status: Status::Active, contacts: 2, reachable_contacts: 2 };
    assert_eq!(state(), Protection { recovery_contacts: Some(contacts), protected: true, ..none.clone() });
    alice.remove_recovery_contacts(&[]).unwrap();
    assert_eq!(state(), none);

    let tablet = f.bare(&name(alice)).to_public();
    alice.certify_device(&tablet.user_signing_public_key, &tablet.user_encryption_public_key, Some("tablet")).unwrap();
    assert_eq!(state(), Protection { own_devices: 2, protected: true, ..none.clone() });
    alice.withdraw_certificate(&alice.own_device_certificates().unwrap()[0].fingerprint()).unwrap();
    assert_eq!(state(), none);
}

/// Made with `node interop/recovery.cjs fixture`.
#[test]
fn packages_from_typescript() {
    let v: Value = serde_json::from_str(include_str!("recovery.json")).unwrap();
    let text = |k: &str| v[k].as_str().unwrap();
    let list = |k: &str| v[k].as_array().unwrap().iter().map(|s| s.as_str().unwrap()).collect::<Vec<_>>();
    let all: Vec<HelperPackage> = list("packages").iter().map(|t| HelperPackage::unlock(t, text("password")).unwrap()).collect();
    for pair in subsets(&all, 2) {
        let r = Recovery::combine(&pair).unwrap();
        assert_eq!(r.device.signing_public_key(), text("signingPublicKey"));
        assert_eq!(r.device.encryption_public_key(), text("encryptionPublicKey"));
        assert!(r.by_admin);
        works(&r.device);
    }
    let shares: Vec<Vec<u8>> = list("shares").iter().map(|s| unb64(s).unwrap()).collect();
    assert!(subsets(&shares, 3).iter().all(|s| b64(&shamir::combine(s).unwrap()) == text("secret")));
}

/// For `node interop/recovery.cjs check`.
#[test]
#[ignore]
fn packages_for_typescript() {
    let (device, all) = packages(3);
    let password = package_password();
    let secret = random::<32>();
    let shares: Vec<String> = shamir::split(&secret, 5, 3).unwrap().iter().map(|s| b64(s)).collect();
    let v = json!({
        "password": password,
        "packages": all.iter().map(|p| p.lock(&password).unwrap()).collect::<Vec<_>>(),
        "signingPublicKey": device.signing_public_key(),
        "encryptionPublicKey": device.encryption_public_key(),
        "secret": b64(&secret),
        "shares": shares,
    });
    println!("\n@{v}");
}
