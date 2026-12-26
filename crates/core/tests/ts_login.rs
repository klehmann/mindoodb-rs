//! Ported from AuthChallenge, NetworkSync (AuthenticationService), RemoteWipe
//! (authentication) and ReadIssuedToken.
use mindoodb_core::crypto::{challenge_bytes, random};
use mindoodb_core::lock::Mutex;
use mindoodb_core::login::{new_challenge, Denied, LegacySignatures, Logins, Token};
use mindoodb_core::{clock, Identity, Tenant};
use std::sync::{Arc, OnceLock};

mod common;
use common::*;

fn me() -> &'static Identity {
    static ME: OnceLock<Identity> = OnceLock::new();
    ME.get_or_init(|| people().me.unlock(PW).unwrap())
}
fn my_name() -> &'static str {
    &people().me.username
}
fn login(l: &Logins, t: &Tenant, who: &Identity) -> Result<Token, Denied> {
    let c = l.challenge(t, None, Some(&who.signing_public_pem))?;
    let token = l.authenticate(t, &c, &who.sign(&challenge_bytes(&c).unwrap()))?;
    l.validate(t, &token).ok_or(Denied::Failed("not valid".into()))
}
const UUID: &str = "0b8f6c1e-3d2a-4f5b-9c7e-1a2b3c4d5e6f";

// ts: AuthChallenge › issues v2 challenges
// ts: AuthChallenge › signs a v2 challenge under its own domain
// ts: AuthChallenge › still signs a bare UUID from an older server, as before
// ts: NetworkSync › should generate unique challenges
#[test]
fn challenges() {
    let (a, b) = (new_challenge(), new_challenge());
    assert_ne!(a, b);
    let uuid = a.strip_prefix("mindoodb-auth-challenge/v2:").unwrap();
    assert!(uuid.len() == 36 && uuid.as_bytes()[14] == b'4');
    assert_eq!(challenge_bytes(&a).unwrap(), format!("mindoodb-auth/v2\0{a}").as_bytes());
    assert_eq!(challenge_bytes(UUID).unwrap(), UUID.as_bytes());
}
// ts: AuthChallenge › refuses an entry-signing layout handed over as a challenge
// ts: AuthChallenge › refuses %j
#[test]
fn other_bytes_are_never_signed() {
    let p = "mindoodb-auth-challenge/v2:";
    let entry = "mindoodb-entry/v1\0\u{0}\u{0}\u{0}\u{a}doc_change";
    for c in ["", "mindoodb-seal/v1\0{}", entry, &format!("{p}not-a-uuid"), &format!("{p}{UUID}\0extra"), &format!(" {UUID}")] {
        assert!(challenge_bytes(c).unwrap_err().to_string().contains("unknown format"), "{c:?}");
    }
}

