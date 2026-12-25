//! Users, their devices and groups in the directory (docs/accesscontrol.md §6.5
//! in the TypeScript repo). Every change needs an administrator's identity.
//!
//! Servers read the directory without the tenant key, so names are stored as
//! hashes, and in clear only encrypted for members of the tenant.
use crate::access::group_name;
use crate::crypto::{b64, sha256_hex, unb64, Identity};
use crate::keys::{DEFAULT_KEY, PUBLIC_INFOS_KEY};
use crate::person::SelfGrant;
use crate::trust::{norm, DIRECTORY_DB, HEAD};
use crate::user::PublicUserId;
use crate::{clock, now_ms, Tenant};
use anyhow::{ensure, Result};
use serde_json::{json, Map, Value};
use unicode_normalization::UnicodeNormalization;

/// One device in a grant.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub signing_public_key: String,
    pub encryption_public_key: String,
    pub label: Option<String>,
    pub added_at: Option<i64>,
    pub revoked_at: Option<i64>,
    pub revoked: bool,
    /// Fields this version does not know, kept when the grant is written again.
    extra: Map<String, Value>,
}

/// Signing keys of a user's devices as a login sees them.
#[derive(Default, Debug)]
pub struct DeviceKeys {
    pub active: Vec<String>,
    /// To be erased. Such a device may still log in to learn that.
    pub wipe: Vec<String>,
    pub revoked: Vec<String>,
}

/// What to change about a user. Devices are named by their signing key.
#[derive(Clone, Copy, Debug, Default)]
pub struct UserChange<'a> {
    /// An empty label removes it.
    pub labels: &'a [(&'a str, &'a str)],
    pub revoke: &'a [&'a str],
    pub restore: &'a [&'a str],
    /// All devices to erase. None leaves it as it is.
    pub wipe: Option<&'a [&'a str]>,
    /// The key the person may add devices with; `Some(None)` ends the permission.
    pub self_grant: Option<Option<&'a str>>,
}

pub(crate) const WIPE: &str = "wipeRequestedForSigningKeys";
const KNOWN: [&str; 6] = ["signingPublicKey", "encryptionPublicKey", "label", "addedAt", "revokedAt", "revoked"];

const WELCOME: &str = "joinResponseWrapped";

impl Device {
    /// For the device when it looks for its tenants on a server.
    pub fn welcome(&self) -> Option<&str> {
        self.extra.get(WELCOME)?.as_str().filter(|s| !s.is_empty())
    }
    pub fn new(signing_public_key: &str, encryption_public_key: &str, label: Option<&str>) -> Self {
        Self {
            signing_public_key: signing_public_key.into(),
            encryption_public_key: encryption_public_key.into(),
            label: label.map(str::trim).filter(|l| !l.is_empty()).map(String::from),
            added_at: Some(now_ms()),
            revoked_at: None,
            revoked: false,
            extra: Map::new(),
        }
    }
    pub(crate) fn read(v: &Value, revoked: bool) -> Option<Self> {
        let text = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(String::from);
        let time = |k: &str| v[k].as_f64().map(|t| t as i64);
        Some(Self {
            signing_public_key: text("signingPublicKey")?,
            encryption_public_key: text("encryptionPublicKey").unwrap_or_default(),
            label: text("label"),
            added_at: time("addedAt"),
            revoked_at: time("revokedAt").filter(|_| revoked),
            revoked,
            extra: v.as_object()?.iter().filter(|(k, _)| !KNOWN.contains(&k.as_str())).map(|(k, v)| (k.clone(), v.clone())).collect(),
        })
    }
    pub(crate) fn write(&self) -> Value {
        let mut m = self.extra.clone();
        m.insert(KNOWN[0].into(), json!(self.signing_public_key));
        m.insert(KNOWN[1].into(), json!(self.encryption_public_key));
        if let Some(l) = &self.label {
            m.insert("label".into(), json!(l));
        }
        m.insert("addedAt".into(), json!(self.added_at.unwrap_or_else(now_ms)));
        if let Some(t) = self.revoked_at {
            m.insert("revokedAt".into(), json!(t));
        }
        Value::Object(m)
    }
}

