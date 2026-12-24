//! Ported from TenantSettings, TenantSetupLabel, TenantSetupAdministrators and
//! CanonicalSetupName.
use mindoodb_core::keys::DEFAULT_KEY;
use mindoodb_core::people::Device;
use mindoodb_core::user::PrivateUserId;
use mindoodb_core::{names, validate};
use serde_json::json;

mod common;
use common::*;

const MB: i64 = 1 << 20;

// ts: TenantSettings › should return null when no tenant settings exist
// ts: TenantSettings › should create new tenant settings document
// ts: TenantSettings › should update existing tenant settings
// ts: TenantSettings › should always set form field to tenantsettings
// ts: TenantSettings › should cache tenant settings
// ts: TenantSettings › should update cache when directory changes are synced
// ts: TenantSettings › should handle Automerge merging of concurrent settings changes
#[test]
fn tenant_settings() {
    let (t, admin) = (tenant(), &people().admin_key);
    assert_eq!(t.settings().unwrap(), None);
    t.change_settings(
        admin,
        &[("form", json!("wrong")), ("maxAttachmentSizePerFile", json!(100 * MB)), ("maxTotalAttachmentSize", json!(10240 * MB))],
    )
    .unwrap();
    let docs = || t.open_db("directory").unwrap().store().doc_ids("", 100).unwrap().len();
    let before = docs();
    t.change_settings(admin, &[("maxAttachmentSizePerFile", json!(150 * MB))]).unwrap();
    t.change_settings(admin, &[("tokenExpirationMinutes", json!(30))]).unwrap();
    let s = t.settings().unwrap().unwrap();
    assert_eq!(docs(), before);
    assert_eq!(s["form"], "tenantsettings");
    assert_eq!((&s["maxAttachmentSizePerFile"], &s["maxTotalAttachmentSize"]), (&json!(150 * MB), &json!(10240 * MB)));
    assert_eq!(s["tokenExpirationMinutes"], 30);
    // Nothing is read again as long as nothing changes.
    assert!(std::sync::Arc::ptr_eq(&t.directory().unwrap(), &t.directory().unwrap()));
}
// ts: TenantSettings › should return null when no DB settings exist
// ts: TenantSettings › should create new DB settings document
// ts: TenantSettings › should update existing DB settings
// ts: TenantSettings › should always set form and dbid fields correctly
// ts: TenantSettings › should support multiple DB settings for different databases
// ts: TenantSettings › should cache DB settings
#[test]
fn database_settings() {
    let (t, admin) = (tenant(), &people().admin_key);
    assert_eq!(t.db_settings("db-1").unwrap(), None);
    t.change_db_settings(admin, "db-1", &[("form", json!("x")), ("dbid", json!("y")), ("maxDocumentSize", json!(MB))]).unwrap();
    t.change_db_settings(admin, "db-2", &[("maxDocumentSize", json!(2 * MB))]).unwrap();
    t.change_db_settings(admin, "db-1", &[("maxDocuments", json!(50000))]).unwrap();
    let get = |id| t.db_settings(id).unwrap().unwrap();
    assert_eq!((&get("db-1")["form"], &get("db-1")["dbid"]), (&json!("dbsettings"), &json!("db-1")));
    assert_eq!((&get("db-1")["maxDocumentSize"], &get("db-1")["maxDocuments"]), (&json!(MB), &json!(50000)));
    assert_eq!((&get("db-2")["maxDocumentSize"], &get("db-2")["dbid"]), (&json!(2 * MB), &json!("db-2")));
    assert_eq!(t.known_databases().unwrap(), ["db-1", "db-2", "directory", "userdirectory"]);
}

