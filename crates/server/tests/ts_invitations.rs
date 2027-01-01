//! From an invitation to a member of the tenant, over a real server. Ported from
//! JoinRequestInboxServer.
use mdb_server::http;
use mindoodb_core::invitations::*;
use mindoodb_core::join_inbox::*;
use mindoodb_core::transfer::Peer;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{now_ms, Tenant};
use serde_json::{json, Value};

#[path = "../../core/tests/common/mod.rs"]
mod common;
#[path = "../../core/tests/common/crew.rs"]
mod crew;
#[path = "common/net.rs"]
mod net;
use common::*;
use net::*;

const INBOX: &str = "joinrequests";

fn net_with(join: Value) -> (Net, Dir) {
    let dir = Dir::new("join-config");
    std::fs::create_dir_all(&dir.0).unwrap();
    let file = dir.0.join("config.json");
    std::fs::write(&file, json!({ "capabilities": {}, "joinRequests": join }).to_string()).unwrap();
    (Net::with(http::Options { config_file: Some(file), ..Default::default() }), dir)
}
fn refused<T>(r: anyhow::Result<T>) -> (u16, String) {
    let e = r.err().expect("refused");
    let e = e.downcast_ref::<InvitationRefused>().unwrap_or_else(|| panic!("{e:#}"));
    (e.status, e.code.clone().unwrap_or_default())
}
fn ask(link: &InvitationLink, id: &PrivateUserId, message: &str) -> anyhow::Result<Sent> {
    link.send(&id.unlock(PW).unwrap(), &id.join_request(Some("Laptop")), Some(message))
}
fn raw(url: &str) -> Value {
    serde_json::from_slice(&ureq::get(url).call().unwrap().body_mut().read_to_vec().unwrap()).unwrap()
}
fn state(net: &Net, id: &str) -> String {
    request_state(&net.url, T, id).unwrap().status
}

