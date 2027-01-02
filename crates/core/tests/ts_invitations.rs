//! Invitation links and the proofs behind them. Ported from JoinRequestInvitations.
use mindoodb_core::admins::NewAdmin;
use mindoodb_core::db::NewDoc;
use mindoodb_core::invitations::*;
use mindoodb_core::join::{Delivery, JoinRequest};
use mindoodb_core::join_inbox::{Decision, Match};
use mindoodb_core::keys::PUBLIC_INFOS_KEY;
use mindoodb_core::people::Device;
use mindoodb_core::{now_ms, Identity, Tenant};
use serde_json::json;

mod common;
#[path = "common/crew.rs"]
mod crew;
use common::*;

const INBOX: &str = "joinrequests";
const PRINT: &str = "abcdefghijklmnopqrstuv";

fn link(server: &str, id: &str, nonce: Option<&str>, label: Option<&str>) -> InvitationLink {
    InvitationLink {
        server_url: server.into(),
        tenant_id: "acme".into(),
        invitation_id: id.into(),
        nonce: nonce.map(String::from),
        key_fingerprint: PRINT.into(),
        admin_fingerprint: None,
        tenant_label: label.map(String::from),
    }
}
fn device(i: usize) -> Identity {
    crew::identity(i).unlock(PW).unwrap()
}

// ts: JoinRequestInvitations › link fragment round trip, with and without nonce
#[test]
fn links() {
    let (id, nonce) = (new_invitation_id(), new_nonce());
    assert!(is_invitation_id(&id) && nonce.len() == 22);
    let fragment = link("https://sync.example.com/", &id, Some(&nonce), None).fragment();
    assert!(!fragment.contains('#'));
    let whole = InvitationLink::parse(&format!("https://haven.example/welcome/join#{fragment}")).unwrap();
    assert_eq!(whole, link("https://sync.example.com", &id, Some(&nonce), None));
    let shared = link("https://s", &id, None, None);
    assert_eq!(InvitationLink::parse(&shared.fragment()), Some(shared.clone()));
    let pinned = InvitationLink { admin_fingerprint: Some(new_nonce()), ..shared.clone() };
    assert_eq!(InvitationLink::parse(&pinned.fragment()), Some(pinned));
    let broken = InvitationLink { admin_fingerprint: Some("short".into()), ..shared };
    assert_eq!(InvitationLink::parse(&broken.fragment()), None);

    assert_eq!(InvitationLink::parse("#s=ftp://x&t=a&i=bad&f=x"), None);
    assert_eq!(InvitationLink::parse(&link("ftp://s", &id, None, None).fragment()), None);
    assert_eq!(InvitationLink::parse(&link("https://s", "bad", None, None).fragment()), None);
    assert_eq!(InvitationLink::parse(&link("https://s", &id, Some("short"), None).fragment()), None);

    let label = |l: &str| InvitationLink::parse(&link("https://s", &id, None, Some(l)).fragment()).unwrap().tenant_label;
    assert_eq!(label("  Schule am See & Co.\n").as_deref(), Some("Schule am See & Co."));
    assert_eq!(label("Übung\t50 % + mehr").as_deref(), Some("Übung 50 % + mehr"));
    assert_eq!(label(" \n "), None);
    let long = format!("s=https%3A%2F%2Fs&t=acme&i={id}&f={PRINT}&l={}", "x".repeat(200));
    assert_eq!(InvitationLink::parse(&long).unwrap().tenant_label.unwrap().len(), 80);
}

// ts: JoinRequestInvitations › invitee prefill opens only with its link nonce
#[test]
fn invitee() {
    let text = |s: &str| Some(s.to_string());
    let gerda = Invitee {
        first_name: text("Gerda"),
        last_name: text("Meier"),
        username: text("cn=Gerda Meier/o=Acme"),
        email: text("gerda@example.com"),
    };
    let nonce = new_nonce();
    let sealed = gerda.seal(&nonce).unwrap();
    assert!(!sealed.contains("Gerda"));
    assert_eq!(Invitee::open(&nonce, &sealed), Some(gerda));
    assert_eq!(Invitee::open(&new_nonce(), &sealed), None);
    assert_eq!(Invitee::open(&nonce, "not base64!"), None);
    assert_eq!(Invitee::open(&nonce, &Invitee::default().seal(&nonce).unwrap()), None);
}

