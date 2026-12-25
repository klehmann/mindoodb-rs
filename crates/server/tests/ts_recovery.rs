//! Coming back over a server after all devices were lost. Ported from RecoveryContactsServer,
//! PaperRescueServer and RecoveryAdminApprovalServer.
use mdb_server::http;
use mindoodb_core::db::NewDoc;
use mindoodb_core::join::Approval;
use mindoodb_core::keys::DEFAULT_KEY;
use mindoodb_core::people::UserChange;
use mindoodb_core::recovery::{rescue_join_request, Admission, Options, Recovered, Sheet, Status};
use mindoodb_core::rescue::{package_password, HelperPackage, Problem, Recovery, RecoveryError, RescueDevice};
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::Tenant;
use serde_json::json;

#[path = "../../core/tests/common/mod.rs"]
mod common;
#[path = "../../core/tests/common/crew.rs"]
mod crew;
#[path = "common/net.rs"]
mod net;
use common::*;
use net::*;

fn problem<T>(r: anyhow::Result<T>) -> Problem {
    let e = r.err().expect("an error");
    e.downcast_ref::<RecoveryError>().unwrap_or_else(|| panic!("{e:#}")).problem
}
/// A document that only this person can read.
fn note(m: &Member, text: &str) -> String {
    m.make("notes", NewDoc { readers: Some(vec![]), values: values(json!({ "text": text })), ..Default::default() })
}
fn texts(m: &Member, ids: &[&str]) -> Vec<String> {
    m.pull("notes").unwrap();
    ids.iter().map(|id| m.read("notes", id)["text"].as_str().unwrap().to_string()).collect()
}
fn certify(r: &Recovery, id: &PrivateUserId, label: &str) -> anyhow::Result<Recovered> {
    r.certify(&id.user_signing_key_pair.public_key, &id.user_encryption_key_pair.public_key, Some(label), None)
}
fn certified(t: &Tenant) -> Vec<String> {
    t.own_device_certificates().unwrap().iter().map(|c| c.fingerprint()).collect()
}
/// As the contacts send it.
fn combine(net: &Net, helpers: &[&Member], person: &str) -> Recovery {
    let send = |m: &&Member| {
        let (p, password) = (m.t.recovery_helper_package(person, Some(&net.url)).unwrap(), package_password());
        assert_eq!((p.username.as_str(), p.tenant_id.as_str()), (person, T));
        HelperPackage::unlock(&p.lock(&password).unwrap(), &password).unwrap()
    };
    Recovery::combine(&helpers.iter().map(send).collect::<Vec<_>>()).unwrap()
}
fn net() -> Net {
    Net::with(http::Options { device_requests: 100, ..Default::default() })
}
fn may_add_devices(net: &Net, m: &Member) {
    net.host.set_device_self_grant(admin(), &m.name, m.t.device_self_grant_key().unwrap().as_deref()).unwrap();
    net.tell(&[m]);
}

