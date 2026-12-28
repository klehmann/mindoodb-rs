//! `App::person`: what a tenant says about its user, as the TypeScript variant's callers ask for it.
mod common;
#[path = "common/crew.rs"]
mod crew;
use common::*;
use crew::{identity, settle, UD};
use mindoodb_core::app::App;
use mindoodb_core::crypto::Witness;
use mindoodb_core::join::JoinResponse;
use mindoodb_core::person::State;
use mindoodb_core::rescue::HelperPackage;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{now_ms, Tenant};
use serde_json::{json, Value};

fn ask(app: &App, call: &str, args: Value) -> anyhow::Result<Value> {
    let admin = app.admin_user().map(|a| json!({ "key": a.user_signing_key_pair.private_key, "password": PW }));
    let request = json!({ "call": call, "args": args, "admin": admin }).to_string();
    let answer: Value = serde_json::from_str(&app.person(&request)?.expect("the call exists"))?;
    Ok(answer.get("value").cloned().unwrap_or(answer))
}
/// As over a server, which says when it got each entry.
fn sync(all: &[&Tenant]) {
    for db in ["directory", UD] {
        all.iter().for_each(|t| stamp(t, db, now_ms()));
        for from in all {
            for to in all.iter().filter(|to| !std::ptr::eq(*from, **to)) {
                pull(&to.open_db(db).unwrap(), &from.open_db(db).unwrap());
            }
        }
    }
}

