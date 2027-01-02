//! A key with which a device gets new entries while nobody has entered the password, such as a phone that wakes an
//! app up in the background (reference: `fetchkeys/`, `network-sync-protocol.md` §5.5.1).
//!
//! The device vouches for it with a certificate, which the key shows a server when it signs in. It can fetch what the
//! device may read, and nothing else: it does not write, and the keys of the documents stay locked. Servers keep
//! nothing about it. They look at each time whether the device still has access.
use crate::crypto::{b64, unb64, verify_ed25519, Identity};
use crate::now_ms;
use crate::trust::norm;
use crate::user::OpenPair;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};

/// The device signs nothing else with this in front.
const DOMAIN: &str = "mindoodb-fetch-key/v1";
const VERSION: u32 = 1;
const DAY_MS: i64 = 24 * 60 * 60_000;
pub const LIFETIME_MS: i64 = 30 * DAY_MS;
/// Servers take none that is good for longer.
pub const MAX_LIFETIME_MS: i64 = 90 * DAY_MS;
/// So far the clock of a device may be ahead of the server's.
const CLOCK_MS: i64 = 5 * 60_000;
const MAX_KEY: usize = 2048;

/// Public. Alone it is good for nothing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Certificate {
    pub version: u32,
    pub tenant_id: String,
    /// Of the device that vouches for the key.
    pub device_signing_public_key: String,
    pub signing_public_key: String,
    /// Servers encrypt their answers with it.
    pub encryption_public_key: String,
    pub issued_at: i64,
    pub expires_at: i64,
    pub signature: String,
}
impl Certificate {
    fn bytes(&self) -> Result<Vec<u8>> {
        let keys = [&self.device_signing_public_key, &self.signing_public_key, &self.encryption_public_key].map(|k| norm(k));
        let fields = (self.version, &self.tenant_id, &keys[0], &keys[1], &keys[2], self.issued_at, self.expires_at);
        Ok(format!("{DOMAIN}\0{}", serde_json::to_string(&fields)?).into_bytes())
    }
    /// Why a server does not take it at this time. Whether its device has access is another question.
    pub fn refusal(&self, tenant: &str, now: i64) -> Option<&'static str> {
        let keys = [&self.device_signing_public_key, &self.signing_public_key, &self.encryption_public_key];
        let is_odd = self.version != VERSION || keys.iter().any(|k| k.len() > MAX_KEY || !k.contains("PUBLIC KEY"));
        let signed = || {
            let signature = unb64(&self.signature).ok()?;
            verify_ed25519(&self.device_signing_public_key, &self.bytes().ok()?, &signature).ok()
        };
        Some(match () {
            _ if is_odd => "the certificate is malformed",
            _ if self.tenant_id != tenant => "the fetch key belongs to another tenant",
            _ if self.expires_at <= now => "the fetch key has expired",
            _ if self.issued_at > now.saturating_add(CLOCK_MS) => "the fetch key is not valid yet",
            _ if self.expires_at.saturating_sub(self.issued_at) > MAX_LIFETIME_MS => "the fetch key is valid for too long",
            _ if norm(&self.signing_public_key) == norm(&self.device_signing_public_key) => "a fetch key needs a key of its own",
            _ if signed() != Some(true) => "the device did not sign this fetch key",
            _ => return None,
        })
    }
}

/// With the private keys, as JSON, which is the same in TypeScript.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FetchKey {
    pub certificate: Certificate,
    signing_private_key: String,
    encryption_private_key: String,
    /// For what has arrived on this device, until the app takes it in, see `app::background`. Not in TypeScript.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) store_key: Option<String>,
}
impl FetchKey {
    /// `old` is made to last longer. A new RSA key takes a phone some seconds.
    pub fn of(device: &Identity, tenant: &str, lifetime_ms: i64, old: Option<FetchKey>) -> Result<Self> {
        ensure!((1..=MAX_LIFETIME_MS).contains(&lifetime_ms), "a fetch key may be valid for at most {} days", MAX_LIFETIME_MS / DAY_MS);
        let (signing, encryption, signing_private_key, encryption_private_key) = match old {
            Some(k) => {
                let c = k.certificate;
                (c.signing_public_key, c.encryption_public_key, k.signing_private_key, k.encryption_private_key)
            }
            None => {
                let (s, e) = (OpenPair::ed25519()?, OpenPair::rsa()?);
                (s.public_key, e.public_key, b64(&s.private), b64(&e.private))
            }
        };
        let issued_at = now_ms();
        let mut certificate = Certificate {
            version: VERSION,
            tenant_id: tenant.into(),
            device_signing_public_key: device.signing_public_pem.clone(),
            signing_public_key: signing,
            encryption_public_key: encryption,
            issued_at,
            expires_at: issued_at + lifetime_ms,
            signature: String::new(),
        };
        certificate.signature = b64(&device.sign(&certificate.bytes()?));
        Ok(Self { certificate, signing_private_key, encryption_private_key, store_key: None })
    }
    pub fn from_json(json: &str) -> Result<Self> {
        serde_json::from_str(json).context("this is no fetch key")
    }
    pub fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }
    pub fn identity(&self) -> Result<Identity> {
        Identity::from_pkcs8(
            "",
            &self.certificate.signing_public_key,
            &unb64(&self.signing_private_key)?,
            &unb64(&self.encryption_private_key)?,
        )
    }
}