// ts: JoinRequestInvitations › HMAC binds the request to the nonce
#[test]
fn proof() {
    let who = crew::identity(0);
    let request = who.join_request(None);
    let of = |r: &JoinRequest| RequestHash::of("acme", "aaaaaaaaaaaaaaaa", r);
    let (nonce, hash) = (new_nonce(), of(&request));
    let proof = hash.proof(&nonce).unwrap();
    assert!(hash.is_proven_by(&nonce, &proof));
    assert!(!hash.is_proven_by(&new_nonce(), &proof));
    let other = JoinRequest { username: Some("cn=x/o=b".into()), ..request.clone() };
    assert!(!of(&other).is_proven_by(&nonce, &proof));
    assert_ne!(RequestHash::of("other", "aaaaaaaaaaaaaaaa", &request), hash);
    let code = hash.code();
    let digits = |s: &str| s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit());
    assert!(code.split_once(' ').is_some_and(|(a, b)| digits(a) && digits(b)), "{code}");
    assert!(!nonce_hash(&nonce).contains(&nonce));
}

// ts: JoinRequestInvitations › admin seal opens for each admin and keeps wraps on re-seal
#[test]
fn admin_seal() {
    let (a, b, c) = (device(0), device(1), device(2));
    let key = |i: &Identity| i.encryption_public_pem().unwrap();
    let seal = AdminSeal::new(b"secret list", &[key(&a), key(&b)]).unwrap();
    let opened = seal.open(&b).unwrap().unwrap();
    assert_eq!(opened.content, b"secret list");
    assert!(seal.open(&c).unwrap().is_none());
    // An administrator who came later. The others stay.
    let again = opened.seal(b"secret list", &[key(&a), key(&c)]).unwrap();
    assert_eq!(again.wraps.len(), 3);
    for who in [&b, &c] {
        assert_eq!(again.open(who).unwrap().unwrap().content, b"secret list");
    }
    assert_eq!(key_fingerprint(&key(&a)).unwrap().len(), 22);
}

/// What `interop/invitations.cjs` made with TypeScript.
#[test]
fn from_typescript() {
    let v: serde_json::Value = serde_json::from_str(include_str!("invitations.json")).unwrap();
    let text = |k: &str| v[k].as_str().unwrap();
    let id: mindoodb_core::user::PrivateUserId = serde_json::from_value(v["admin"].clone()).unwrap();
    let link = InvitationLink::parse(text("fragment")).unwrap();
    assert_eq!(link.fragment(), text("fragment"));
    assert_eq!(link.key_fingerprint, key_fingerprint(&id.user_encryption_key_pair.public_key).unwrap());
    let nonce = link.nonce.as_deref().unwrap();
    assert_eq!(nonce_hash(nonce), text("nonceHash"));
    let gerda = Invitee::open(nonce, text("prefill")).unwrap();
    assert_eq!((gerda.first_name.as_deref(), gerda.last_name, gerda.email.as_deref()), (Some("Gerda"), None, Some("gerda@example.com")));
    let request = JoinRequest {
        username: Some(text("username").into()),
        user_public_key: Some(id.user_encryption_key_pair.public_key.clone()),
        device_self_grant_public_key: None,
        label: None,
        ..id.join_request(None)
    };
    let hash = RequestHash::of("acme", &link.invitation_id, &request);
    assert_eq!((hash.proof(nonce).unwrap().as_str(), hash.code().as_str()), (text("proof"), text("code")));
    let seal: AdminSeal = serde_json::from_value(v["seal"].clone()).unwrap();
    assert_eq!(seal.open(&id.unlock(PW).unwrap()).unwrap().unwrap().content, b"secret list");
}

