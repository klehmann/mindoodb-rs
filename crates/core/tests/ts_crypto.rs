//! The building blocks of the encryption, as an app on a phone needs them. There TypeScript
//! has an adapter for each platform; Rust has the same code everywhere. Checked against
//! published values, not only against itself.
use mindoodb_core::crypto::*;
use mindoodb_core::user::{KeyPair, PrivateUserId};

const PASSWORD: &str = "test-password-123";

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

// ts: ReactNativeCrypto › should generate random values
#[test]
fn random_values() {
    let (a, b): ([u8; 32], [u8; 32]) = (random(), random());
    assert!(a != b && a != [0; 32]);
}

// ts: ReactNativeCrypto › should generate Ed25519 key pair
// ts: ReactNativeCrypto › should export and import Ed25519 public key
// ts: ReactNativeCrypto › should export and import Ed25519 private key
// ts: ReactNativeCrypto › should sign and verify with Ed25519
#[test]
fn signatures() {
    let user = PrivateUserId::create("CN=a", PASSWORD).unwrap();
    let (public, private) = (&user.user_signing_key_pair.public_key, &user.user_signing_key_pair.private_key);
    let encryption = unlock_key(&user.user_encryption_key_pair.private_key, PASSWORD, "encryption").unwrap();
    let signing = unlock_key(private, PASSWORD, "signing").unwrap();
    // Exported and imported.
    let who = Identity::from_pkcs8("CN=a", public, &signing, &encryption).unwrap();
    let signature = who.sign(b"Hello, World!");
    assert_eq!(signature.len(), 64);
    assert!(verify_ed25519(public, b"Hello, World!", &signature).unwrap());
    assert!(!verify_ed25519(public, b"Wrong message", &signature).unwrap());
    assert!(!verify_ed25519(public, b"Hello, World!", &signature[1..]).unwrap());
    let other = KeyPair::signing(PASSWORD).unwrap().public_key;
    assert!(!verify_ed25519(&other, b"Hello, World!", &signature).unwrap());
    // RFC 8032, 7.1, test 2
    let key =
        b64(&[&unhex("302a300506032b6570032100")[..], &unhex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c")].concat());
    let signature = unhex(
        "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
    );
    assert!(verify_ed25519(&key, &[0x72], &signature).unwrap());
}

// ts: ReactNativeCrypto › should generate RSA-OAEP key pair
// ts: ReactNativeCrypto › should export and import RSA-OAEP public key
// ts: ReactNativeCrypto › should encrypt and decrypt with RSA-OAEP
#[test]
fn encryption_for_someone() {
    let user = PrivateUserId::create("CN=a", PASSWORD).unwrap();
    let who = user.unlock(PASSWORD).unwrap();
    let public = &user.user_encryption_key_pair.public_key;
    assert_eq!(pem_der(&who.encryption_public_pem().unwrap()).unwrap(), pem_der(public).unwrap());
    let wrapped = rsa_wrap(public, b"Hello, RSA!").unwrap();
    // 3072 bits
    assert_eq!(wrapped.len(), 384);
    assert_eq!(who.rsa_unwrap(&wrapped).unwrap(), b"Hello, RSA!");
    let other = PrivateUserId::create("CN=b", PASSWORD).unwrap().unlock(PASSWORD).unwrap();
    assert!(other.rsa_unwrap(&wrapped).is_err());
}

// ts: ReactNativeCrypto › should generate AES-GCM key
// ts: ReactNativeCrypto › should import and export AES-GCM key
// ts: ReactNativeCrypto › should encrypt and decrypt with AES-GCM
#[test]
fn encryption_with_a_key() {
    let (key, iv): ([u8; 32], [u8; 12]) = (random(), random());
    let mut sealed = aes_seal(&key, &iv, b"Hello, AES-GCM!").unwrap();
    // The check value behind it has 16 bytes.
    assert_eq!(sealed.len(), 15 + 16);
    assert_eq!(aes_open(&key, &iv, &sealed).unwrap(), b"Hello, AES-GCM!");
    sealed[3] ^= 1;
    assert!(aes_open(&key, &iv, &sealed).is_err());
    assert!(aes_seal(&key[1..], &iv, b"").is_err() && aes_open(&key, &iv[1..], &sealed).is_err());
    // The GCM specification of McGrew and Viega, test case 14
    let sealed = aes_seal(&[0; 32], &[0; 12], &[0; 16]).unwrap();
    assert_eq!(hex(&sealed), "cea7403d4d606b6e074ec5d3baf39d18d0d1c8a799996bf0265b98b5d48ab919");
}

// ts: ReactNativeCrypto › should derive key using PBKDF2
// ts: ReactNativeCrypto › should derive same key with same parameters
#[test]
fn keys_from_passwords() {
    // RFC 7914, 11, the first 32 bytes
    assert_eq!(hex(&derive_key("passwd", b"salt", 1)), "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc");
    assert_eq!(hex(&derive_key("Password", b"NaCl", 80_000)), "4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56");
    assert_ne!(derive_key("Password", b"NaCl", 1), derive_key("password", b"NaCl", 1));
}

// ts: ReactNativeCrypto › should compute SHA-256 digest
// ts: ReactNativeCrypto › should produce consistent digests
#[test]
fn digests() {
    // FIPS 180-2, B.1
    assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_ne!(sha256_hex(b"abd"), sha256_hex(b"abc"));
}

// ts: ReactNativeCrypto › re-encrypts identities with the Expo Go adapter
#[test]
fn another_password() {
    let old = PrivateUserId::create("CN=a", PASSWORD).unwrap();
    let new = old.change_password(PASSWORD, "new-password").unwrap();
    assert_eq!(new.username, old.username);
    for (a, b, purpose) in [
        (&old.user_signing_key_pair, &new.user_signing_key_pair, "signing"),
        (&old.user_encryption_key_pair, &new.user_encryption_key_pair, "encryption"),
    ] {
        assert_eq!(a.public_key, b.public_key);
        assert!(unlock_key(&b.private_key, PASSWORD, purpose).is_err());
        assert_eq!(unlock_key(&b.private_key, "new-password", purpose).unwrap(), unlock_key(&a.private_key, PASSWORD, purpose).unwrap());
    }
}
