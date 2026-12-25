//! What a directory on a real server shows to whom. Ported from
//! DirectoryPrivateGatewayConfig and DirectorySealedFields.
use mindoodb_core::db::NewDoc;
use mindoodb_core::keys::{DEFAULT_KEY, PUBLIC_INFOS_KEY};
use mindoodb_core::personal::PersonalRights;
use mindoodb_core::purge::PurgeRequest;
use mindoodb_core::sealed::{Reader, ReaderOptions};
use mindoodb_core::transfer::{Class, Peer};
use serde_json::{json, Value};

#[path = "../../core/tests/common/mod.rs"]
mod common;
#[path = "../../core/tests/common/crew.rs"]
mod crew;
#[path = "common/net.rs"]
mod net;
use common::*;
use net::*;

const ADDRESS: &str = "jane.private@secret-domain.example";
const DOMAIN: &str = "secret-domain.example";
const DIRECTORY: &str = "directory";

/// Access control is on. Jane has the tenant's key, the gateway only `$publicinfos`.
struct Office {
    net: Net,
    jane: Member,
    gateway: Member,
}
impl Office {
    fn new() -> Self {
        let net = Net::new();
        crew::settle(&net.host);
        let rights = PersonalRights { deposit: Some(&["mmail_"]), access: Some(&["mmailout_"]), ..Default::default() };
        let (jane, gateway) = (net.join("jane"), net.service("mail-gateway", rights));
        net.policy(json!({ "disableAllAccessChecksAndPolicies": false }));
        net.push_directory();
        assert!(jane.t.keys().get(T, DEFAULT_KEY).is_some() && gateway.t.keys().get(T, DEFAULT_KEY).is_none());
        Self { net, jane, gateway }
    }
    fn config(&self) -> Value {
        let users = json!([{ "username": self.jane.name, "addresses": [ADDRESS] }]);
        json!({ "form": "mindoomail", "type": "gatewayconfig", "gatewayUsername": self.gateway.name, "domains": [DOMAIN], "users": users })
    }
    /// The administrator writes a document; the server takes it.
    fn write(&self, id: &str, new: NewDoc) {
        let new = NewDoc { id: Some(id), assume_unique_id: true, signer: Some(admin()), ..new };
        self.net.host.open_db(DIRECTORY).unwrap().create_doc(new).unwrap();
        self.net.push_directory();
    }
}
/// The readable ones and the others.
fn seen(m: &Member) -> (Vec<String>, Vec<String>) {
    m.pull(DIRECTORY).unwrap();
    let mut hidden: Vec<String> = m.db(DIRECTORY).unreadable(&[]).unwrap().into_iter().map(|d| d.id).collect();
    hidden.sort();
    (m.ids(DIRECTORY), hidden)
}