// ts: RecoveryContactsServer › two of three contacts bring Alice onto a new device; one alone cannot
#[test]
fn contacts_bring_a_person_back() {
    let net = net();
    let [alice, bob, carol, dave, eve] = ["alice", "bob", "carol", "dave", "eve"].map(|n| net.join(n));
    may_add_devices(&net, &alice);
    net.tell(&[&bob, &carol, &dave, &eve]);
    let before = note(&alice, "before");

    let try_with = |names: &[&str]| alice.t.setup_recovery_contacts(names, &Options::default());
    assert_eq!(problem(try_with(&[&bob.name, " ", &bob.name.to_lowercase()])), Problem::TooFewContacts);
    assert_eq!(problem(try_with(&[&bob.name, &alice.name])), Problem::ContactIsSelf);
    let nobody = name("nobody");
    let e = try_with(&[&bob.name, &nobody]).unwrap_err().downcast::<RecoveryError>().unwrap();
    assert_eq!((e.problem, e.usernames), (Problem::ContactWithoutKey, vec![nobody]));

    let named = Options { label: Some("Rettungsgerät"), ..Default::default() };
    let (setup, for_admin) = alice.t.setup_recovery_contacts(&[&bob.name, &carol.name, &dave.name], &named).unwrap();
    assert_eq!(for_admin, Default::default());
    let contacts: Vec<_> = setup.content.contacts.iter().map(|c| &c.username).collect();
    assert_eq!((setup.content.threshold, contacts), (2, vec![&bob.name, &carol.name, &dave.name]));
    assert_eq!(alice.t.recovery_contacts().unwrap().unwrap(), setup);
    let first = &setup.content.owner.rescue_device.signing_key_fingerprint;
    assert_eq!(&certified(&alice.t), std::slice::from_ref(first));

    // The rescue device gets the new key as well.
    alice.t.rotate_user_key().unwrap();
    let after = note(&alice, "after");
    alice.send(UD);
    alice.send("notes");

    for m in [&bob, &carol, &eve] {
        m.pull(UD).unwrap();
    }
    let asked = bob.t.recovery_contact_requests().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!((&asked[0].doc_id, &asked[0].username, asked[0].threshold), (&setup.doc_id, &alice.name, 2));
    assert_eq!(eve.t.recovery_contact_requests().unwrap(), []);
    assert_eq!(problem(eve.t.recovery_helper_package(&alice.name, None)), Problem::NotAContact);
    assert_eq!(problem(eve.t.recovery_helper_package(&bob.name, None)), Problem::NoSetup);

    // All devices are gone.
    let phone = net.fresh_id(&alice.name);
    assert!(net.arrive(&phone).is_none());
    let recovery = combine(&net, &[&bob, &carol], &alice.name);
    assert_eq!(recovery.server_url.as_ref(), Some(&net.url));
    let done = certify(&recovery, &phone, "New phone").unwrap();
    assert_eq!((done.tenant_id.as_str(), &done.username, &done.rescue_fingerprint), (T, &alice.name, first));
    let phone = net.arrive(&phone).unwrap();
    assert!(phone.t.keys().get(T, DEFAULT_KEY).is_some());
    assert_eq!(texts(&phone, &[&before, &after]), ["before", "after"]);
    assert!(phone.t.can_certify_devices().unwrap());

    // The same contacts again, and the used rescue device goes.
    let renew = |m: &Member, used: &str| {
        let old = m.t.recovery_contacts().unwrap().unwrap();
        let names: Vec<&str> = old.content.contacts.iter().map(|c| c.username.as_str()).collect();
        let new = m.t.setup_recovery_contacts(&names, &Options { withdraw: &[used], ..Default::default() }).unwrap().0;
        assert_ne!(new.doc_id, old.doc_id);
        m.send(UD);
        assert!(!certified(&m.t).contains(&used.to_string()));
        (old.doc_id, new)
    };
    let (old, second) = renew(&phone, &done.rescue_fingerprint);
    assert_eq!(old, setup.doc_id);
    let other = net.fresh_id(&alice.name);
    assert_eq!(problem(certify(&recovery, &other, "x")), Problem::NotCertified);
    bob.pull(UD).unwrap();
    assert_eq!(bob.t.recovery_contact_requests().unwrap()[0].doc_id, second.doc_id);

    // Once more. The phone, which certified this rescue device, was itself certified by one
    // that is withdrawn now. That was before, so it still counts.
    dave.pull(UD).unwrap();
    let recovery = combine(&net, &[&bob, &dave], &alice.name);
    assert_eq!(recovery.device.fingerprint(), second.content.owner.rescue_device.signing_key_fingerprint);
    let done = certify(&recovery, &other, "Second new phone").unwrap();
    let third = net.arrive(&other).unwrap();
    assert!(third.t.keys().get(T, DEFAULT_KEY).is_some());
    assert_eq!(texts(&third, &[&before, &after]), ["before", "after"]);
    assert!(third.t.can_certify_devices().unwrap());
    let (old, _) = renew(&third, &done.rescue_fingerprint);
    assert_eq!(old, second.doc_id);
    assert_eq!(problem(certify(&recovery, &net.fresh_id(&alice.name), "x")), Problem::NotCertified);

    phone.pull(UD).unwrap();
    assert_eq!(phone.t.remove_recovery_contacts(&[]).unwrap(), 1);
    assert_eq!(phone.t.recovery_contacts().unwrap(), None);
    // Bob has not heard of it.
    assert!(bob.t.recovery_helper_package(&alice.name, None).is_ok());
    phone.send(UD);
    bob.pull(UD).unwrap();
    assert_eq!(problem(bob.t.recovery_helper_package(&alice.name, None)), Problem::NoSetup);
}