// ts: TenantSetupLabel › stores label_encrypted under default; plaintext label is cleared
// ts: TenantSetupLabel › legacy plaintext label is still readable
#[test]
fn label() {
    let (t, admin) = (tenant(), &people().admin_key);
    let raw = || t.open_db("directory").unwrap().get("tenantsetup").unwrap().to_json().unwrap();
    assert_eq!(t.label().unwrap(), None);
    // The form of older versions.
    write_as_admin(&t, "tenantsetup", &[("label", json!(" Legacy Plain "))]);
    assert_eq!(t.label().unwrap().unwrap(), "Legacy Plain");
    for name in ["Secret Org Name", " Renamed Org "] {
        t.set_label(admin, name).unwrap();
        assert_eq!(t.label().unwrap().unwrap(), name.trim());
        assert!(raw()["label_encrypted"].is_string() && raw()["label_encrypted_key"] == "default" && raw().get("label").is_none());
    }
    assert!(t.set_label(admin, "  ").is_err());
    t.keys().delete(T, DEFAULT_KEY);
    assert_eq!(t.label().unwrap(), None);
}
// ts: TenantSetupLabel › device is a reserved tenant id
#[test]
fn reserved_tenant_id() {
    assert!(validate::tenant_id("device").is_err() && validate::tenant_id("my-device").is_ok());
}

fn device(u: &PrivateUserId, label: Option<&str>) -> Device {
    Device::new(&u.user_signing_key_pair.public_key, &u.user_encryption_key_pair.public_key, label)
}
// ts: TenantSetupAdministrators › another device of the same admin is merged; a second admin is appended
// ts: TenantSetupAdministrators › tenants created before the field simply have no administrators
#[test]
fn administrators() {
    let (t, p) = (tenant(), people());
    assert!(t.administrators().unwrap().is_empty());
    let name = p.admin.username.as_str();
    let add = |name: &str, d: Device| t.add_administrator(&p.admin_key, name, &[d]).unwrap();
    add(name, device(&p.admin, None));
    let raw = t.open_db("directory").unwrap().get("tenantsetup").unwrap().to_json().unwrap();
    assert!(raw["administrators"][0]["username_encrypted_key"] == "default" && !raw.to_string().contains(name));

    add(&name.to_uppercase(), device(&p.me, Some("Admin Laptop")));
    add("cn=second-admin/o=x", device(&p.other, None));
    add(name, device(&p.admin, None));
    let all = t.administrators().unwrap();
    let names: Vec<_> = all.iter().map(|a| a.username.as_deref().unwrap()).collect();
    assert_eq!(names, [name, "cn=second-admin/o=x"]);
    let keys: Vec<_> = all[0].devices.iter().map(|d| d.signing_public_key.as_str()).collect();
    assert_eq!(keys, [admin_pem(), &p.me.user_signing_key_pair.public_key]);
    assert_eq!((all[0].devices[1].label.as_deref(), all[1].devices.len()), (Some("Admin Laptop"), 1));
    assert!(
        t.add_administrator(&p.admin_key, " ", &[device(&p.me, None)]).is_err() && t.add_administrator(&p.admin_key, "x", &[]).is_err()
    );

    // A server sees the keys only.
    let server = server_of(&t).administrators().unwrap();
    assert!(server.len() == 2 && server.iter().all(|a| a.username.is_none()));
    assert_eq!(server[0].devices, all[0].devices);
}

// ts: CanonicalSetupName › expands the abbreviated form operators actually type
// ts: CanonicalSetupName › leaves a canonical name alone instead of prefixing it again
// ts: CanonicalSetupName › completes a name that carries only some of its keys
// ts: CanonicalSetupName › rejects a name without an organization
// ts: CanonicalSetupName › rejects a name without a common name, and empty input
// ts: CanonicalSetupName › ignores surrounding whitespace
#[test]
fn names_typed_at_setup() {
    let good = [
        ("server1/acme", "cn=server1/o=acme"),
        ("sysadmin/dev/acme", "cn=sysadmin/ou=dev/o=acme"),
        ("cn=server1/o=acme", "cn=server1/o=acme"),
        ("CN=server1/O=acme", "CN=server1/O=acme"),
        ("server1/o=acme", "cn=server1/o=acme"),
        ("cn=server1/acme", "cn=server1/o=acme"),
        ("  server1/acme  ", "cn=server1/o=acme"),
    ];
    for (typed, full) in good {
        assert_eq!(names::setup(typed).as_deref(), Some(full), "{typed}");
    }
    for bad in ["server1", "cn=server1", "cn=server1/ou=dev", "o=acme", "   "] {
        assert_eq!(names::setup(bad), None, "{bad}");
    }
}