// ts: DirectoryPrivateGatewayConfig › admin writes a default-key copy and a sealed copy; readers without the key skip them; the legacy copy is purged
#[test]
fn private_documents_in_the_directory() {
    let o = Office::new();
    let host = o.net.host.open_db(DIRECTORY).unwrap();
    let [old, config, sealed] = ["mmailgw", "mmailgwcfg", "mmailgwseal"].map(|p| format!("{p}_{}", o.gateway.grant));
    o.write(&old, NewDoc { key_id: Some(PUBLIC_INFOS_KEY), values: values(o.config()), ..Default::default() });
    let probe = o.net.service("probe", Default::default());
    assert_eq!(probe.read(DIRECTORY, &old)["users"], o.config()["users"]);

    let mut second = values(o.config());
    second.extend(values(json!({ "formatVersion": 2, "revision": 1, "contentHash": "test-hash" })));
    o.write(&config, NewDoc { key_id: Some(DEFAULT_KEY), values: second.clone(), ..Default::default() });
    let readers = Some(vec![Reader::from(o.gateway.name.as_str())]);
    o.write(&sealed, NewDoc { readers, strict: true, values: second, ..Default::default() });
    assert!(host.get(&sealed).unwrap().is_sealed());
    for id in [&config, &sealed] {
        assert_eq!(host.get(id).unwrap().get("revision").unwrap(), Some(json!(1)));
    }

    let (ids, hidden) = seen(&o.jane);
    assert!(ids.contains(&config) && hidden == [sealed.clone()]);
    assert_eq!(o.jane.read(DIRECTORY, &config)["users"], o.config()["users"]);
    let (ids, hidden) = seen(&o.gateway);
    assert!(ids.contains(&sealed) && hidden == [config.clone()]);
    assert_eq!(o.gateway.read(DIRECTORY, &sealed)["users"], o.config()["users"]);
    // A prefix ends at the `_`.
    let starting = |p: &str| o.gateway.db(DIRECTORY).doc_ids(&[p]).unwrap();
    assert_eq!((starting("mmailgw"), starting("mmailgwseal_")), (vec![old.clone()], vec![sealed.clone()]));
    let (ids, hidden) = seen(&probe);
    let both = [config.clone(), sealed.clone()];
    assert!(!ids.iter().any(|i| both.contains(i)) && hidden == both);

    for (m, hidden) in [(&probe, &both[..]), (&o.gateway, &both[..1]), (&o.jane, &both[1..])] {
        assert!(!m.t.grants(&o.jane.name).unwrap().is_empty());
        assert!(!m.t.device_keys(&o.jane.name).unwrap().active.is_empty());
        assert!(m.t.directory().unwrap().is_enforced());
        let fed: Vec<String> = m.db(DIRECTORY).revisions_since(0).unwrap().map(|r| r.unwrap().entry.doc_id).collect();
        assert!(!fed.is_empty() && !fed.iter().any(|i| hidden.contains(i)));
    }

    // The public copy goes away for good.
    host.delete_as(admin(), &old).unwrap();
    o.net.push_directory();
    o.net.host.request_purge(admin(), &PurgeRequest::new("old-config", DIRECTORY, &[&old])).unwrap();
    o.net.push_directory();
    let left = || o.jane.at(DIRECTORY).scan(None, 10_000).unwrap().entries.into_iter().map(|m| m.doc_id).collect::<Vec<_>>();
    assert!(!left().contains(&old));
    // Jane still has it and knows of no request.
    let stale = o.jane.push(DIRECTORY).rejected;
    assert!(!stale.is_empty() && stale.iter().all(|r| r.class == Class::Purged), "{stale:?}");
    assert!(!left().contains(&old) && both.iter().all(|d| left().contains(d)));

    let fresh = o.net.service("fresh", Default::default());
    let (ids, hidden) = seen(&fresh);
    assert_eq!(hidden, both);
    let all: Vec<String> = ids.iter().map(|id| fresh.read(DIRECTORY, id).to_string()).collect();
    assert!(!all.is_empty() && !all.iter().any(|d| d.contains(DOMAIN)));
    assert!(!o.net.has_text(ADDRESS));
}

// ts: DirectorySealedFields › members read the default-key field, the gateway the sealed field, $publicinfos holders neither
#[test]
fn private_fields_in_the_directory() {
    let o = Office::new();
    let host = &o.net.host;
    let (id, secret) = (format!("mmailgwconf_{}", o.gateway.grant), o.config().to_string());
    let strict = ReaderOptions { strict: true, ..Default::default() };
    let sealed = host.seal_value(secret.as_bytes(), &[Reader::from(o.gateway.name.as_str())], &strict).unwrap();
    assert_eq!(sealed["to"].as_array().unwrap().len(), 2);
    let text = sealed.to_string().to_lowercase();
    assert!(!text.contains("mail-gateway") && !text.contains("testuser"));
    let encrypted = host.encrypt_field(&secret, None).unwrap();
    let v = json!({ "form": "mindoomail", "type": "gatewayconfig", "formatVersion": 3, "revision": 1,
        "config_encrypted": encrypted, "config_sealed": sealed });
    o.write(&id, NewDoc { key_id: Some(PUBLIC_INFOS_KEY), values: values(v), ..Default::default() });

    let probe = o.net.service("probe", Default::default());
    o.net.tell(&[&o.jane, &o.gateway]);
    let who = [(host, true, true), (&o.jane.t, true, false), (&o.gateway.t, false, true), (&probe.t, false, false)];
    for (t, member, reader) in who {
        let v = t.open_db(DIRECTORY).unwrap().get(&id).unwrap().to_json().unwrap();
        assert!(!v.to_string().contains(DOMAIN));
        assert_eq!(t.decrypt_field(&v, "config_encrypted", None), member.then(|| secret.clone()));
        assert_eq!(t.open_value(&v["config_sealed"]).unwrap(), reader.then(|| secret.clone().into_bytes()));
    }
    assert_eq!(seen(&probe).1, Vec::<String>::new());
    assert!(probe.t.directory().unwrap().is_enforced());
    assert!(!o.net.has_text(ADDRESS) && !o.net.has_text(DOMAIN));
}