// ts: JoinRequestInboxServer › personal link: request, match, admit, discover, purge
#[test]
fn from_link_to_member() {
    let (net, _config) = net_with(json!({ "maxRequestsPerIpPerHour": 6 }));
    let host = &net.host;
    let person = |first, last, email| NewRow { first_name: Some(first), last_name: Some(last), email, ..Default::default() };
    let rows = [
        NewRow { username: Some("Jane Doe/testtenant"), ..person("Jane", "Doe", Some("jane@example.com")) },
        NewRow { username: Some("Max Muster/testtenant"), ..person("Max", "Muster", None) },
    ];
    let new = NewInvitation { label: Some("Kollegium"), rows: &rows, ..NewInvitation::new(LinkKind::Personal, &net.url) };
    let personal = host.create_invitation(admin(), &new).unwrap();
    let shared = NewInvitation { max_uses: Some(1), ..NewInvitation::new(LinkKind::Open, &net.url) };
    let shared = host.create_invitation(admin(), &shared).unwrap();
    net.push_directory();
    let list = personal.rows.clone().unwrap();
    assert_eq!(list[0].person.username.as_deref(), Some("cn=Jane Doe/o=testtenant"));
    assert!(host.invitations(None).unwrap().iter().all(|i| i.rows.is_none()));

    // The label is in the link only.
    let link = personal.link(T, Some(&list[0]), Some("Schule am See")).unwrap();
    let link = InvitationLink::parse(&format!("https://haven.example/welcome/join#{}", link.fragment())).unwrap();
    assert_eq!((&link.nonce, link.tenant_label.as_deref()), (&list[0].nonce, Some("Schule am See")));
    // Her name is for who has the link.
    let seen = link.fetch().unwrap();
    assert_eq!(seen.invitee.unwrap(), list[0].person);
    let url = format!("{}/{T}/invitations/{}", net.url, personal.id);
    assert!(raw(&url).get("prefill").is_none() && raw(&url).get("tenantLabel").is_none());
    let with_hash = raw(&format!("{url}?nonceHash={}", nonce_hash(link.nonce.as_deref().unwrap())));
    assert!(with_hash["prefill"].as_str().is_some_and(|p| !p.contains("Jane")) && with_hash.get("invitee").is_none());
    assert_eq!(InvitationLink { nonce: None, ..link.clone() }.fetch().unwrap().invitee, None);
    let wrong = InvitationLink { key_fingerprint: "AAAAAAAAAAAAAAAAAAAAAA".into(), ..link.clone() };
    assert!(why(wrong.fetch()).contains("does not match"));

    // The second request takes the place of the first.
    let jane = net.device_id(name("jane-device"));
    let (first, second) = (ask(&link, &jane, "Hallo!").unwrap(), ask(&link, &jane, "Hallo nochmal!").unwrap());
    assert!(first.id.starts_with("jr_") && first.id != second.id);
    assert_eq!((state(&net, &first.id).as_str(), state(&net, &second.id).as_str()), ("replaced", "pending"));
    let thief = net.fresh_id("CN=thief/O=testtenant");
    assert_eq!(refused(ask(&link, &thief, "")), (409, "nonce_used".into()));

    // Members see how many wait, but not who.
    let me = people().me.unlock(PW).unwrap();
    assert_eq!(waiting_requests(&net.url, T, &me).unwrap(), 1);
    assert_eq!(refused(waiting_requests(&net.url, T, &thief.unlock(PW).unwrap())).0, 403);
    let inbox = host.open_db(INBOX).unwrap();
    let as_member = mindoodb_core::HttpClient::login(&net.url, T, INBOX, &me);
    assert!(as_member.and_then(|c| inbox.pull_from(&c, &Default::default())).is_err());

    host.sync_join_requests(&net.url, admin()).unwrap();
    let items = host.join_requests(admin(), false).unwrap();
    assert_eq!(items.len(), 1);
    let item = &items[0];
    assert_eq!((&item.doc_id, item.matches, item.problems.len()), (&second.id, Match::Proven, 0));
    assert_eq!(item.row.as_ref().unwrap().row_id, list[0].row_id);
    assert_eq!(item.username.as_deref(), Some("cn=Jane Doe/o=testtenant"));
    assert_eq!((item.message.as_deref(), item.invitation_label.as_deref()), (Some("Hallo nochmal!"), Some("Kollegium")));

    let done = host.admit_join_requests(admin(), &items, &Admit { server_url: Some(&net.url), ..Default::default() }).unwrap();
    assert_eq!(done, [Admitted { doc_id: second.id.clone(), username: item.username.clone(), error: None }]);
    net.push_directory();
    host.sync_join_requests(&net.url, admin()).unwrap();
    let after = host.invitations(Some(admin())).unwrap().into_iter().find(|i| i.id == personal.id).unwrap().rows.unwrap();
    assert_eq!((after[0].status, after[0].join_request_doc_id.as_ref()), (RowStatus::Admitted, Some(&second.id)));

    // Her device finds the tenant, and the request is gone everywhere.
    let found = mindoodb_core::join::discover(&net.url, &jane.unlock(PW).unwrap()).unwrap();
    let found = found.iter().find(|d| d.tenant_id == T).unwrap();
    let (joined, _) = Tenant::enter(&net.url, found, &jane, PW, jane.new_key_bag(PW).unwrap(), None).unwrap();
    let key = &jane.user_signing_key_pair.public_key;
    assert_eq!(joined.user_of_device(key).unwrap().as_deref(), Some("cn=Jane Doe/o=testtenant"));
    host.sync_join_requests(&net.url, admin()).unwrap();
    assert!(host.open_db(INBOX).unwrap().doc_ids(&[]).unwrap().is_empty());
    assert_eq!(state(&net, &second.id), "accepted");

    // The shared link works for one device. The code is all there is to compare.
    let link = InvitationLink::parse(&shared.link(T, None, None).unwrap().fragment()).unwrap();
    assert_eq!(link.nonce, None);
    let (bob, eve) = (net.fresh_id("CN=bob/O=testtenant"), net.fresh_id("CN=eve/O=testtenant"));
    let bobs = ask(&link, &bob, "").unwrap();
    assert_eq!(refused(ask(&link, &eve, "")), (409, "invitation_used_up".into()));
    host.sync_join_requests(&net.url, admin()).unwrap();
    let items = host.join_requests(admin(), false).unwrap();
    assert_eq!((items.len(), items[0].matches, items[0].code.as_ref()), (1, Match::Unverified, Some(&bobs.code)));

    let take_back = |id: &PrivateUserId| withdraw_request(&net.url, T, &bobs.id, &id.unlock(PW).unwrap());
    assert_eq!(refused(take_back(&eve)).0, 403);
    take_back(&bob).unwrap();
    assert_eq!(state(&net, &bobs.id), "withdrawn");
    host.sync_join_requests(&net.url, admin()).unwrap();
    assert!(host.join_requests(admin(), false).unwrap().is_empty());

    // An invitation that has ended. Its request is the sixth from here.
    host.end_invitation(admin(), &personal.id).unwrap();
    net.push_directory();
    let link = personal.link(T, Some(&list[1]), None).unwrap();
    let max = net.fresh_id("CN=max/O=testtenant");
    assert_eq!(refused(ask(&link, &max, "")), (410, "invitation_ended".into()));
    assert_eq!(refused(ask(&link, &max, "")), (429, "rate_limited".into()));
}

