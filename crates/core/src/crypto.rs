use crate::lock::Mutex;
use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use ed25519_dalek::pkcs8::{DecodePrivateKey, DecodePublicKey};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use getrandom::{rand_core::UnwrapErr, SysRng};
use rsa::{Oaep, PrivateKey as RsaPrivateKey, PublicKey as RsaPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub fn b64(b: &[u8]) -> String {
    STANDARD.encode(b)
}
pub fn unb64(s: &str) -> Result<Vec<u8>> {
    Ok(STANDARD.decode(s)?)
}
/// For links.
pub fn b64url(b: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(b)
}
pub fn unb64url(s: &str) -> Result<Vec<u8>> {
    Ok(URL_SAFE_NO_PAD.decode(s)?)
}
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
pub fn sha256_hex(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}
pub fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("system random source");
    b
}

pub fn aes_seal(key: &[u8], iv: &[u8; 12], plain: &[u8]) -> Result<Vec<u8>> {
    let c = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow!("AES-256 key must be 32 bytes"))?;
    c.encrypt(&Nonce::from(*iv), plain).map_err(|_| anyhow!("AES-GCM encrypt failed"))
}
/// The same with bytes that are not encrypted but must be the same when opening.
pub(crate) fn aes_seal_with(key: &[u8], iv: &[u8; 12], plain: &[u8], context: &[u8]) -> Result<Vec<u8>> {
    let c = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow!("AES-256 key must be 32 bytes"))?;
    c.encrypt(&Nonce::from(*iv), Payload { msg: plain, aad: context }).map_err(|_| anyhow!("AES-GCM encrypt failed"))
}
pub(crate) fn aes_open_with(key: &[u8], iv: &[u8], data: &[u8], context: &[u8]) -> Result<Vec<u8>> {
    let iv: [u8; 12] = iv.try_into().context("IV must be 12 bytes")?;
    let c = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow!("AES-256 key must be 32 bytes"))?;
    c.decrypt(&Nonce::from(iv), Payload { msg: data, aad: context }).map_err(|_| anyhow!("AES-GCM authentication failed"))
}
pub fn aes_open(key: &[u8], iv: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let iv: [u8; 12] = iv.try_into().context("IV must be 12 bytes")?;
    let c = Aes256Gcm::new_from_slice(key).map_err(|_| anyhow!("AES-256 key must be 32 bytes"))?;
    c.decrypt(&Nonce::from(iv), data).map_err(|_| anyhow!("AES-GCM authentication failed"))
}

/// Document keys by id; several versions per id, newest first.
#[derive(Default, Clone, PartialEq)]
pub struct KeyRing(HashMap<String, Vec<Vec<u8>>>, HashSet<String>);