// ts: AuthChallenge › accepts the v2 domain signature
// ts: NetworkSync › should authenticate with valid signature
// ts: NetworkSync › should validate issued tokens
// ts: RemoteWipe › issues a non-wipe token for an active, non-targeted device
// ts: ReadIssuedToken › returns the payload of an issued token
#[test]
fn log_in() {
    let (l, t) = (Logins::default(), tenant());
    let c = l.challenge(&t, Some(my_name()), None).unwrap();
    let token = l.authenticate(&t, &c, &me().sign(&challenge_bytes(&c).unwrap())).unwrap();
    let read = l.validate(&t, &token).unwrap();
    assert_eq!(l.read(&t, &token).unwrap(), read);
    assert_eq!((read.sub.as_str(), read.tenant_id.as_str(), read.wipe), (my_name(), T, false));
    assert_eq!((&read.device_signing_key, read.exp - read.iat), (&me().signing_public_pem, 3600));
}
// ts: RemoteWipe › authenticates a username-omitted, key-based challenge (§6.5)
#[test]
fn log_in_without_a_name() {
    let (l, t) = (Logins::default(), tenant());
    assert_eq!(login(&l, &t, me()).unwrap().sub, my_name());
    // A real server cannot read the name and goes on with its hash.
    let server = server_of(&t);
    let token = login(&l, &server, me()).unwrap();
    assert_eq!(token.sub, t.grants(my_name()).unwrap()[0].1["username_hash"]);
    assert!(matches!(l.challenge(&t, None, None), Err(Denied::Unknown(_))));
    assert!(matches!(l.challenge(&t, None, Some("nobody")), Err(Denied::Unknown(_))));
    assert!(matches!(l.challenge(&t, Some("CN=nobody"), None), Err(Denied::Unknown(_))));
}
// ts: AuthChallenge › accepts a raw signature from an older client while the transition lasts
// ts: AuthChallenge › refuses the raw signature once legacy signatures are switched off
#[test]
fn old_clients_sign_the_bare_challenge() {
    let t = tenant();
    for accept_legacy in [true, false] {
        let mut l = Logins::default();
        l.legacy = Arc::new(LegacySignatures::new((!accept_legacy).then_some("off")));
        let c = l.challenge(&t, Some(my_name()), None).unwrap();
        assert_eq!(l.authenticate(&t, &c, &me().sign(c.as_bytes())).is_ok(), accept_legacy);
        assert!(login(&l, &t, me()).is_ok());
    }
}
// ts: AuthChallenge › reads the setting: only an explicit off refuses
#[test]
fn the_setting_for_old_clients() {
    let accepts = |v: Option<&str>| LegacySignatures::new(v).accept;
    assert!([None, Some(""), Some("1"), Some("true"), Some("anything")].into_iter().all(accepts));
    assert!(!["0", "false", " FALSE ", "off", "no"].into_iter().any(|v| accepts(Some(v))));
}
// ts: AuthChallenge › logs accepted legacy logins, at most once an hour per kind, with the count
#[test]
fn old_clients_are_logged() {
    let (t, lines) = (tenant(), Arc::new(Mutex::new(vec![])));
    let log = lines.clone();
    let legacy = LegacySignatures::new(None).with_log(move |line| log.lock().unwrap().push(line.to_string()));
    let mut l = Logins::default();
    l.legacy = Arc::new(legacy);
    let old = || {
        let c = l.challenge(&t, Some(my_name()), None).unwrap();
        l.authenticate(&t, &c, &me().sign(c.as_bytes())).unwrap();
        lines.lock().unwrap().len()
    };
    let start = mindoodb_core::now_ms();
    clock::fix(Some(start));
    login(&l, &t, me()).unwrap();
    assert!(lines.lock().unwrap().is_empty());
    assert_eq!([old(), old(), old()], [1, 1, 1]);
    clock::fix(Some(start + 3_600_000));
    assert_eq!(old(), 2);
    clock::fix(None);
    let lines = lines.lock().unwrap();
    assert!(lines[0].contains("1 sync login(s)") && lines[0].contains("MINDOODB_ACCEPT_LEGACY_CHALLENGE_SIGNATURES"));
    assert!(lines[1].contains("3 sync login(s)"));
}
// ts: NetworkSync › should reject invalid signature
// ts: NetworkSync › should reject challenge reuse (single-use)
// ts: NetworkSync › should reject expired challenge
#[test]
fn challenges_that_fail() {
    let (mut l, t) = (Logins::default(), tenant());
    let message = |r: Result<String, Denied>| r.unwrap_err().to_string();
    let c = l.challenge(&t, Some(my_name()), None).unwrap();
    assert_eq!(message(l.authenticate(&t, &c, &random::<64>())), "Invalid signature");
    // A wrong signature uses the challenge up as well.
    let signature = me().sign(&challenge_bytes(&c).unwrap());
    assert!(message(l.authenticate(&t, &c, &signature)).contains("used"));
    assert!(message(l.authenticate(&t, &new_challenge(), &signature)).contains("not found"));
    let c = l.challenge(&t, Some(my_name()), None).unwrap();
    let stranger = people().other.unlock(PW).unwrap();
    assert_eq!(message(l.authenticate(&t, &c, &stranger.sign(&challenge_bytes(&c).unwrap()))), "Invalid signature");
    l.challenge_ms = -1;
    let c = l.challenge(&t, Some(my_name()), None).unwrap();
    assert!(message(l.authenticate(&t, &c, &me().sign(&challenge_bytes(&c).unwrap()))).contains("expired"));
}