fn post(url: &str, body: &Value) -> (u16, String) {
    let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
    let mut r = agent.post(url).content_type("application/json").send(body.to_string()).unwrap();
    let v: Value = serde_json::from_slice(&r.body_mut().read_to_vec().unwrap()).unwrap_or_default();
    (r.status().as_u16(), v["code"].as_str().unwrap_or_default().into())
}

/// What the server refuses, and that a restart forgets nothing.
#[test]
fn refusals() {
    let limits = json!({ "maxRequestsPerIpPerHour": 1000, "maxPendingPerTenant": 2, "maxPendingServerWide": 3 });
    let (net, _config) = net_with(limits);
    let host = &net.host;
    let make = |n: NewInvitation| host.create_invitation(admin(), &n).unwrap();
    let open = NewInvitation::new(LinkKind::Open, &net.url);
    let good = make(open);
    let over = make(NewInvitation { expires_at: Some(now_ms() - 1), ..open });
    let foreign = make(NewInvitation { server_signing_key: Some(&admin().signing_public_pem), ..open });
    let rows = [NewRow { first_name: Some("Jane"), ..Default::default() }];
    let personal = make(NewInvitation { rows: &rows, ..NewInvitation::new(LinkKind::Personal, &net.url) });
    net.push_directory();
    let ids: Vec<_> = (0..4).map(|i| net.fresh_id(&format!("CN=d{i}/O=testtenant"))).collect();
    let link = |i: &Invitation| i.link(T, None, None).unwrap();
    let code = |l: &InvitationLink| refused(ask(l, &ids[0], "")).1;
    assert_eq!(code(&link(&over)), "invitation_expired");
    assert_eq!(code(&link(&foreign)), "wrong_server");
    assert_eq!(code(&link(&personal)), "unknown_nonce");
    assert_eq!(code(&InvitationLink { nonce: Some(new_nonce()), ..link(&personal) }), "unknown_nonce");
    assert_eq!(code(&InvitationLink { nonce: Some(new_nonce()), ..link(&good) }), "unexpected_nonce");
    assert_eq!(code(&InvitationLink { invitation_id: "aaaaaaaaaaaaaaaa".into(), ..link(&good) }), "invitation_not_found");
    assert_eq!(code(&InvitationLink { tenant_id: "nobody".into(), ..link(&good) }), "tenant_not_found");

    // Two wait at most. One of them again is no third.
    let sent = ask(&link(&good), &ids[0], "").unwrap();
    ask(&link(&good), &ids[1], "").unwrap();
    assert_eq!(refused(ask(&link(&good), &ids[2], "")), (429, "tenant_quota".into()));
    let again = ask(&link(&good), &ids[0], "").unwrap();
    assert_eq!(state(&net, &sent.id), "replaced");

    // Requests by hand.
    let url = format!("{}/{T}/join-requests", net.url);
    assert_eq!(post(&url, &json!({ "v": 2 })), (400, "bad_request".into()));
    assert_eq!(post(&url, &json!({ "v": 1, "x": "x".repeat(17_000) })), (413, "too_large".into()));
    let body = json!({ "v": 1, "tenantId": T, "invitationId": good.id, "deviceSigningPublicKey": admin().signing_public_pem,
        "createdAt": now_ms(), "sealedRequest": "AAAA", "signature": "AAAA" });
    assert_eq!(post(&url, &body), (400, "bad_signature".into()));
    let with = |k: &str, v: Value| {
        let mut b = body.clone();
        b[k] = v;
        post(&url, &b)
    };
    assert_eq!(with("createdAt", json!(now_ms() - 3_600_000)).1, "clock_skew");
    assert_eq!(with("tenantId", json!("other")).1, "bad_request");
    assert_eq!(with("invitationId", json!("Nope!")).1, "bad_request");
    assert_eq!(refused(request_state(&net.url, T, "nonsense")), (400, "bad_request".into()));
    assert_eq!(state(&net, "jr_aaaaaaaaaaaaaaaaaaaaaaaaaa"), "unknown");

    // Taking back and counting need a signature of just now.
    let signed = json!({ "deviceSigningPublicKey": admin().signing_public_pem, "createdAt": now_ms(), "signature": "AAAA" });
    let late = json!({ "deviceSigningPublicKey": admin().signing_public_pem, "createdAt": i64::MIN, "signature": "AAAA" });
    for path in [format!("{url}/{}/withdraw", again.id), format!("{url}/summary")] {
        assert_eq!(post(&path, &json!({ "createdAt": now_ms() })), (400, "bad_request".into()));
        assert_eq!(post(&path, &signed), (400, "bad_signature".into()));
        assert_eq!(post(&path, &late), (400, "clock_skew".into()));
    }
    assert_eq!(with("createdAt", json!("today")).1, "bad_request");
    let nobody = withdraw_request(&net.url, T, "jr_aaaaaaaaaaaaaaaaaaaaaaaaaa", &ids[0].unlock(PW).unwrap());
    assert_eq!(refused(nobody), (404, "not_found".into()));

    // What the server erased stays away, whoever still has it.
    host.sync_join_requests(&net.url, admin()).unwrap();
    let first = host.join_requests(admin(), false).unwrap().into_iter().find(|r| r.doc_id == again.id).unwrap();
    host.decide_join_request(admin(), &first.doc_id, Decision::Rejected).unwrap();
    let db = host.open_db(INBOX).unwrap();
    let remote = mindoodb_core::HttpClient::login_with_key(&net.url, T, INBOX, admin()).unwrap();
    db.push_to(&remote, &Default::default()).unwrap();
    assert_eq!(state(&net, &first.doc_id), "rejected");
    let entries = db.store().doc_entries(&first.doc_id).unwrap();
    assert!(remote.put(entries).unwrap().rejected.iter().all(|r| r.reason.contains("purged")));
    let left = remote.scan(None, 100).unwrap().entries;
    assert!(!left.is_empty() && left.iter().all(|m| m.doc_id != first.doc_id));

    // The registry is on disk.
    let hub = mdb_server::hub::Hub::open(&net.dir.0, PW).unwrap();
    let text = std::fs::read_to_string(net.dir.0.join(T).join("join-requests.json")).unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!((&v["v"], v["pending"].as_object().unwrap().len()), (&json!(1), 1));
    assert!(hub.has(T));
}