impl KeyRing {
    pub fn add(&mut self, id: &str, key: Vec<u8>) {
        self.0.entry(id.into()).or_default().insert(0, key);
    }
    /// The key of a sealed document, newest first. `partial` if older versions are missing.
    pub(crate) fn put_sealed(&mut self, id: &str, versions: Vec<Vec<u8>>, partial: bool) {
        self.0.insert(id.into(), versions);
        if partial {
            self.1.insert(id.into());
        }
    }
    pub(crate) fn is_partial(&self, id: &str) -> bool {
        self.1.contains(id)
    }
    pub fn has(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }
    pub(crate) fn newest(&self, id: &str) -> Option<&[u8]> {
        self.0.get(id)?.first().map(Vec::as_slice)
    }
    /// `IV(12) || ciphertext+tag`
    pub fn encrypt(&self, id: &str, plain: &[u8]) -> Result<Vec<u8>> {
        let key = self.0.get(id).and_then(|v| v.first()).ok_or_else(|| anyhow!("no key {id}"))?;
        let iv = random::<12>();
        let mut out = iv.to_vec();
        out.extend(aes_seal(key, &iv, plain)?);
        Ok(out)
    }
    /// `1 || IV(12) || ciphertext+tag`. The IV comes from the content, so the same file
    /// is stored once however many documents have it.
    pub fn encrypt_file(&self, id: &str, plain: &[u8]) -> Result<Vec<u8>> {
        let key = self.0.get(id).and_then(|v| v.first()).ok_or_else(|| anyhow!("no key {id}"))?;
        let iv: [u8; 12] = Sha256::digest(plain)[..12].try_into()?;
        Ok([&[1][..], &iv, &aes_seal(key, &iv, plain)?].concat())
    }
    /// The first byte tells how the IV was chosen (0: at random).
    pub fn decrypt_file(&self, id: &str, data: &[u8]) -> Result<Vec<u8>> {
        match data.split_first() {
            Some((0 | 1, rest)) => self.decrypt(id, rest),
            Some((mode, _)) => bail!("Invalid encryption mode: {mode}"),
            None => bail!("encrypted payload too short"),
        }
    }
    pub fn decrypt(&self, id: &str, data: &[u8]) -> Result<Vec<u8>> {
        if data.len() < 12 {
            bail!("encrypted payload too short");
        }
        let versions = self.0.get(id).ok_or_else(|| anyhow!("no key {id}"))?;
        versions.iter().find_map(|k| aes_open(k, &data[..12], &data[12..]).ok()).ok_or_else(|| anyhow!("no version of key {id} fits"))
    }
}

/// The same for the same parts only. Not a `RandomState`: that one is known to everybody in a browser.
pub(crate) fn print(parts: &[&[u8]]) -> u128 {
    let mut h = Sha256::new();
    for p in parts {
        h.update((p.len() as u64).to_be_bytes());
        h.update(p);
    }
    u128::from_be_bytes(h.finalize()[..16].try_into().expect("32 bytes"))
}
/// Signatures that were checked before.
pub(crate) struct Checked(u128);
static CHECKED: Mutex<Option<HashSet<u128>>> = Mutex::new(None);
impl Checked {
    /// So many are remembered: about 5 MB.
    const MANY: usize = 1 << 17;
    pub fn of(parts: &[&[u8]]) -> Self {
        Self(print(parts))
    }
    pub fn is_there(&self) -> bool {
        CHECKED.lock().unwrap().as_ref().is_some_and(|c| c.contains(&self.0))
    }
    pub fn keep(&self) {
        let mut known = CHECKED.lock().unwrap();
        let known = known.get_or_insert_default();
        if known.len() >= Self::MANY {
            known.clear();
        }
        known.insert(self.0);
    }
}

/// Verifies against a PEM key. Parsed keys are cached: a pull usually has few
/// authors. The cache is bounded so it cannot grow with the data.
pub fn verify_ed25519(pem: &str, msg: &[u8], sig: &[u8]) -> Result<bool> {
    static CACHE: Mutex<Vec<(String, VerifyingKey)>> = Mutex::new(Vec::new());
    let mut cache = CACHE.lock().unwrap();
    let key = match cache.iter().find(|(p, _)| p == pem) {
        Some((_, k)) => *k,
        None => {
            let k = VerifyingKey::from_public_key_der(&pem_der(pem)?).map_err(|e| anyhow!("Ed25519 public key: {e}"))?;
            if cache.len() >= 64 {
                cache.remove(0);
            }
            cache.push((pem.into(), k));
            k
        }
    };
    drop(cache);
    let Ok(sig) = Signature::from_slice(sig) else { return Ok(false) };
    Ok(key.verify(msg, &sig).is_ok())
}

pub fn pem_der(pem: &str) -> Result<Vec<u8>> {
    let body: String = pem.lines().filter(|l| !l.starts_with("-----")).flat_map(|l| l.trim().chars()).collect();
    unb64(&body)
}

pub fn rsa_wrap(public_pem: &str, key: &[u8]) -> Result<Vec<u8>> {
    use rsa::pkcs8::DecodePublicKey as _;
    let k = RsaPublicKey::from_public_key_der(&pem_der(public_pem)?)?;
    Ok(k.encrypt(&mut UnwrapErr(SysRng), Oaep::<Sha256>::new(), key)?)
}