// ts: NetworkSync › should reject tokens for revoked users
// ts: ReadIssuedToken › names a revoked user, but only validateToken refuses them
// ts: RemoteWipe › rejects a revoked, non-wipe token at validation
#[test]
fn revoked_users_lose_their_token() {
    let (l, t) = (Logins::default(), tenant());
    let c = l.challenge(&t, Some(my_name()), None).unwrap();
    let open = l.challenge(&t, Some(my_name()), None).unwrap();
    let token = l.authenticate(&t, &c, &me().sign(&challenge_bytes(&c).unwrap())).unwrap();
    t.revoke_user(&people().admin_key, my_name(), None).unwrap();
    assert_eq!(l.read(&t, &token).unwrap().sub, my_name());
    assert_eq!(l.validate(&t, &token), None);
    // Nor does a challenge from before help.
    assert!(matches!(l.authenticate(&t, &open, &me().sign(&challenge_bytes(&open).unwrap())), Err(Denied::Revoked(_))));
    assert!(matches!(l.challenge(&t, Some(my_name()), None), Err(Denied::Revoked(_))));
}
// ts: ReadIssuedToken › refuses tampered, foreign and malformed tokens
// ts: ReadIssuedToken › refuses an expired token
#[test]
fn tokens_that_fail() {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B, Engine};
    let (mut l, t) = (Logins::default(), tenant());
    let issue = |l: &Logins| {
        let c = l.challenge(&t, Some(my_name()), None).unwrap();
        l.authenticate(&t, &c, &me().sign(&challenge_bytes(&c).unwrap())).unwrap()
    };
    let token = issue(&l);
    let parts: Vec<&str> = token.split('.').collect();
    let [head, body, mac] = parts[..] else { panic!() };
    let forged = String::from_utf8(B.decode(body).unwrap()).unwrap().replace("testuser", "mallory");
    let none = B.encode(r#"{"alg":"none"}"#);
    let flipped = format!("{}{}", if mac.starts_with('A') { 'B' } else { 'A' }, &mac[1..]);
    for bad in [
        format!("{head}.{}.{mac}", B.encode(forged)),
        format!("{head}.{body}.{flipped}"),
        format!("{none}.{body}."),
        format!("{none}.{body}.{mac}"),
        format!("{head}.{body}"),
        "not-a-token".into(),
        String::new(),
        issue(&Logins::default()),
    ] {
        assert_eq!(l.read(&t, &bad), None, "{bad}");
    }
    assert!(l.read(&t, &token).is_some());
    l.token_ms = -1000;
    assert_eq!(l.read(&t, &issue(&l)), None);
}

/// A second device of the user.
fn add_tablet(t: &Tenant) -> Identity {
    let mut tablet = people().other.to_public();
    tablet.username = my_name().into();
    t.register_user(&people().admin_key, &tablet, Some("tablet")).unwrap();
    people().other.unlock(PW).unwrap()
}
// ts: RemoteWipe › tells a revoked device that its access was revoked, not that it is not granted yet
#[test]
fn a_revoked_device_is_told_so() {
    let (l, t) = (Logins::default(), tenant());
    let ask = |device: &str| l.challenge(&t, Some(my_name()), Some(device)).unwrap_err().to_string();
    let tablet = add_tablet(&t);
    t.revoke_user(&people().admin_key, my_name(), Some(&[&tablet.signing_public_pem])).unwrap();
    assert!(ask(&tablet.signing_public_pem).starts_with("Device access revoked"));
    assert!(ask(admin_pem()).contains("not yet in the tenant directory"));
    assert!(login(&l, &t, me()).is_ok());
}
/// A login for one device does not work with the key of another.
#[test]
fn challenges_are_for_one_device() {
    let (l, t) = (Logins::default(), tenant());
    let tablet = add_tablet(&t);
    let c = l.challenge(&t, None, Some(&me().signing_public_pem)).unwrap();
    assert!(l.authenticate(&t, &c, &tablet.sign(&challenge_bytes(&c).unwrap())).is_err());
    assert_eq!(login(&l, &t, &tablet).unwrap().device_signing_key, tablet.signing_public_pem);
}
// ts: RemoteWipe › records the authenticated device key and the wipe flag in the token
// ts: RemoteWipe › lets a revoked but wipe-targeted device authenticate and keep a valid token
#[test]
fn devices_to_erase_may_log_in() {
    let (l, t, p) = (Logins::default(), tenant(), people());
    let c = l.challenge(&t, Some(my_name()), None).unwrap();
    let before = l.authenticate(&t, &c, &me().sign(&challenge_bytes(&c).unwrap())).unwrap();
    let key = me().signing_public_pem.as_str();
    t.request_wipe(&p.admin_key, my_name(), &[key]).unwrap();
    assert!(login(&l, &t, me()).unwrap().wipe && l.validate(&t, &before).unwrap().wipe);
    t.revoke_user(&p.admin_key, my_name(), None).unwrap();
    let c = l.challenge(&t, Some(my_name()), None).unwrap();
    let token = l.authenticate(&t, &c, &me().sign(&challenge_bytes(&c).unwrap())).unwrap();
    assert!(l.validate(&t, &token).unwrap().wipe);
    t.cancel_wipe(&p.admin_key, my_name(), &[key]).unwrap();
    assert_eq!(l.validate(&t, &token), None);
}