pub(crate) fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|s| !s.is_empty()).map(String::from).collect()
}

/// All devices of a grant, also from the older forms without pairs.
pub(crate) fn devices(grant: &Value) -> Vec<Device> {
    let mut out: Vec<Device> = vec![];
    let mut add = |d: Option<Device>| {
        if let Some(d) = d.filter(|d| out.iter().all(|o| o.signing_public_key != d.signing_public_key || o.revoked != d.revoked)) {
            out.push(d);
        }
    };
    let (active, revoked) = (&grant["userKeyPairs"], &grant["revokedUserKeyPairs"]);
    if active.is_array() || revoked.is_array() {
        active.as_array().into_iter().flatten().for_each(|v| add(Device::read(v, false)));
        revoked.as_array().into_iter().flatten().for_each(|v| add(Device::read(v, true)));
        return out;
    }
    let keys = |list: &str, one: &str| if grant[list].is_array() { strings(&grant[list]) } else { strings(&json!([grant[one]])) };
    let encryption = keys("userEncryptionPublicKeys", "userEncryptionPublicKey");
    for (i, s) in keys("userSigningPublicKeys", "userSigningPublicKey").iter().enumerate() {
        add(Device::read(&json!({ "signingPublicKey": s, "encryptionPublicKey": encryption.get(i) }), false));
    }
    out
}

/// The current form plus the older ones for older clients.
fn device_fields(all: &[Device]) -> Vec<(&'static str, Value)> {
    let of = |revoked| all.iter().filter(move |d| d.revoked == revoked);
    let list = |f: fn(&Device) -> &String| of(false).map(f).filter(|k| !k.is_empty()).cloned().collect::<Vec<_>>();
    let mut out = vec![
        ("userKeyPairs", of(false).map(Device::write).collect()),
        ("revokedUserKeyPairs", of(true).map(Device::write).collect()),
        ("userSigningPublicKeys", json!(list(|d| &d.signing_public_key))),
        ("userEncryptionPublicKeys", json!(list(|d| &d.encryption_public_key))),
    ];
    if let Some(d) = of(false).next() {
        out.push(("userSigningPublicKey", json!(d.signing_public_key)));
        out.push(("userEncryptionPublicKey", json!(d.encryption_public_key)));
    }
    out
}

/// The name and `*/O=…` for each level above it, up to `*`.
pub(crate) fn with_wildcards(name: &str) -> Vec<String> {
    let above = name.match_indices('/').map(|(i, _)| format!("*{}", &name[i..]));
    [name.to_string()].into_iter().chain(above).chain(["*".to_string()]).collect()
}