/// A device identity with unlocked keys.
#[derive(Clone)]
pub struct Identity {
    pub username: String,
    pub signing_public_pem: String,
    signing: SigningKey,
    encryption: RsaPrivateKey,
}

impl Identity {
    pub fn from_pkcs8(username: &str, signing_public_pem: &str, signing: &[u8], encryption: &[u8]) -> Result<Self> {
        use rsa::pkcs8::DecodePrivateKey as _;
        let signing = <SigningKey as DecodePrivateKey>::from_pkcs8_der(signing).map_err(|e| anyhow!("signing key: {e}"))?;
        // Otherwise it could write in the name of someone else, and only others
        // would notice.
        let named = VerifyingKey::from_public_key_der(&pem_der(signing_public_pem)?).map_err(|e| anyhow!("signing key: {e}"))?;
        ensure!(named == signing.verifying_key(), "Signing key pair mismatch: the private key does not belong to the public key");
        Ok(Self {
            username: username.into(),
            signing_public_pem: signing_public_pem.into(),
            signing,
            encryption: RsaPrivateKey::from_pkcs8_der(encryption).map_err(|e| anyhow!("encryption key: {e}"))?,
        })
    }
    /// For what this user keeps on the device in readable form otherwise.
    pub(crate) fn cache_key(&self) -> [u8; 32] {
        hkdf(&self.signing.to_bytes(), "mindoodb-cache/v1")
    }
    /// For a cache that is a SQLite file.
    pub(crate) fn cache_file_key(&self, context: &str) -> crate::sqlite::Key {
        crate::sqlite::Key::new(hkdf(&self.signing.to_bytes(), &format!("mindoodb-cache-file/v1 {context}")))
    }
    /// For the stores of a tenant. The same for all of this device, also with another password.
    pub(crate) fn store_key(&self, tenant: &str) -> crate::sqlite::Key {
        crate::sqlite::Key::new(hkdf(&self.signing.to_bytes(), &format!("mindoodb-store/v1 {tenant}")))
    }
    /// The secret key under which other devices of this tenant reach this one.
    pub fn endpoint_key(&self, tenant: &str) -> [u8; 32] {
        hkdf(&self.signing.to_bytes(), &format!("mindoodb-endpoint/v1 {tenant}"))
    }
    pub fn encryption_public_pem(&self) -> Result<String> {
        use rsa::pkcs8::EncodePublicKey as _;
        Ok(pem(self.encryption.to_public_key().to_public_key_der()?.as_bytes()))
    }
    pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
        self.signing.sign(msg).to_bytes().to_vec()
    }
    pub fn rsa_unwrap(&self, wrapped: &[u8]) -> Result<Vec<u8>> {
        // Blinded: RSA decryption timing must not depend on the key.
        Ok(self.encryption.decrypt_blinded(&mut UnwrapErr(SysRng), Oaep::<Sha256>::new(), wrapped)?)
    }
    /// Opens what [`seal_for`] made.
    pub fn open_sealed(&self, sealed: &[u8]) -> Result<Vec<u8>> {
        open_with(sealed, |wrapped| self.rsa_unwrap(wrapped))
    }
}

fn open_with(sealed: &[u8], unwrap: impl FnOnce(&[u8]) -> Result<Vec<u8>>) -> Result<Vec<u8>> {
    let short = || anyhow!("encrypted data is cut off");
    let (n, rest) = sealed.split_first_chunk::<2>().ok_or_else(short)?;
    let (wrapped, rest) = rest.split_at_checked(u16::from_be_bytes(*n) as usize).ok_or_else(short)?;
    let (iv, data) = rest.split_first_chunk::<12>().ok_or_else(short)?;
    aes_open(&unwrap(wrapped)?, iv, data)
}
/// The same with an RSA key as PKCS#8.
pub(crate) fn open_sealed_with(pkcs8: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
    open_with(sealed, |wrapped| unwrap_with(pkcs8, wrapped))
}
/// `Identity::rsa_unwrap` with a key as PKCS#8.
fn unwrap_with(pkcs8: &[u8], wrapped: &[u8]) -> Result<Vec<u8>> {
    use rsa::pkcs8::DecodePrivateKey as _;
    let key = RsaPrivateKey::from_pkcs8_der(pkcs8).map_err(|e| anyhow!("encryption key: {e}"))?;
    Ok(key.decrypt_blinded(&mut UnwrapErr(SysRng), Oaep::<Sha256>::new(), wrapped)?)
}