fn new_open<'a>(server: &'a str) -> NewInvitation<'a> {
    NewInvitation { server_signing_key: Some(server), label: Some("Team"), ..NewInvitation::new(LinkKind::Open, "https://s/") }
}

/// The list of an invitation, and administrators who come later.
#[test]
fn the_list() {
    let t = tenant();
    let admin = &people().admin_key;
    let key = &people().other.user_signing_key_pair.public_key;
    let rows = [
        NewRow { first_name: Some(" Jane "), username: Some("Jane Doe/Acme"), ..Default::default() },
        NewRow { login_type: Some("email"), login_value: Some("max@example.com"), ..Default::default() },
    ];
    let i = t.create_invitation(admin, &NewInvitation { kind: LinkKind::Personal, rows: &rows, ..new_open(key) }).unwrap();
    let first = i.rows.clone().unwrap();
    assert_eq!(first[0].person.username.as_deref(), Some("cn=Jane Doe/o=Acme"));
    // Nothing to say about the second one.
    assert_eq!((i.nonce_hashes.len(), i.prefills.as_ref().unwrap().len()), (2, 1));
    let entries = t.open_db("directory").unwrap().store().doc_entries(&format!("invite_{}", i.id)).unwrap();
    assert_eq!(entries[0].meta.decryption_key_id, PUBLIC_INFOS_KEY);
    assert!(t.invitations(None).unwrap()[0].rows.is_none());

    // Jane keeps her link, Max is taken off, someone comes on.
    let next = [
        NewRow { row_id: Some(&first[0].row_id), first_name: Some("Janet"), ..Default::default() },
        NewRow { first_name: Some("Tom"), ..Default::default() },
    ];
    t.set_invitation_rows(admin, &i.id, &next, None).unwrap();
    let change = RowChange { row_id: &first[0].row_id, status: RowStatus::Sent, join_request_doc_id: None };
    t.set_invitation_status(admin, &i.id, &[change]).unwrap();
    let now = t.invitations(Some(admin)).unwrap().remove(0);
    let rows = now.rows.clone().unwrap();
    assert_eq!((rows[0].nonce.clone(), rows[0].status), (first[0].nonce.clone(), RowStatus::Sent));
    assert!(rows.iter().all(|r| r.nonce != first[1].nonce) && rows[1].status == RowStatus::New);
    assert_eq!((now.label.as_deref(), now.nonce_hashes.len()), (Some("Team"), 2));
    let hash = rows[1].nonce_hash.as_ref().unwrap();
    let tom = Invitee::open(rows[1].nonce.as_deref().unwrap(), &now.prefills.as_ref().unwrap()[hash]);
    assert_eq!(tom.unwrap().first_name.as_deref(), Some("Tom"));
    assert!(why(t.end_invitation(admin, "aaaaaaaaaaaaaaaa")).contains("not found"));

    // A second administrator cannot open it until the first one seals it again.
    let (id, second) = (crew::identity(0), device(0));
    let new = NewAdmin {
        signing_public_key: &id.user_signing_key_pair.public_key,
        encryption_public_key: &id.user_encryption_key_pair.public_key,
        name: "Second",
        ..Default::default()
    };
    let root = Device::new(admin_pem(), &admin.encryption_public_pem().unwrap(), None);
    t.add_administrator(admin, "cn=admin/o=testtenant", &[root]).unwrap();
    t.add_admin_key(admin, &new).unwrap();
    assert!(!t.invitations(Some(&second)).unwrap()[0].is_readable());
    assert!(why(t.end_invitation(&second, &i.id)).contains("another admin has to re-seal it first"));
    assert_eq!(t.reseal_invitations(admin).unwrap(), std::slice::from_ref(&i.id));
    assert!(t.reseal_invitations(admin).unwrap().is_empty());
    assert!(t.end_invitation(&second, &i.id).unwrap().ended);
    assert!(t.invitation(&i.id).unwrap().unwrap().ended);
}