impl Tenant {
    pub(crate) fn name_hash(&self, name: &str) -> String {
        sha256_hex(format!("{}/{}", self.id(), name.nfkc().collect::<String>().to_lowercase()).as_bytes())
    }
    /// Every form under which a name may be stored, oldest first.
    pub(crate) fn name_hashes(&self, name: &str) -> Vec<String> {
        let lower = name.to_lowercase();
        let mut out = vec![sha256_hex(lower.as_bytes()), sha256_hex(format!("{}/{lower}", self.id()).as_bytes()), self.name_hash(name)];
        out.dedup();
        out
    }
    /// Hashes of the name and of `*/O=…` for each level above it. Servers match
    /// rules with wildcards against them.
    fn identity_hashes(&self, name: &str) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for h in with_wildcards(name).iter().flat_map(|v| self.name_hashes(v)) {
            if !out.contains(&h) {
                out.push(h);
            }
        }
        out
    }
    pub(crate) fn seal(&self, text: &str) -> Result<String> {
        Ok(b64(&self.encrypt(text.as_bytes(), DEFAULT_KEY)?))
    }
    pub(crate) fn unseal(&self, text: &str) -> Option<String> {
        String::from_utf8(self.decrypt(&unb64(text).ok()?, DEFAULT_KEY).ok()?).ok()
    }

    /// Current grants of a user by document id, oldest first; also those without
    /// an active device. A name hash works in place of the name.
    pub fn grants(&self, username: &str) -> Result<Vec<(String, Value)>> {
        let mut hashes = self.name_hashes(username);
        hashes.push(username.into());
        let is_his = |v: &Value| v["type"] == "grantaccess" && v["username_hash"].as_str().is_some_and(|h| hashes.iter().any(|x| x == h));
        Ok(self.directory()?.records.iter().filter(|(_, v)| v["form"] == "useroperation" && is_his(v)).cloned().collect())
    }
    /// Devices that may work in the tenant.
    pub fn user_devices(&self, username: &str) -> Result<Vec<Device>> {
        let mut out: Vec<Device> = vec![];
        for d in self.grants(username)?.iter().flat_map(|(_, v)| devices(v)).filter(|d| !d.revoked) {
            match out.iter_mut().find(|o| o.signing_public_key == d.signing_public_key) {
                Some(o) => *o = d,
                None => out.push(d),
            }
        }
        Ok(out)
    }
    /// Of all devices that may work in the tenant.
    pub fn signing_keys(&self) -> Result<Vec<String>> {
        let d = self.directory()?;
        let grants = d.records.iter().filter(|(_, v)| v["form"] == "useroperation" && v["type"] == "grantaccess");
        let mut out: Vec<String> = grants.flat_map(|(_, v)| devices(v)).filter(|d| !d.revoked).map(|d| d.signing_public_key).collect();
        let certified = d.certificates.iter().map(|c| &c.signing_public_key);
        out.extend(certified.filter(|k| d.is_certified_at(k, HEAD)).cloned());
        Ok(out)
    }
    /// The device with this signing key, however the PEM is wrapped.
    pub fn device_by_signing_key(&self, pem: &str) -> Result<Option<Device>> {
        let key = norm(pem);
        let d = self.directory()?;
        let grants = d.records.iter().filter(|(_, v)| v["form"] == "useroperation" && v["type"] == "grantaccess");
        if let Some(found) = grants.flat_map(|(_, v)| devices(v)).find(|d| !d.revoked && norm(&d.signing_public_key) == key) {
            return Ok(Some(found));
        }
        let Some(hash) = d.user_hash_at(pem, HEAD).filter(|_| d.is_certified_at(pem, HEAD)) else { return Ok(None) };
        Ok(self.certified_devices(hash)?.into_iter().find(|d| norm(&d.signing_public_key) == key))
    }

    /// Lets a device work in the tenant. A user with other devices gets one more.
    pub fn register_user(&self, admin: &Identity, user: &PublicUserId, label: Option<&str>) -> Result<()> {
        self.register_user_with(admin, user, label, None)
    }
    /// The same with the document keys the user shall get; without a choice a new user
    /// gets the tenant's. Needs the published key of the user, see `person.rs`.
    pub fn register_user_with(&self, admin: &Identity, user: &PublicUserId, label: Option<&str>, keys: Option<&[&str]>) -> Result<()> {
        let device = Device::new(&user.user_signing_public_key, &user.user_encryption_public_key, label);
        let db = self.open_db(DIRECTORY_DB)?;
        let grants = self.grants(&user.username)?;
        let active = grants.iter().rev().find(|(_, v)| devices(v).iter().any(|d| !d.revoked));
        if let Some((_, grant)) = active {
            let known = devices(grant)
                .into_iter()
                .filter(|d| !d.revoked)
                .any(|d| d.signing_public_key == device.signing_public_key && d.encryption_public_key == device.encryption_public_key);
            if known {
                return Ok(());
            }
            self.edit_grants(admin, &user.username, |all| {
                // Registering a revoked device again makes it active.
                all.retain(|d| d.signing_public_key != device.signing_public_key);
                all.push(device.clone());
            })?;
            // The other devices give the person's key to the new one.
            return self.share_keys_with(admin, &user.username, keys.unwrap_or_default());
        }
        let mut fields = vec![
            ("form", json!("useroperation")),
            ("type", json!("grantaccess")),
            ("username_hash", json!(self.name_hash(&user.username))),
            ("username_hash_v", json!(3)),
            ("user_details_encrypted", json!(self.seal(&json!({ "username": user.username }).to_string())?)),
            ("user_details_encrypted_key", json!(DEFAULT_KEY)),
            ("identity_hashes", json!(self.identity_hashes(&user.username))),
            ("identity_hashes_v", json!(1)),
        ];
        fields.extend(device_fields(&[device]));
        db.create_as(admin, None, PUBLIC_INFOS_KEY, &fields)?;
        self.share_keys_with(admin, &user.username, keys.unwrap_or(&[DEFAULT_KEY]))
    }

    /// Several changes to a user and their devices at once.
    pub fn update_user(&self, admin: &Identity, username: &str, c: &UserChange) -> Result<()> {
        let grants = self.grants(username)?;
        ensure!(!grants.is_empty(), "No active grant found for user \"{username}\"");
        let (now, has) = (clock::now(), |list: &[&str], d: &Device| list.contains(&d.signing_public_key.as_str()));
        let db = self.open_db(DIRECTORY_DB)?;
        let directory = self.directory()?;
        for (id, grant) in grants {
            let mut all = devices(&grant);
            let certified: Vec<_> = directory.certificates.iter().filter(|c| c.is_from(&grant)).collect();
            let is_certified = |k: &str| certified.iter().any(|c| c.signing_public_key == k);
            // Lifting a revocation does not put a device on the grant.
            all.retain(|d| !(d.revoked && has(c.restore, d) && is_certified(&d.signing_public_key)));
            for d in &mut all {
                if let Some((_, label)) = c.labels.iter().find(|(k, _)| *k == d.signing_public_key) {
                    d.label = Some(label.trim().to_string()).filter(|l| !l.is_empty());
                }
                if has(c.restore, d) {
                    (d.revoked, d.revoked_at) = (false, None);
                } else if has(c.revoke, d) && !d.revoked {
                    (d.revoked, d.revoked_at) = (true, Some(now));
                }
            }
            for cert in &certified {
                let key = cert.signing_public_key.as_str();
                if c.revoke.contains(&key) && all.iter().all(|d| d.signing_public_key != key) {
                    let mut d = Device::new(key, &cert.encryption_public_key, cert.label.as_deref());
                    (d.revoked, d.revoked_at) = (true, Some(now));
                    all.push(d);
                }
            }
            let mut fields = device_fields(&all);
            fields.extend([("identity_hashes", json!(self.identity_hashes(username))), ("identity_hashes_v", json!(1))]);
            let mut wipe = c.wipe.map_or_else(|| strings(&grant[WIPE]), |w| w.iter().map(|k| k.to_string()).collect());
            wipe.retain(|k| (all.iter().any(|d| d.signing_public_key == *k) || is_certified(k)) && !c.restore.contains(&k.as_str()));
            wipe.sort();
            wipe.dedup();
            fields.push((WIPE, json!(wipe)));
            let old = SelfGrant::read(&grant);
            let entry = |s: &SelfGrant| json!({ "signingPublicKey": s.signing_public_key, "grantedAt": s.granted_at });
            match c.self_grant {
                Some(Some(key)) => {
                    ensure!(!key.trim().is_empty(), "deviceSelfGrant must be a PEM public key or null");
                    if old.is_none_or(|o| o.revoked_at.is_some() || norm(&o.signing_public_key) != norm(key)) {
                        fields.push(("deviceSelfGrant", json!({ "signingPublicKey": key.trim(), "grantedAt": now })));
                    }
                }
                Some(None) => {
                    if let Some(old) = old.filter(|o| o.revoked_at.is_none()) {
                        let mut v = entry(&old);
                        v["revokedAt"] = json!(now);
                        fields.push(("deviceSelfGrant", v));
                    }
                }
                None => {}
            }
            db.change_as(admin, &mut db.get(&id)?, &fields)?;
        }
        Ok(())
    }
    /// Permits a person to add devices with this key, or no longer.
    pub fn set_device_self_grant(&self, admin: &Identity, username: &str, key: Option<&str>) -> Result<()> {
        self.update_user(admin, username, &UserChange { self_grant: Some(key), ..Default::default() })
    }

    /// Takes devices away from a user: those with the given signing keys, or all.
    /// What they wrote before still counts.
    pub fn revoke_user(&self, admin: &Identity, username: &str, signing_keys: Option<&[&str]>) -> Result<()> {
        if self.grants(username)?.is_empty() {
            return Ok(());
        }
        let now = now_ms();
        self.edit_grants(admin, username, |all| {
            for d in all.iter_mut().filter(|d| !d.revoked && signing_keys.is_none_or(|k| k.contains(&d.signing_public_key.as_str()))) {
                (d.revoked, d.revoked_at) = (true, Some(now));
            }
        })
    }

    /// Asks devices to erase the tenant when they connect next. Independent of
    /// revoking them.
    pub fn request_wipe(&self, admin: &Identity, username: &str, signing_keys: &[&str]) -> Result<()> {
        self.edit_wipe(admin, username, |k| k.extend(signing_keys.iter().map(|s| s.to_string())))
    }
    pub fn cancel_wipe(&self, admin: &Identity, username: &str, signing_keys: &[&str]) -> Result<()> {
        self.edit_wipe(admin, username, |k| k.retain(|k| !signing_keys.contains(&k.as_str())))
    }
    fn edit_wipe(&self, admin: &Identity, username: &str, edit: impl Fn(&mut Vec<String>)) -> Result<()> {
        let grants = self.grants(username)?;
        ensure!(!grants.is_empty(), "No active grant found for user \"{username}\"");
        let db = self.open_db(DIRECTORY_DB)?;
        for (id, grant) in grants {
            let mut keys = strings(&grant[WIPE]);
            edit(&mut keys);
            keys.sort();
            keys.dedup();
            db.change_as(admin, &mut db.get(&id)?, &[(WIPE, json!(keys))])?;
        }
        Ok(())
    }
    pub fn device_keys(&self, username: &str) -> Result<DeviceKeys> {
        let mut out = DeviceKeys::default();
        for (_, g) in self.grants(username)? {
            for d in devices(&g) {
                if d.revoked { &mut out.revoked } else { &mut out.active }.push(d.signing_public_key);
            }
            out.wipe.extend(strings(&g[WIPE]));
        }
        let mut active: Vec<String> = out.active.iter().map(|k| norm(k)).collect();
        for d in self.certified_devices(username)? {
            if !active.contains(&norm(&d.signing_public_key)) {
                active.push(norm(&d.signing_public_key));
                out.active.push(d.signing_public_key);
            }
        }
        out.revoked.retain(|k| !active.contains(&norm(k)));
        Ok(out)
    }
    /// The user a device belongs to: the name, or its hash for a server, which
    /// cannot read names. `grants` takes both.
    pub fn user_of_device(&self, signing_key: &str) -> Result<Option<String>> {
        let (d, key) = (self.directory()?, norm(signing_key));
        let grants = || d.records.iter().rev().filter(|(_, v)| v["type"] == "grantaccess");
        let listed = grants().find(|(_, v)| devices(v).iter().any(|d| !d.revoked && norm(&d.signing_public_key) == key));
        // Also after an administrator revoked a device the person had added: it may have
        // to be told to erase itself.
        let certified = || {
            let mut mine = d.certificates.iter().filter(|c| norm(&c.signing_public_key) == key);
            mine.find_map(|c| grants().find(|(_, v)| c.is_from(v)))
        };
        let Some((_, g)) = listed.or_else(certified) else { return Ok(None) };
        let open = |s: &str| serde_json::from_str::<Value>(&self.unseal(s)?).ok();
        let details = g["user_details_encrypted"].as_str().and_then(open);
        let name = details.as_ref().and_then(|d| d["username"].as_str()).or(g["username_hash"].as_str());
        Ok(name.map(String::from))
    }

    fn edit_grants(&self, admin: &Identity, username: &str, edit: impl Fn(&mut Vec<Device>)) -> Result<()> {
        let grants = self.grants(username)?;
        ensure!(!grants.is_empty(), "No active grant found for user \"{username}\"");
        let db = self.open_db(DIRECTORY_DB)?;
        for (id, grant) in grants {
            let mut all = devices(&grant);
            edit(&mut all);
            db.change_as(admin, &mut db.get(&id)?, &device_fields(&all))?;
        }
        Ok(())
    }

    /// What the device learns when it finds the tenant on a server, encrypted for it.
    pub(crate) fn attach_welcome(&self, admin: &Identity, username: &str, signing_key: &str, sealed: &str) -> Result<()> {
        self.edit_grants(admin, username, |all| {
            for d in all.iter_mut().filter(|d| norm(&d.signing_public_key) == norm(signing_key)) {
                d.extra.insert(WELCOME.into(), json!(sealed));
            }
        })
    }

    fn group(&self, name: &str) -> Result<Option<(String, Value)>> {
        let name = group_name(name);
        Ok(self
            .directory()?
            .records
            .iter()
            .rev()
            .find(|(_, v)| v["form"] == "group" && v["type"] == "group" && v["groupName"] == name)
            .cloned())
    }
    pub fn groups(&self) -> Result<Vec<String>> {
        let d = self.directory()?;
        let mut out: Vec<String> =
            d.records.iter().filter(|(_, v)| v["form"] == "group").filter_map(|(_, v)| v["groupName"].as_str()).map(String::from).collect();
        out.sort();
        out.dedup();
        Ok(out)
    }
    /// Members whose names this user can read.
    pub fn group_members(&self, group: &str) -> Result<Vec<String>> {
        let Some((_, g)) = self.group(group)? else { return Ok(vec![]) };
        let mut out: Vec<String> = vec![];
        for name in strings(&g["members_encrypted"]).iter().filter_map(|s| self.unseal(s)).map(|n| n.trim().to_string()) {
            if !name.is_empty() && !out.contains(&name) {
                out.push(name);
            }
        }
        Ok(out)
    }
    /// Creates the group if it is new.
    pub fn add_to_group(&self, admin: &Identity, group: &str, usernames: &[&str]) -> Result<()> {
        let old = self.group(group)?;
        let (mut hashes, mut sealed) =
            old.as_ref().map_or_else(Default::default, |(_, g)| (strings(&g["members_hashes"]), strings(&g["members_encrypted"])));
        for u in usernames {
            if !self.name_hashes(u).iter().any(|h| hashes.contains(h)) {
                hashes.push(self.name_hash(u));
                sealed.push(self.seal(u)?);
            }
        }
        self.write_group(admin, group, old, hashes, sealed)
    }
    pub fn remove_from_group(&self, admin: &Identity, group: &str, usernames: &[&str]) -> Result<()> {
        let Some((id, g)) = self.group(group)? else { return Ok(()) };
        let gone: Vec<String> = usernames.iter().flat_map(|u| self.name_hashes(u)).collect();
        // Hash and name of a member have the same position.
        let members = strings(&g["members_hashes"]).into_iter().zip(strings(&g["members_encrypted"]));
        let (hashes, sealed) = members.filter(|(h, _)| !gone.contains(h)).unzip();
        self.write_group(admin, group, Some((id, g)), hashes, sealed)
    }
    fn write_group(
        &self,
        admin: &Identity,
        group: &str,
        old: Option<(String, Value)>,
        hashes: Vec<String>,
        sealed: Vec<String>,
    ) -> Result<()> {
        let fields = [
            ("form", json!("group")),
            ("type", json!("group")),
            ("groupName", json!(group_name(group))),
            ("members_hashes", json!(hashes)),
            ("members_encrypted", json!(sealed)),
        ];
        let db = self.open_db(DIRECTORY_DB)?;
        match old {
            Some((id, _)) => db.change_as(admin, &mut db.get(&id)?, &fields),
            None => db.create_as(admin, None, PUBLIC_INFOS_KEY, &fields).map(|_| ()),
        }
    }
}