pub(crate) fn pem(der: &[u8]) -> String {
    let text = b64(der);
    // Base64 is ASCII, so any cut is a character boundary.
    let lines: Vec<&str> = (0..text.len()).step_by(64).map(|i| &text[i..text.len().min(i + 64)]).collect();
    format!("-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----", lines.join("\n"))
}

/// Short name of a public key, as people see it: `6f:0a:…`, 8 bytes.
pub fn fingerprint(public_pem: &str) -> String {
    let source = pem_der(public_pem).ok().filter(|d| !d.is_empty()).unwrap_or_else(|| public_pem.into());
    let bytes: Vec<String> = Sha256::digest(&source)[..8].iter().map(|b| format!("{b:02x}")).collect();
    bytes.join(":")
}

/// An Ed25519 key that signs for a person, not for a device.
pub(crate) struct SignKey {
    pub public_key: String,
    key: SigningKey,
}
impl SignKey {
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self> {
        Self::new(SigningKey::from_bytes(seed))
    }
    pub fn from_pkcs8(der: &[u8]) -> Result<Self> {
        Self::new(<SigningKey as DecodePrivateKey>::from_pkcs8_der(der).map_err(|e| anyhow!("signing key: {e}"))?)
    }
    fn new(key: SigningKey) -> Result<Self> {
        use ed25519_dalek::pkcs8::EncodePublicKey as _;
        let public = key.verifying_key().to_public_key_der().map_err(|e| anyhow!("{e}"))?;
        Ok(Self { public_key: pem(public.as_bytes()), key })
    }
    /// Base64
    pub fn sign(&self, message: &[u8]) -> String {
        b64(&self.key.sign(message).to_bytes())
    }
}

/// HKDF with SHA-256, no salt and 32 bytes of output.
pub(crate) fn hkdf(secret: &[u8], info: &str) -> [u8; 32] {
    use hmac::{Hmac, Mac};
    let mac = |key: &[u8], data: &[u8]| -> [u8; 32] {
        let mut m = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(key).expect("any length");
        m.update(data);
        m.finalize().into_bytes().into()
    };
    mac(&mac(&[0; 32], secret), &[info.as_bytes(), &[1]].concat())
}

/// Encrypts data of any length for the owner of an RSA key: length of the wrapped
/// AES key (2 bytes), that key, IV, content.
pub fn seal_for(public_pem: &str, plain: &[u8]) -> Result<Vec<u8>> {
    let (key, iv) = (random::<32>(), random::<12>());
    let wrapped = rsa_wrap(public_pem, &key)?;
    Ok([&(wrapped.len() as u16).to_be_bytes()[..], &wrapped, &iv, &aes_seal(&key, &iv, plain)?].concat())
}

/// A key that is encrypted with a password, as in identity files.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EncryptedPrivateKey {
    pub ciphertext: String,
    pub iv: String,
    pub tag: String,
    pub salt: String,
    #[serde(default)]
    pub iterations: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<i64>,
}

pub const PBKDF2_ITERATIONS: u32 = 310_000;
pub const MIN_PBKDF2_ITERATIONS: u32 = 60_000;

/// Iterations to unlock a stored key with. Never below the minimum: a file with a
/// lowered count must not make guessing its password cheap.
pub fn stored_iterations(stored: &serde_json::Value) -> u32 {
    let n = stored.as_f64().or_else(|| stored.as_str()?.trim().parse().ok()).filter(|n: &f64| n.is_finite());
    n.map_or(PBKDF2_ITERATIONS, |n| (n as u32).max(MIN_PBKDF2_ITERATIONS))
}

