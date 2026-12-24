//! Login of devices at a server: challenge, signature, token
//! (reference: `AuthenticationService.ts`; guests are not part of it yet).
use crate::crypto::{challenge_bytes, random, verify_ed25519};
use crate::trust::norm;
use crate::{ids, now_ms, Tenant};
use anyhow::Result;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as URL64, Engine};
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

/// More open challenges than this push out the oldest: nobody is logged in yet
/// when asking for one.
const MAX_CHALLENGES: usize = 10_000;

/// Why there is no challenge or token.
#[derive(Debug, PartialEq)]
pub enum Denied {
    Unknown(String),
    Revoked(String),
    /// Wrong signature, or a challenge that is unknown, used or expired.
    Failed(String),
}
impl std::fmt::Display for Denied {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let (Self::Unknown(m) | Self::Revoked(m) | Self::Failed(m)) = self;
        f.write_str(m)
    }
}
impl std::error::Error for Denied {}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Token {
    pub sub: String,
    /// Seconds since 1970, as JWT wants it.
    pub iat: i64,
    pub exp: i64,
    pub tenant_id: String,
    pub device_signing_key: String,
    /// The device gets nothing but the request to erase the tenant.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wipe: bool,
}

struct Challenge {
    user: String,
    device: Option<String>,
    expires: i64,
    used: bool,
}

pub struct Logins {
    secret: [u8; 32],
    pub challenge_ms: i64,
    pub token_ms: i64,
    /// Old clients sign the bare challenge.
    pub accept_legacy: bool,
    /// With the order in which they were made.
    challenges: Mutex<(HashMap<String, Challenge>, VecDeque<String>)>,
}
impl Default for Logins {
    fn default() -> Self {
        Self { secret: random(), challenge_ms: 5 * 60_000, token_ms: 60 * 60_000, accept_legacy: true, challenges: Mutex::default() }
    }
}

pub fn new_challenge() -> String {
    format!("mindoodb-auth-challenge/v2:{}", ids::uuid_v4())
}

/// Keys as text differ in line breaks.
pub fn same_key(a: &str, b: &str) -> bool {
    a == b || norm(a) == norm(b)
}
fn has(keys: &[String], key: &str) -> bool {
    keys.iter().any(|k| same_key(k, key))
}
fn revoked(user: &str) -> String {
    format!("Device access revoked: the tenant administrator revoked this device's access for user \"{user}\". It can no longer sync with this server.")
}
fn internal(e: anyhow::Error) -> Denied {
    Denied::Failed(e.to_string())
}

impl Logins {
    /// A challenge for a user, a device's signing key, or both. The server need
    /// not learn the name.
    pub fn challenge(&self, tenant: &Tenant, username: Option<&str>, device: Option<&str>) -> Result<String, Denied> {
        let sync = "or the tenant's directory database may not have been synced to this server yet. Ask the tenant administrator to sync the directory.";
        let username = username.filter(|u| !u.is_empty());
        let device = device.filter(|d| !d.is_empty());
        let user = match (username, device) {
            (Some(u), _) => u.to_string(),
            (None, Some(d)) => tenant.user_of_device(d).map_err(internal)?.ok_or_else(|| {
                Denied::Unknown(format!(
                    "No active access grant is known for the provided signing key on this server. The access may have been revoked, {sync}"
                ))
            })?,
            _ => return Err(Denied::Unknown("A username or signing public key is required to request a challenge.".into())),
        };
        let keys = tenant.device_keys(&user).map_err(internal)?;
        if keys.active.is_empty() && keys.wipe.is_empty() {
            return Err(if keys.revoked.is_empty() {
                Denied::Unknown(format!(
                    "User \"{user}\" is not found in this server's tenant directory. The user may not have been registered yet, {sync}"
                ))
            } else {
                Denied::Revoked(format!(
                    "User \"{user}\" has no active access grant for this tenant on this server. The access may have been revoked, {sync}"
                ))
            });
        }
        if let Some(d) = device.filter(|d| !has(&keys.active, d) && !has(&keys.wipe, d)) {
            return Err(if has(&keys.revoked, d) {
                Denied::Revoked(revoked(&user))
            } else {
                Denied::Unknown(format!(
                    "This device's signing key is not yet in the tenant directory on this server for user \"{user}\". After the \
                     administrator approved the join request, they must sync the directory database to this server before the new device can connect."
                ))
            });
        }
        let (c, now) = (new_challenge(), now_ms());
        let mut all = self.challenges.lock().unwrap();
        let (map, order) = &mut *all;
        while let Some(old) = order.front() {
            if order.len() < MAX_CHALLENGES && map.get(old).is_some_and(|c| c.expires > now) {
                break;
            }
            map.remove(old);
            order.pop_front();
        }
        map.insert(c.clone(), Challenge { user, device: device.map(String::from), expires: now + self.challenge_ms, used: false });
        order.push_back(c.clone());
        Ok(c)
    }

