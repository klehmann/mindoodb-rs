//! Ported from BaseMindooTenantFactory (identities), IdentityTools and
//! DatabaseIdValidation. tests/identity.json is a throwaway identity from the
//! TypeScript code (interop/vectors.cjs).
use mindoodb_core::crypto::{pem_der, rsa_wrap, unlock_key, verify_ed25519, EncryptedPrivateKey};
use mindoodb_core::keys::{KeyBag, WrappingKey, DEFAULT_KEY};
use mindoodb_core::user::{KeyPair, PrivateUserId};
use mindoodb_core::{validate, Identity};
use serde_json::json;
use std::sync::OnceLock;

const PW: &str = "testpassword123";

/// Two identities of one user, created once: RSA keys take a while.
fn users() -> &'static [PrivateUserId; 2] {
    static U: OnceLock<[PrivateUserId; 2]> = OnceLock::new();
    U.get_or_init(|| [0, 1].map(|_| PrivateUserId::create("CN=testuser/O=testtenant", PW).unwrap()))
}
fn check_pem(pem: &str) {
    let lines: Vec<&str> = pem.lines().collect();
    assert_eq!((lines[0], lines[lines.len() - 1]), ("-----BEGIN PUBLIC KEY-----", "-----END PUBLIC KEY-----"));
    assert!(lines.len() > 2 && lines.iter().all(|l| l.len() <= 64));
}
fn check_locked(k: &EncryptedPrivateKey) {
    assert!([&k.ciphertext, &k.iv, &k.tag, &k.salt].iter().all(|s| !s.is_empty()));
    assert_eq!(k.iterations, json!(310_000));
}
/// The unlocked identity signs and decrypts for its public keys.
fn check_usable(who: &Identity, id: &PrivateUserId) {
    assert!(verify_ed25519(&id.user_signing_key_pair.public_key, b"hello", &who.sign(b"hello")).unwrap());
    let wrapped = rsa_wrap(&id.user_encryption_key_pair.public_key, b"secret").unwrap();
    assert_eq!(who.rsa_unwrap(&wrapped).unwrap(), b"secret");
}

// ts: BaseMindooTenantFactory › should create a user ID with signing and encryption key pairs
// ts: BaseMindooTenantFactory › should create a signing key pair with Ed25519 public key and encrypted private key
// ts: BaseMindooTenantFactory › should create an encryption key pair with RSA-OAEP public key and encrypted private key
// ts: BaseMindooTenantFactory › should create valid Ed25519 public key format
// ts: BaseMindooTenantFactory › should create valid RSA-OAEP public key format
#[test]
fn create_an_identity() {
    let u = &users()[0];
    assert_eq!(u.username, "CN=testuser/O=testtenant");
    for k in [&u.user_signing_key_pair, &u.user_encryption_key_pair] {
        check_pem(&k.public_key);
        check_locked(&k.private_key);
    }
    check_usable(&u.unlock(PW).unwrap(), u);
    assert!(u.unlock("wrong").is_err());
}
// ts: BaseMindooTenantFactory › should create 3072-bit RSA keys
#[test]
fn rsa_key_size() {
    use rsa::{pkcs8::DecodePublicKey, traits::PublicKeyParts};
    let der = pem_der(&users()[0].user_encryption_key_pair.public_key).unwrap();
    assert_eq!(rsa::PublicKey::from_public_key_der(&der).unwrap().size() * 8, 3072);
}
// ts: BaseMindooTenantFactory › should create different key pairs for different users
// ts: BaseMindooTenantFactory › should create different encrypted keys even with the same password
// ts: BaseMindooTenantFactory › should create different key pairs on each call
#[test]
fn identities_differ() {
    let [a, b] = users();
    for (x, y) in [(&a.user_signing_key_pair, &b.user_signing_key_pair), (&a.user_encryption_key_pair, &b.user_encryption_key_pair)] {
        assert_ne!(x.public_key, y.public_key);
        let (x, y) = (&x.private_key, &y.private_key);
        assert!(x.salt != y.salt && x.iv != y.iv && x.ciphertext != y.ciphertext);
    }
}
// ts: BaseMindooTenantFactory › should convert private user ID to public user ID
// ts: BaseMindooTenantFactory › should preserve all public fields
#[test]
fn public_part() {
    let u = &users()[0];
    let public = serde_json::to_value(u.to_public()).unwrap();
    let want = json!({
        "username": u.username,
        "userSigningPublicKey": u.user_signing_key_pair.public_key,
        "userEncryptionPublicKey": u.user_encryption_key_pair.public_key
    });
    assert_eq!(public, want);
}
// ts: BaseMindooTenantFactory › should be able to create keys with provided crypto adapter
#[test]
fn single_key_pairs() {
    let k = KeyPair::signing("test").unwrap();
    check_pem(&k.public_key);
    // The purpose is part of the salt: a signing key is no other key.
    assert!(unlock_key(&k.private_key, "test", "signing").is_ok() && unlock_key(&k.private_key, "test", "encryption").is_err());
}
// ts: BaseMindooTenantFactory › should create and store a document key (AES-256)
// ts: BaseMindooTenantFactory › should create different key material on each call
#[test]
fn document_keys() {
    let u = &users()[0];
    let mut bag = KeyBag::new(WrappingKey::derive(&u.user_encryption_key_pair.private_key, PW).unwrap());
    bag.create("testtenant", DEFAULT_KEY, None).unwrap();
    bag.create("testtenant", DEFAULT_KEY, None).unwrap();
    let keys = bag.versions("testtenant", DEFAULT_KEY);
    assert_eq!((keys.len(), keys[0].key.len()), (2, 32));
    assert_ne!(keys[0].key, keys[1].key);
}