// ts: PaperRescueServer › a printed sheet brings Alice onto a new device; an older sheet is withdrawn
#[test]
fn paper_brings_a_person_back() {
    let net = net();
    let alice = net.join("alice");
    may_add_devices(&net, &alice);
    let before = note(&alice, "before");
    let named = Options { label: Some("Notfallausdruck"), ..Default::default() };
    let sheets = || alice.t.paper_rescues().unwrap().into_iter().map(|s| s.doc_id).collect::<Vec<_>>();
    let first = alice.t.create_paper_rescue(&named).unwrap().0;
    assert_eq!((first.tenant_id.as_str(), &first.username, sheets()), (T, &alice.name, vec![first.doc_id.clone()]));
    alice.t.rotate_user_key().unwrap();
    let after = note(&alice, "after");
    let second = alice.t.create_paper_rescue(&named).unwrap().0;
    assert_eq!(sheets(), std::slice::from_ref(&second.doc_id));
    assert_eq!(certified(&alice.t), std::slice::from_ref(&second.rescue_signing_key_fingerprint));
    assert_eq!(alice.t.rescue_signing_keys().unwrap().len(), 1);
    alice.send(UD);
    alice.send("notes");

    let printed: Sheet = serde_json::from_str(&json!(second).to_string()).unwrap();
    assert_eq!(printed, second);
    let mixed = Sheet { secret: first.secret.clone(), ..printed.clone() };
    assert!(mixed.open(None).is_err());

    let phone = net.fresh_id(&alice.name);
    assert_eq!(problem(certify(&printed.open(None).unwrap(), &phone, "x")), Problem::NoServer);
    assert_eq!(problem(certify(&first.open(Some(&net.url)).unwrap(), &phone, "x")), Problem::NotCertified);
    let done = certify(&printed.open(Some(&net.url)).unwrap(), &phone, "Restored from paper").unwrap();
    assert_eq!(done.username, alice.name);
    let elsewhere = Sheet { tenant_id: "elsewhere".into(), ..printed.clone() };
    assert_eq!(problem(certify(&elsewhere.open(Some(&net.url)).unwrap(), &phone, "x")), Problem::TenantNotFound);
    let phone = net.arrive(&phone).unwrap();
    assert!(phone.t.keys().get(T, DEFAULT_KEY).is_some());
    assert_eq!(texts(&phone, &[&before, &after]), ["before", "after"]);
    // It stays valid, like a printout in a drawer.
    assert_eq!(phone.t.paper_rescues().unwrap()[0].doc_id, second.doc_id);
    assert_eq!(phone.t.remove_paper_rescues().unwrap(), 1);
    assert_eq!(phone.t.paper_rescues().unwrap(), []);
}