/// Nobody can fill the server through many tenants.
#[test]
fn full_server() {
    let (net, _config) = net_with(json!({ "maxPendingServerWide": 1 }));
    let new = NewInvitation::new(LinkKind::Open, &net.url);
    let link = net.host.create_invitation(admin(), &new).unwrap().link(T, None, None).unwrap();
    net.push_directory();
    let (a, b) = (net.fresh_id("CN=a/O=testtenant"), net.fresh_id("CN=b/O=testtenant"));
    ask(&link, &a, "").unwrap();
    assert_eq!(refused(ask(&link, &b, "")), (429, "server_quota".into()));
    ask(&link, &a, "").unwrap();
}

/// A made-up name does no harm if the server knows the key. TypeScript clients sign in
/// like this as an administrator.
#[test]
fn name_from_the_key() {
    let net = Net::new();
    let login = |who| mindoodb_core::HttpClient::login_as_admin(&net.url, T, INBOX, who);
    login(admin()).unwrap();
    assert!(why(login(&crew::identity(0).unlock(PW).unwrap())).contains("not found"));
}

/// Access control says nothing about the server. Requests come through all the same.
#[test]
fn with_access_control() {
    let net = Net::new();
    net.policy(json!({ "enforceAccessControl": true }));
    let i = net.host.create_invitation(admin(), &NewInvitation::new(LinkKind::Open, &net.url)).unwrap();
    net.push_directory();
    ask(&i.link(T, None, None).unwrap(), &net.fresh_id("CN=bob/O=testtenant"), "").unwrap();
    net.host.sync_join_requests(&net.url, admin()).unwrap();
    assert_eq!(net.host.join_requests(admin(), false).unwrap().len(), 1);
}

