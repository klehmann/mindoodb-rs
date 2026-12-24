//! Users, their devices and groups in the directory (docs/accesscontrol.md §6.5
//! in the TypeScript repo). Every change needs an administrator's identity.
//!
//! Servers read the directory without the tenant key, so names are stored as
//! hashes, and in clear only encrypted for members of the tenant.
use crate::crypto::{b64, sha256_hex, unb64, Identity};
use crate::keys::{DEFAULT_KEY, PUBLIC_INFOS_KEY};
use crate::trust::DIRECTORY_DB;
use crate::user::PublicUserId;
use crate::{now_ms, Tenant};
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

const KNOWN: [&str; 6] = ["signingPublicKey", "encryptionPublicKey", "label", "addedAt", "revokedAt", "revoked"];

impl Device {
    fn read(v: &Value, revoked: bool) -> Option<Self> {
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
    fn write(&self) -> Value {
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

fn strings(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|s| !s.is_empty()).map(String::from).collect()
}

/// All devices of a grant, also from the older forms without pairs.
fn devices(grant: &Value) -> Vec<Device> {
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

fn group_name(name: &str) -> String {
    name.nfkc().collect::<String>().to_lowercase()
}

impl Tenant {
    fn name_hash(&self, name: &str) -> String {
        sha256_hex(format!("{}/{}", self.id(), name.nfkc().collect::<String>().to_lowercase()).as_bytes())
    }
    /// Every form under which a name may be stored, oldest first.
    fn name_hashes(&self, name: &str) -> Vec<String> {
        let lower = name.to_lowercase();
        let mut out = vec![sha256_hex(lower.as_bytes()), sha256_hex(format!("{}/{lower}", self.id()).as_bytes()), self.name_hash(name)];
        out.dedup();
        out
    }
    /// Hashes of the name and of `*/O=…` for each level above it. Servers match
    /// rules with wildcards against them.
    fn identity_hashes(&self, name: &str) -> Vec<String> {
        let above = name.match_indices('/').map(|(i, _)| format!("*{}", &name[i..]));
        let mut out: Vec<String> = vec![];
        for h in [name.to_string()].into_iter().chain(above).chain(["*".to_string()]).flat_map(|v| self.name_hashes(&v)) {
            if !out.contains(&h) {
                out.push(h);
            }
        }
        out
    }
    fn seal(&self, text: &str) -> Result<String> {
        Ok(b64(&self.encrypt(text.as_bytes(), DEFAULT_KEY)?))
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
    /// The device with this signing key, however the PEM is wrapped.
    pub fn device_by_signing_key(&self, pem: &str) -> Result<Option<Device>> {
        let key = crate::trust::norm(pem);
        let d = self.directory()?;
        let grants = d.records.iter().filter(|(_, v)| v["form"] == "useroperation" && v["type"] == "grantaccess");
        Ok(grants.flat_map(|(_, v)| devices(v)).find(|d| !d.revoked && crate::trust::norm(&d.signing_public_key) == key))
    }

    /// Lets a device work in the tenant. A user with other devices gets one more.
    // Does not distribute document keys yet; that needs the person's key.
    pub fn register_user(&self, admin: &Identity, user: &PublicUserId, label: Option<&str>) -> Result<()> {
        let device = Device {
            signing_public_key: user.user_signing_public_key.clone(),
            encryption_public_key: user.user_encryption_public_key.clone(),
            label: label.map(str::trim).filter(|l| !l.is_empty()).map(String::from),
            added_at: Some(now_ms()),
            revoked_at: None,
            revoked: false,
            extra: Map::new(),
        };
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
            return self.edit_grants(admin, &user.username, |all| {
                // Registering a revoked device again makes it active.
                all.retain(|d| d.signing_public_key != device.signing_public_key);
                all.push(device.clone());
            });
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
        Ok(())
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
        let open = |s: &String| String::from_utf8(self.decrypt(&unb64(s).ok()?, DEFAULT_KEY).ok()?).ok();
        let mut out: Vec<String> = vec![];
        for name in strings(&g["members_encrypted"]).iter().filter_map(open).map(|n| n.trim().to_string()) {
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