// ts: RecoveryAdminApprovalServer › contacts and paper without self-grant: admin admits, rescue device wraps the new device
#[test]
fn an_administrator_lets_the_rescue_device_in() {
    let net = net();
    let [alice, bob, carol] = ["alice", "bob", "carol"].map(|n| net.join(n));
    net.tell(&[&alice, &bob]);
    assert!(!alice.t.can_certify_devices().unwrap());
    let id = note(&alice, "only alice");
    alice.send("notes");

    let names = [bob.name.as_str(), &carol.name];
    let alone = Options { without_admin: true, ..Default::default() };
    assert_eq!(problem(alice.t.setup_recovery_contacts(&names, &alone)), Problem::SelfGrantRequired);
    assert_eq!(problem(alice.t.create_paper_rescue(&alone)), Problem::SelfGrantRequired);
    let (setup, for_admin) = alice.t.setup_recovery_contacts(&names, &Options::default()).unwrap();
    let rescue = &setup.content.owner.rescue_device;
    assert_eq!((rescue.admission, &rescue.certificate_doc_id), (Admission::Admin, &None));
    let request = for_admin.join_request_uri.unwrap();
    assert!(request.starts_with("mdb://join-request/"));
    let status = || alice.t.recovery_contacts_status().unwrap().unwrap();
    assert_eq!(status(), Status::WaitingForAdmin);

    // Like one more device of Alice.
    let let_in = |uri: &str| {
        let r = mindoodb_core::join::JoinRequest::from_uri(uri).unwrap();
        net.host.approve_join(admin(), &r, &Approval { username: Some(&alice.name), ..Default::default() }).unwrap();
        net.push_directory();
        alice.pull("directory").unwrap();
    };
    let_in(&request);
    assert_eq!(status(), Status::WaitingForKey);

    // A device that the administrator plants, with a setup that names it.
    let (planted, ..) = RescueDevice::generate().unwrap();
    let_in(&rescue_join_request(&planted, "Rescue device").to_uri().unwrap());
    let mut forged = alice.read(UD, &setup.doc_id);
    forged.as_object_mut().unwrap().retain(|k, _| !k.starts_with('_'));
    forged["createdAt"] = json!(mindoodb_core::now_ms() + 1000);
    forged["rescueDevice"]["signingPublicKey"] = json!(planted.signing_public_key());
    forged["rescueDevice"]["encryptionPublicKey"] = json!(planted.encryption_public_key());
    forged["rescueDevice"]["signingKeyFingerprint"] = json!(planted.fingerprint());
    alice.make(UD, NewDoc { id_prefix: Some("rcv"), key_id: Some(DEFAULT_KEY), values: values(forged), ..Default::default() });

    // Only her own gets the key.
    alice.t.reconcile_user_keys(false).unwrap();
    assert_eq!(status(), Status::Active);
    let waiting = alice.t.pending_user_key_devices().unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].encryption_public_key.as_deref(), Some(planted.encryption_public_key()));
    assert_eq!(alice.t.recovery_contacts().unwrap().unwrap().doc_id, setup.doc_id);
    alice.send(UD);

    let (sheet, for_admin) = alice.t.create_paper_rescue(&Options { label: Some("Recovery printout"), ..Default::default() }).unwrap();
    assert!(sheet.admission == Admission::Admin && for_admin.join_request_uri.is_some());
    assert_eq!(alice.t.paper_rescue_status().unwrap(), Some(Status::WaitingForAdmin));
    assert!(sheet.open(Some(&net.url)).unwrap().by_admin);

    // Coming back.
    for m in [&bob, &carol] {
        m.pull(UD).unwrap();
    }
    let recovery = combine(&net, &[&bob, &carol], &alice.name);
    assert!(recovery.by_admin);
    let phone = net.fresh_id(&alice.name);
    assert!(certify(&recovery, &phone, "x").is_err());
    let approve = |id: &PrivateUserId| recovery.approve(&id.user_encryption_key_pair.public_key, None);
    assert_eq!(problem(approve(&phone)), Problem::DeviceNotOnGrant);
    let_in(&phone.join_request(Some("New phone")).to_uri().unwrap());
    assert_eq!(approve(&phone).unwrap().username, alice.name);
    let phone = net.arrive(&phone).unwrap();
    assert_eq!(crew::settle(&phone.t), mindoodb_core::person::State::Approved);
    assert_eq!(texts(&phone, &[&id]), ["only alice"]);

    // A new setup names what the administrator has to remove. Then the packages are void.
    let (_, for_admin) = phone.t.setup_recovery_contacts(&names, &Options::default()).unwrap();
    assert_eq!(for_admin.remove, std::slice::from_ref(&rescue.signing_key_fingerprint));
    let revoke = UserChange { revoke: &[&rescue.signing_public_key], ..Default::default() };
    net.host.update_user(admin(), &alice.name, &revoke).unwrap();
    net.push_directory();
    assert_eq!(problem(approve(&net.fresh_id(&alice.name))), Problem::NotCertified);
}