// ts: IdentityTools › re-encrypts both private keys and preserves public identity fields
// ts: IdentityTools › fails when the current password is wrong
#[test]
fn change_the_password() {
    let mut old = users()[0].clone();
    old.ensure_user_key(PW).unwrap();
    let new = old.change_password(PW, "new-password").unwrap();
    assert_eq!(new.to_public(), old.to_public());
    assert_ne!(new.user_signing_key_pair.private_key.ciphertext, old.user_signing_key_pair.private_key.ciphertext);
    assert!(new.unlock(PW).is_err());
    check_usable(&new.unlock("new-password").unwrap(), &new);
    let user_key = new.user_key_pair.as_ref().unwrap();
    assert_eq!(user_key.public_key, old.user_key_pair.as_ref().unwrap().public_key);
    assert!(unlock_key(&user_key.private_key, "new-password", "userkey").is_ok());
    let self_grant = new.device_self_grant_key_pair.as_ref().unwrap();
    assert!(unlock_key(&self_grant.private_key, "new-password", "deviceselfgrant").is_ok());
    assert!(old.change_password("wrong-password", "x").is_err());
}
// ts: IdentityTools › still opens signing keys when a stored User-Key cannot be decrypted
#[test]
fn unreadable_user_key_does_not_lock_out() {
    let broken = json!({ "ciphertext": "not-valid", "iv": "AAAA", "tag": "AAAA", "salt": "AAAA", "iterations": 100_000 });
    let mut u = users()[0].clone();
    let private_key = serde_json::from_value(broken).unwrap();
    u.user_key_pair = Some(KeyPair { public_key: "-----BEGIN PUBLIC KEY-----\nMIIB\n-----END PUBLIC KEY-----".into(), private_key });
    let new = u.change_password(PW, PW).unwrap();
    assert_eq!(new.to_public(), u.to_public());
    assert!(new.user_key_pair.is_none());
}
/// A foreign public key next to one's own private key would sign as that person.
#[test]
fn mismatched_signing_keys() {
    let mut u = users()[0].clone();
    u.user_signing_key_pair.public_key.clone_from(&users()[1].user_signing_key_pair.public_key);
    assert!(u.unlock(PW).err().unwrap().to_string().contains("Signing key pair mismatch"));
}
#[test]
fn identity_from_typescript() {
    let text = include_str!("identity.json");
    let u: PrivateUserId = serde_json::from_str(text).unwrap();
    check_usable(&u.unlock("vector-password").unwrap(), &u);
    // Written back, nothing is lost or renamed.
    assert_eq!(serde_json::to_value(&u).unwrap(), serde_json::from_str::<serde_json::Value>(text).unwrap());
}
/// Writes an identity for interop/identity.cjs.
#[test]
#[ignore]
fn identity_for_typescript() {
    let mut u = users()[0].clone();
    u.ensure_user_key(PW).unwrap();
    std::fs::write(std::env::var("MDB_IDENTITY").unwrap(), serde_json::to_string(&u).unwrap()).unwrap();
}

// ts: DatabaseIdValidation › accepts %j
// ts: DatabaseIdValidation › still rejects ids outside the character set
#[test]
fn database_ids() {
    for id in ["directory", "teacher_core", "test-db", "test.database", "TestDatabase", "0190abc", &"a".repeat(64)] {
        validate::database_id(id).unwrap();
        assert_eq!(validate::new_database_id(id).is_ok(), id != "TestDatabase");
    }
    for id in ["has space", "_leading", ".leading", "-leading", "", "größe", "a/b", "a\n", &"a".repeat(65)] {
        assert!(validate::database_id(id).is_err() && validate::new_database_id(id).is_err(), "{id}");
    }
}
// ts: DatabaseIdValidation › rejects uppercase, because the id becomes a directory name
// ts: DatabaseIdValidation › throws from the assertion helper and returns the id otherwise
#[test]
fn new_databases_are_lowercase() {
    assert!(validate::new_database_id("Sales").unwrap_err().to_string().contains("lowercase"));
    assert!(validate::new_database_id("sales").is_ok() && validate::database_id("Sales").is_ok());
}
// ts: DatabaseIdValidation › rejects the Windows device name %j
// ts: DatabaseIdValidation › rejects a reserved device name that carries an extension
// ts: DatabaseIdValidation › rejects a trailing dot, which Windows strips from directory names
#[test]
fn new_databases_work_on_windows() {
    for id in ["con", "prn", "aux", "nul", "com1", "com9", "lpt1", "lpt9", "nul.docs"] {
        assert!(validate::new_database_id(id).unwrap_err().to_string().contains("reserved"), "{id}");
    }
    for id in ["console", "com10", "com0", "com"] {
        validate::new_database_id(id).unwrap();
    }
    assert!(validate::new_database_id("archive.").unwrap_err().to_string().contains("dot"));
}
#[test]
fn tenant_ids() {
    for id in ["acme", "acme_1-x", "0a"] {
        validate::tenant_id(id).unwrap();
    }
    for id in ["", "Acme", "-a", "a.b", "admin", "device", &"a".repeat(65)] {
        assert!(validate::tenant_id(id).is_err(), "{id}");
    }
}