pub fn derive_key(password: &str, salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut key = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, iterations, &mut key);
    key
}

/// `purpose` is part of the salt: "signing" or "encryption" for the keys of an
/// identity.
pub fn unlock_key(k: &EncryptedPrivateKey, password: &str, purpose: &str) -> Result<Vec<u8>> {
    let salt = [unb64(&k.salt)?, purpose.into()].concat();
    let data = [unb64(&k.ciphertext)?, unb64(&k.tag)?].concat();
    aes_open(&derive_key(password, &salt, stored_iterations(&k.iterations)), &unb64(&k.iv)?, &data)
}
pub fn lock_key(plain: &[u8], password: &str, purpose: &str) -> Result<EncryptedPrivateKey> {
    let (salt, iv) = (random::<16>(), random::<12>());
    let key = derive_key(password, &[&salt, purpose.as_bytes()].concat(), PBKDF2_ITERATIONS);
    let sealed = aes_seal(&key, &iv, plain)?;
    let (data, tag) = sealed.split_at(plain.len());
    Ok(EncryptedPrivateKey {
        ciphertext: b64(data),
        iv: b64(&iv),
        tag: b64(tag),
        salt: b64(&salt),
        iterations: PBKDF2_ITERATIONS.into(),
        created_at: None,
    })
}

/// Bytes a client signs for a login challenge. Unknown forms are refused, so a
/// server cannot obtain a signature over arbitrary data.
pub fn challenge_bytes(challenge: &str) -> Result<Vec<u8>> {
    let is_uuid = |s: &str| {
        s.len() == 36 && s.bytes().enumerate().all(|(i, c)| if [8, 13, 18, 23].contains(&i) { c == b'-' } else { c.is_ascii_hexdigit() })
    };
    match challenge.strip_prefix("mindoodb-auth-challenge/v2:") {
        Some(u) if is_uuid(u) => Ok([b"mindoodb-auth/v2\0", challenge.as_bytes()].concat()),
        None if is_uuid(challenge) => Ok(challenge.as_bytes().to_vec()),
        _ => bail!("refusing to sign a challenge in an unknown format"),
    }
}

/// A server's witness key: signs receipts for accepted entries.
pub struct Witness {
    key: SigningKey,
    pub public_pem: String,
}
impl Witness {
    /// Servers sign receipts with their identity's key.
    pub fn of(who: &Identity) -> Self {
        Self { key: who.signing.clone(), public_pem: who.signing_public_pem.clone() }
    }
    pub fn from_seed(seed: &[u8; 32]) -> Result<Self> {
        use ed25519_dalek::pkcs8::EncodePublicKey;
        let key = SigningKey::from_bytes(seed);
        let der = key.verifying_key().to_public_key_der().map_err(|e| anyhow!("{e}"))?;
        let public_pem = format!("-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----", b64(der.as_bytes()));
        Ok(Self { key, public_pem })
    }
    pub fn stamp(&self, m: &mut crate::EntryMeta, db_id: &str, now: i64) {
        let sig = self.key.sign(&m.witness_bytes(db_id, now, &self.public_pem)).to_bytes();
        m.received_at = Some(now);
        m.received_by_public_key = Some(self.public_pem.clone());
        m.received_date_signature = Some(b64(&sig));
        m.extra.insert("receiptScheme".into(), crate::receipt::SCHEME.into());
    }
}

#[cfg(test)]
mod tests {
    // ts: ReactNativeCrypto › should sign and verify with HMAC-SHA256
    #[test]
    fn keys_from_keys() {
        // RFC 5869, A.3, the first 32 bytes. It is made of three HMACs.
        let key = super::hkdf(&[0x0b; 22], "");
        assert_eq!(super::hex(&key), "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d");
        assert_ne!(super::hkdf(&[0x0b; 22], "x"), key);
    }
}