/// Requests count if the server signed them that an administrator named, also in a
/// tenant that lets nobody do anything.
// ts: JoinRequestInvitations › the load path drops forbidden entries
#[test]
fn who_may_write_requests() {
    let admin = &people().admin_key;
    let (server, member) = (device(0), people().me.unlock(PW).unwrap());
    let request = |id| {
        let v = json!({ "form": "joinrequest", "status": "pending", "receivedAt": 1, "expiresAt": now_ms() + 60_000, "invitationId": "x" });
        let values = v.as_object().cloned().unwrap();
        NewDoc { id: Some(id), assume_unique_id: true, key_id: Some(PUBLIC_INFOS_KEY), values, ..Default::default() }
    };
    let new = |t: &Tenant, id, who| {
        let db = t.open_db(INBOX).unwrap().without_precheck();
        db.create_docs(&[NewDoc { signer: Some(who), ..request(id) }]).map(|_| ())
    };
    let ids = |t: &Tenant| t.open_db(INBOX).unwrap().doc_ids(&[]).unwrap();
    // Here both may write, and the member decides as well.
    let forger = tenant();
    assert!(why(new(&forger, "jr_server", &server)).contains("only the server"));
    for key in [&server, &member] {
        forger.create_invitation(admin, &new_open(&key.signing_public_pem)).unwrap();
    }
    new(&forger, "jr_server", &server).unwrap();
    new(&forger, "jr_member", &member).unwrap();
    assert!(new(&forger, "other_server", &server).is_err());
    assert!(!forger.is_trusted(&server.signing_public_pem).unwrap());
    let id = &people().me;
    let rights = NewAdmin {
        signing_public_key: &id.user_signing_key_pair.public_key,
        encryption_public_key: &id.user_encryption_key_pair.public_key,
        name: "Me",
        ..Default::default()
    };
    forger.add_admin_key(admin, &rights).unwrap();
    let db = forger.open_db(INBOX).unwrap();
    let state = |t: &Tenant| t.open_db(INBOX).unwrap().get("jr_server").unwrap().to_json().unwrap()["status"].clone();
    db.edit_with(&member, &mut db.get("jr_server").unwrap(), |d| d.set("status", json!("rejected"))).unwrap();
    assert_eq!((ids(&forger).len(), state(&forger)), (2, json!("rejected")));

    let t = tenant();
    pull(&t.open_db(INBOX).unwrap(), &db);
    assert!(ids(&t).is_empty());
    t.create_invitation(admin, &new_open(&server.signing_public_pem)).unwrap();
    assert_eq!((ids(&t), state(&t)), (vec!["jr_server".to_string()], json!("pending")));
    let r = t.join_requests(admin, false).unwrap().remove(0);
    assert_eq!((r.problems, r.matches), (vec!["unknown_invitation"], Match::Invalid));

    t.set_policy(admin, None, &[("enforceAccessControl", json!(true))]).unwrap();
    assert_eq!(ids(&t), ["jr_server"]);
    t.decide_join_request(admin, "jr_server", Decision::Rejected).unwrap();
    assert!(t.join_requests(admin, false).unwrap().is_empty());
    assert_eq!(t.join_requests(admin, true).unwrap().len(), 1);
    assert_eq!(t.purge_decided_requests().unwrap().len(), 1);
}

/// What a server hands out is the tenant of the link, or it is refused.
#[test]
fn another_tenant() {
    let (root, other) = (admin_pem(), &people().me.user_signing_key_pair.public_key);
    let d = |tenant: &str, admin: &str| Delivery { tenant_id: tenant.into(), admin_signing_public_key: admin.into(), ..Default::default() };
    let print = key_fingerprint(root).unwrap();
    d("acme", root).expect("Acme", Some(&print)).unwrap();
    d("acme", other).expect("acme", None).unwrap();
    for wrong in [d("acme", other), d("other", root), d("acme", "no key")] {
        assert!(why(wrong.expect("acme", Some(&print))).contains("another tenant"));
    }
    assert!(d("other", root).expect("acme", None).is_err());
}