#[test]
fn everything_about_a_person() {
    let dir = Dir::new("person");
    let app = App::create(&dir.0, "Team", "cn=ada/o=test", PW).unwrap();
    let ada = app.tenant();
    let ok = |call: &str, args: Value| ask(&app, call, args).unwrap_or_else(|e| panic!("{call}: {e:#}"));
    assert!(app.person(r#"{ "call": "somethingElse" }"#).unwrap().is_none());
    let witness = Witness::from_seed(&[7; 32]).unwrap().public_pem;
    ada.trust_witness(&app.admin().unwrap(), &witness, None).unwrap();
    ok("userDirectoryFetched", json!([]));
    assert_eq!(ok("reconcileUserKeys", json!([{}]))["state"], "approved");

    // Two people come in, one by a link and one with an object.
    let options = json!({ "allowDeviceSelfGrant": true, "serverUrl": "https://sync.example" });
    let others = [("cn=ben/o=test", true), ("cn=eva/o=test", false)].map(|(name, link)| {
        let id = PrivateUserId { username: name.into(), ..identity(link as usize) };
        let request = id.join_request(Some("Laptop"));
        let mut o = options.clone();
        let answer = if link {
            o["format"] = json!("uri");
            let uri = ok("approveJoinRequest", json!([request.to_uri().unwrap(), o]));
            JoinResponse::from_uri(uri.as_str().unwrap()).unwrap()
        } else {
            serde_json::from_value(ok("approveJoinRequest", json!([request, o]))).unwrap()
        };
        assert_eq!(answer.server_url.as_deref(), Some("https://sync.example"));
        let t = Tenant::join(&answer, &id, PW, id.new_key_bag(PW).unwrap(), None, None).unwrap();
        sync(&[ada, &t]);
        assert_eq!(settle(&t), State::Approved);
        t.reconcile_keys().unwrap();
        t
    });
    let [ben, eva] = &others;
    sync(&[ada, ben, eva]);
    let published = ok("publishedUserKeyFor", json!([ben.user().username]));
    assert!(published["publicKey"].as_str().unwrap().contains("PUBLIC KEY"));
    assert!(why(ask(&app, "approveJoinRequest", json!(["https://example.com", {}]))).contains("Invalid join request"));

    // Ways back. What cannot be is an answer and no error, with the names of the people.
    let failed = ok("setupRecoveryContacts", json!([[ben.user().username]]))["failed"].clone();
    assert_eq!(failed["code"], "too-few-contacts");
    let failed = ok("setupRecoveryContacts", json!([[ben.user().username, "cn=nobody/o=test"]]))["failed"].clone();
    assert_eq!((&failed["code"], &failed["usernames"]), (&json!("contact-without-key"), &json!(["cn=nobody/o=test"])));
    let set = ok("setupRecoveryContacts", json!([[ben.user().username, eva.user().username], { "rescueDeviceLabel": "Way back" }]));
    assert_eq!((&set["payload"]["type"], set["payload"]["contacts"].as_array().unwrap().len()), (&json!("recoverycontacts"), 2));
    assert_eq!(ok("getRecoveryContactsSetup", json!([]))["docId"], set["docId"]);
    sync(&[ada, ben, eva]);
    let help: HelperPackage = ben.recovery_helper_package("cn=ada/o=test", None).unwrap();
    assert_eq!(json!(help)["setupDocId"], set["docId"]);
    assert!(ok("createPaperRescueDevice", json!([{ "label": "Paper" }]))["rescueDevicesToRemove"].is_array());
    assert_eq!(ok("listPaperRescueDevices", json!([]))[0]["payload"]["type"], "paperrescue");
    for call in ["getRecoveryContactsStatus", "getPaperRescueStatus", "getRecoveryProtectionState", "listUserKeyDevices"] {
        assert!(!ok(call, json!([])).is_null(), "{call}");
    }
    ok("removePaperRescueDevices", json!([]));
    ok("removeRecoveryContacts", json!([]));
    assert!(ok("getRecoveryContactsSetup", json!([])).is_null());

    // A device of their own, with a certificate.
    let device = identity(2);
    let keys = json!({ "signingPublicKey": device.user_signing_key_pair.public_key, "encryptionPublicKey": device.user_encryption_key_pair.public_key });
    assert_eq!(ok("canIssueDeviceCertificates", json!([])), true);
    let issued = ok("issueDeviceCertificate", json!([keys, "Phone"]));
    assert_eq!(ok("listOwnDeviceCertificates", json!([]))[0]["docId"], issued["docId"]);
    ok("revokeOwnDeviceCertificate", json!([issued["docId"]]));
    assert_eq!(ok("listOwnDeviceCertificates", json!([])), json!([]));

    // Values, and what they are signed with.
    let plain = json!({ "$mindoo": "bytes", "value": "aGVsbG8=" });
    let sealed = ok("encryptPayload", json!([plain, "default"]));
    assert_ne!(sealed, plain);
    assert_eq!(ok("decryptPayload", json!([sealed, "default"])), plain);
    let me = &ada.user().user_signing_public_key;
    assert_eq!(ok("verifySignature", json!([plain, ok("signPayload", json!([plain])), me])), true);
    let statement = ok("signDomainStatement", json!(["mindoodb-seal/v1", plain]));
    assert_eq!(ok("verifyDomainStatement", json!(["mindoodb-seal/v1", plain, statement, me])), true);
    let for_ben = ok("sealValue", json!([plain, ["cn=ben/o=test"], { "includeSelf": false }]));
    assert!(ok("openSealedValue", json!([for_ben])).is_null());
    assert_eq!(ben.open_value(&for_ben).unwrap().as_deref(), Some(&b"hello"[..]));
    let share = ok("createGuestShareKey", json!([]));
    assert!(ada.keys().get(ada.id(), share["keyId"].as_str().unwrap()).is_some());
    ok("dropKeys", json!([[share["keyId"]]]));
    assert!(ada.keys().get(ada.id(), share["keyId"].as_str().unwrap()).is_none());

    // Another key for the person: the identity has it, and it opens again with the password.
    let before = ok("personKeys", json!([]))["userKey"]["publicKey"].clone();
    ok("rotateUserKey", json!([]));
    let now = ok("personKeys", json!([]))["userKey"].clone();
    assert_ne!(now["publicKey"], before);
    assert_eq!(ok("identity", json!([PW]))["userKeyPair"]["publicKey"], now["publicKey"]);
    ok("deletePublishedUserKeyFor", json!([ben.user().username]));
    assert!(ok("publishedUserKeyFor", json!([ben.user().username])).is_null());
}