/// A request that was accepted once cannot bring somebody back who was removed since.
#[test]
fn accepted_only_once() {
    let (net, _config) = net_with(json!({ "maxRequestsPerIpPerHour": 1000 }));
    let host = &net.host;
    let rows = [NewRow { username: Some("Jane Doe/testtenant"), ..Default::default() }];
    let personal = NewInvitation { rows: &rows, ..NewInvitation::new(LinkKind::Personal, &net.url) };
    let personal = host.create_invitation(admin(), &personal).unwrap();
    let open = host.create_invitation(admin(), &NewInvitation::new(LinkKind::Open, &net.url)).unwrap();
    net.push_directory();
    let waiting = || {
        host.sync_join_requests(&net.url, admin()).unwrap();
        host.join_requests(admin(), false).unwrap()
    };
    let admit = |r: &[Received]| host.admit_join_requests(admin(), r, &Admit::default()).unwrap().remove(0).error;
    // The same envelope as before.
    let again = |r: &Received| {
        let mut v = host.open_db(INBOX).unwrap().get(&r.doc_id).unwrap().to_json().unwrap();
        (v["v"], v["tenantId"]) = (json!(1), json!(T));
        v
    };
    let url = format!("{}/{T}/join-requests", net.url);

    let jane = net.device_id(name("jane-device"));
    ask(&personal.link(T, personal.rows.as_ref().unwrap().first(), None).unwrap(), &jane, "").unwrap();
    let first = waiting();
    let envelope = again(&first[0]);
    assert_eq!(admit(&first), None);
    // Once more does no harm while she is here, for somebody who still has the old list.
    assert_eq!(admit(&first), None);
    let bob = net.device_id(name("bob"));
    let open = open.link(T, None, None).unwrap();
    ask(&open, &bob, "").unwrap();
    net.push_directory();
    let bobs = waiting();
    let shared = again(&bobs[0]);
    assert_eq!((bobs.len(), admit(&bobs)), (1, None));
    net.push_directory();
    assert!(waiting().is_empty());

    let of_jane = first[0].username.clone().unwrap();
    for name in [&of_jane, &bob.username] {
        host.revoke_user(admin(), name, None).unwrap();
    }
    net.push_directory();
    assert_eq!(admit(&first).as_deref(), Some("link_used"));
    for (envelope, problems) in [(envelope, vec!["link_used", "device_removed"]), (shared, vec!["device_removed"])] {
        assert_eq!(post(&url, &envelope).0, 201);
        let r = waiting();
        assert_eq!((r.len(), r[0].matches, &r[0].problems), (1, Match::Invalid, &problems));
        assert_eq!(admit(&r), Some(problems.join(", ")));
        host.decide_join_request(admin(), &r[0].doc_id, Decision::Rejected).unwrap();
        assert!(waiting().is_empty());
    }
    assert!(!host.is_trusted(&jane.user_signing_key_pair.public_key).unwrap());

    // He may ask anew.
    ask(&open, &bob, "").unwrap();
    let r = waiting();
    assert_eq!((r.len(), r[0].matches, r[0].problems.len()), (1, Match::Unverified, 0));
}