    /// The token for a signed challenge. Each challenge works once.
    pub fn authenticate(&self, tenant: &Tenant, challenge: &str, signature: &[u8]) -> Result<String, Denied> {
        let fail = |m: &str| Err(Denied::Failed(m.into()));
        let (user, device) = {
            let mut all = self.challenges.lock().unwrap();
            let Some(c) = all.0.get_mut(challenge) else { return fail("Challenge not found or expired") };
            if c.expires <= now_ms() {
                return fail("Challenge expired");
            }
            if std::mem::replace(&mut c.used, true) {
                return fail("Challenge already used");
            }
            (c.user.clone(), c.device.clone())
        };
        // Read again: the directory may have changed since the challenge.
        let keys = tenant.device_keys(&user).map_err(internal)?;
        let mut candidates = keys.active.iter().chain(&keys.wipe).filter(|k| device.as_ref().is_none_or(|d| norm(d) == norm(k))).peekable();
        if candidates.peek().is_none() {
            let gone = device.as_ref().map_or(!keys.revoked.is_empty(), |d| has(&keys.revoked, d));
            return Err(if gone {
                Denied::Revoked(revoked(&user))
            } else {
                Denied::Unknown(format!("User \"{user}\" has no active access grant on this server."))
            });
        }
        let mut signed = vec![challenge_bytes(challenge).map_err(internal)?];
        if self.accept_legacy {
            signed.push(challenge.as_bytes().to_vec());
        }
        let is_his = |k: &&String| signed.iter().any(|b| verify_ed25519(k, b, signature).unwrap_or(false));
        let Some(key) = candidates.find(is_his) else { return fail("Invalid signature") };
        let now = now_ms() / 1000;
        self.sign(&Token {
            sub: user,
            iat: now,
            exp: now + self.token_ms / 1000,
            tenant_id: tenant.id().into(),
            device_signing_key: key.clone(),
            wipe: has(&keys.wipe, key),
        })
        .map_err(internal)
    }

    /// What a token of this server says, even if the user was revoked since.
    pub fn read(&self, tenant: &Tenant, token: &str) -> Option<Token> {
        let (signed, mac) = token.rsplit_once('.')?;
        let (head, body) = signed.split_once('.')?;
        let head: serde_json::Value = serde_json::from_slice(&URL64.decode(head).ok()?).ok()?;
        if head["alg"] != "HS256" {
            return None;
        }
        self.mac(signed).verify_slice(&URL64.decode(mac).ok()?).ok()?;
        let t: Token = serde_json::from_slice(&URL64.decode(body).ok()?).ok()?;
        (t.exp > now_ms() / 1000 && t.tenant_id == tenant.id()).then_some(t)
    }
    /// The token if its device may still work in the tenant now.
    pub fn validate(&self, tenant: &Tenant, token: &str) -> Option<Token> {
        let mut t = self.read(tenant, token)?;
        let keys = tenant.device_keys(&t.sub).ok()?;
        t.wipe = has(&keys.wipe, &t.device_signing_key);
        (t.wipe || has(&keys.active, &t.device_signing_key)).then_some(t)
    }

    fn mac(&self, text: &str) -> Hmac<sha2::Sha256> {
        let mut m = Hmac::new_from_slice(&self.secret).expect("any length works");
        m.update(text.as_bytes());
        m
    }
    fn sign(&self, t: &Token) -> Result<String> {
        let text = format!("{}.{}", URL64.encode(r#"{"alg":"HS256","typ":"JWT"}"#), URL64.encode(serde_json::to_vec(t)?));
        let mac = URL64.encode(self.mac(&text).finalize().into_bytes());
        Ok(format!("{text}.{mac}"))
    }
}
