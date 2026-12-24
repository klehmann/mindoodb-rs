//! Identity files: a user name with password-protected keys (same JSON as in
//! TypeScript, `PrivateUserId`).
use crate::crypto::{b64, lock_key, random, unlock_key, EncryptedPrivateKey, Identity};
use anyhow::{anyhow, Context, Result};
use ed25519_dalek::{pkcs8::EncodePublicKey as _, SigningKey};
use getrandom::{rand_core::UnwrapErr, SysRng};
use rsa::pkcs8::EncodePrivateKey as _;
use serde::{Deserialize, Serialize};

const SIGNING: &str = "signing";
const ENCRYPTION: &str = "encryption";
const USER_KEY: &str = "userkey";
const SELF_GRANT: &str = "deviceselfgrant";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyPair {
    /// PEM
    pub public_key: String,
    pub private_key: EncryptedPrivateKey,
}

fn pem(der: &[u8]) -> String {
    let text = b64(der);
    // Base64 is ASCII, so any cut is a character boundary.
    let lines: Vec<&str> = (0..text.len()).step_by(64).map(|i| &text[i..text.len().min(i + 64)]).collect();
    format!("-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----", lines.join("\n"))
}

impl KeyPair {
    fn ed25519(password: &str, purpose: &str) -> Result<Self> {
        let seed = random::<32>();
        let public = SigningKey::from_bytes(&seed).verifying_key().to_public_key_der().map_err(|e| anyhow!("{e}"))?;
        // PKCS#8 version 1. The crate writes version 2, which WebCrypto does not read.
        let mut private = vec![0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20];
        private.extend(seed);
        Ok(Self { public_key: pem(public.as_bytes()), private_key: lock_key(&private, password, purpose)? })
    }
    fn rsa(password: &str, purpose: &str) -> Result<Self> {
        let key = rsa::PrivateKey::new(&mut UnwrapErr(SysRng), 3072)?;
        let public = key.to_public_key().to_public_key_der()?;
        Ok(Self { public_key: pem(public.as_bytes()), private_key: lock_key(key.to_pkcs8_der()?.as_bytes(), password, purpose)? })
    }
    /// Ed25519
    pub fn signing(password: &str) -> Result<Self> {
        Self::ed25519(password, SIGNING)
    }
    /// RSA-OAEP with 3072 bits
    pub fn encryption(password: &str) -> Result<Self> {
        Self::rsa(password, ENCRYPTION)
    }
    fn relock(&self, old: &str, new: &str, purpose: &str) -> Result<Self> {
        let private_key = lock_key(&unlock_key(&self.private_key, old, purpose)?, new, purpose)?;
        Ok(Self { public_key: self.public_key.clone(), private_key })
    }
}

/// One device of a user.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrivateUserId {
    pub username: String,
    pub user_signing_key_pair: KeyPair,
    pub user_encryption_key_pair: KeyPair,
    /// The person's key that all their devices share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_key_pair: Option<KeyPair>,
    /// Signs new devices of the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_self_grant_key_pair: Option<KeyPair>,
}

/// What an administrator needs to register the device.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicUserId {
    pub username: String,
    pub user_signing_public_key: String,
    pub user_encryption_public_key: String,
}

impl PrivateUserId {
    pub fn create(username: &str, password: &str) -> Result<Self> {
        Ok(Self {
            username: username.into(),
            user_signing_key_pair: KeyPair::signing(password)?,
            user_encryption_key_pair: KeyPair::encryption(password)?,
            user_key_pair: None,
            device_self_grant_key_pair: None,
        })
    }
    pub fn to_public(&self) -> PublicUserId {
        PublicUserId {
            username: self.username.clone(),
            user_signing_public_key: self.user_signing_key_pair.public_key.clone(),
            user_encryption_public_key: self.user_encryption_key_pair.public_key.clone(),
        }
    }
    pub fn unlock(&self, password: &str) -> Result<Identity> {
        let signing = unlock_key(&self.user_signing_key_pair.private_key, password, SIGNING).context("signing key")?;
        let encryption = unlock_key(&self.user_encryption_key_pair.private_key, password, ENCRYPTION).context("encryption key")?;
        Identity::from_pkcs8(&self.username, &self.user_signing_key_pair.public_key, &signing, &encryption)
    }
    /// Adds the keys of the person if they are missing.
    pub fn ensure_user_key(&mut self, password: &str) -> Result<()> {
        if self.user_key_pair.is_none() {
            self.user_key_pair = Some(KeyPair::rsa(password, USER_KEY)?);
        }
        if self.device_self_grant_key_pair.is_none() {
            self.device_self_grant_key_pair = Some(KeyPair::ed25519(password, SELF_GRANT)?);
        }
        Ok(())
    }
    pub fn change_password(&self, old: &str, new: &str) -> Result<Self> {
        // The person's keys can be fetched again from another device. An unreadable
        // one must not lock the user out, so it is left out.
        let optional = |k: &Option<KeyPair>, purpose| k.as_ref().and_then(|k| k.relock(old, new, purpose).ok());
        Ok(Self {
            username: self.username.clone(),
            user_signing_key_pair: self.user_signing_key_pair.relock(old, new, SIGNING)?,
            user_encryption_key_pair: self.user_encryption_key_pair.relock(old, new, ENCRYPTION)?,
            user_key_pair: optional(&self.user_key_pair, USER_KEY),
            device_self_grant_key_pair: optional(&self.device_self_grant_key_pair, SELF_GRANT),
        })
    }
}
