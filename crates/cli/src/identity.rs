//! Identity files: making and showing them, a new password, and the part that others may have.
use crate::{arguments, init};
use anyhow::{ensure, Context, Result};
use mindoodb_core::names;
use mindoodb_core::user::PrivateUserId;
use serde_json::json;
use std::path::Path;

pub const USAGE: &str = "usage: mdb identity info|change-password|export-public [--identity] <file> [--output <file>]
       mdb identity create --name <anna/acme> <file>";

pub fn load(path: &str) -> Result<PrivateUserId> {
    let bytes = std::fs::read(path).with_context(|| format!("cannot read {path}"))?;
    serde_json::from_slice(&bytes).with_context(|| format!("{path} is not an identity file"))
}
/// Never leaves half a file behind: it may be the only copy of the keys.
fn save(path: &str, id: &PrivateUserId) -> Result<()> {
    let temp = format!("{path}.{}.tmp", std::process::id());
    std::fs::write(&temp, serde_json::to_string_pretty(id)? + "\n")?;
    if let Ok(old) = std::fs::metadata(path) {
        std::fs::set_permissions(&temp, old.permissions())?;
    }
    std::fs::rename(&temp, path).inspect_err(|_| _ = std::fs::remove_file(&temp)).with_context(|| format!("cannot write {path}"))
}

/// `ask` gets a password from whoever runs the program. Returns what to print.
pub fn run(args: &[String], ask: &mut dyn FnMut(&str) -> Result<String>) -> Result<String> {
    let (known, free) = arguments(args, &["identity", "output", "name"])?;
    let command = free.first().map(String::as_str).unwrap_or_default();
    let path = known.get("identity").or(free.get(1)).context(USAGE)?;
    match command {
        "create" => {
            let typed = known.get("name").context(USAGE)?;
            let name = names::setup(typed).with_context(|| format!("--name {} (got \"{typed}\")", init::NAME))?;
            ensure!(!Path::new(path).exists(), "{path} exists already");
            let password = ask("Password for the identity: ")?;
            ensure!(!password.is_empty(), "a password is required");
            ensure!(ask("Confirm the password: ")? == password, "The passwords do not match");
            init::write(Path::new(path), &json!(PrivateUserId::create(&name, &password)?))?;
            Ok(format!("Identity {name}: {path}"))
        }
        "info" => {
            let id = load(path)?;
            let hash = mindoodb_core::crypto::sha256_hex(id.username.to_lowercase().as_bytes());
            Ok(format!(
                "Identity file: {path}\nUsername: {}\nPublic user ID (hex): {hash}\nSigning public key:\n{}\nEncryption public key:\n{}\n\
                 Encrypted private keys present: yes",
                id.username, id.user_signing_key_pair.public_key, id.user_encryption_key_pair.public_key
            ))
        }
        "change-password" => {
            let id = load(path)?;
            let old = ask("Current password: ")?;
            let new = ask("New password: ")?;
            ensure!(!new.is_empty(), "The new password cannot be empty");
            ensure!(ask("Confirm new password: ")? == new, "The passwords do not match");
            save(path, &id.change_password(&old, &new)?)?;
            Ok(format!("Updated password for identity: {path}"))
        }
        "export-public" => {
            let public = serde_json::to_string_pretty(&json!(load(path)?.to_public()))?;
            let Some(out) = known.get("output") else { return Ok(public) };
            ensure!(
                !Path::new(out).exists() || std::fs::canonicalize(out)? != std::fs::canonicalize(path)?,
                "that would overwrite the identity"
            );
            std::fs::write(out, public + "\n").with_context(|| format!("cannot write {out}"))?;
            Ok(format!("Public identity written to: {out}"))
        }
        _ => anyhow::bail!(USAGE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn no(_: &str) -> Result<String> {
        panic!("nothing to ask")
    }
    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    // ts: IdentityTools › prints help for identity:info when called without parameters
    // ts: IdentityTools › prints identity info for a valid file
    // ts: IdentityTools › prints help for identity:change-password when called without parameters
    // ts: IdentityTools › changes the password of an identity file
    // ts: IdentityTools › exports the public portion of an identity
    #[test]
    fn identity_files() {
        for a in [&[][..], &["info"], &["change-password"], &["nonsense", "x"]] {
            assert_eq!(run(&args(a), &mut no).unwrap_err().to_string(), USAGE);
        }
        let dir = std::env::temp_dir().join(format!("mdbrs-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str| dir.join(name).to_str().unwrap().to_string();
        let (path, out) = (file("me.identity.json"), file("me.public.json"));
        let id = PrivateUserId::create("CN=identity-tool-user/O=test", "old-password").unwrap();
        save(&path, &id).unwrap();

        let text = run(&args(&["info", "--identity", &path]), &mut no).unwrap();
        for part in [
            &format!("Identity file: {path}"),
            &format!("Username: {}", id.username),
            "Public user ID (hex): ",
            "private keys present: yes",
        ] {
            assert!(text.contains(part), "{text}");
        }
        run(&args(&["export-public", &path, "--output", &out]), &mut no).unwrap();
        let public: Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
        let expected = json!({ "username": id.username, "userSigningPublicKey": id.user_signing_key_pair.public_key,
            "userEncryptionPublicKey": id.user_encryption_key_pair.public_key });
        assert_eq!(public, expected);
        assert!(run(&args(&["export-public", &path, "--output", &path]), &mut no).is_err());
        assert!(run(&args(&["info", &out]), &mut no).unwrap_err().to_string().contains("not an identity file"));

        let change = |answers: [&str; 3]| {
            let mut answers = answers.into_iter();
            run(&args(&["change-password", &path]), &mut |_| Ok(answers.next().unwrap().into()))
        };
        let create = |name: &str, answers: [&str; 2]| {
            let mut answers = answers.into_iter();
            run(&args(&["create", "--name", name, &file("new.json")]), &mut |_| Ok(answers.next().unwrap().into()))
        };
        assert!(create("anna", ["a", "a"]).unwrap_err().to_string().contains("organization"));
        assert!(create("anna/acme", ["a", "b"]).is_err() && !Path::new(&file("new.json")).exists());
        create("anna/acme", ["a", "a"]).unwrap();
        assert!(create("anna/acme", ["a", "a"]).unwrap_err().to_string().contains("exists already"));
        let new = load(&file("new.json")).unwrap();
        assert!(new.username == "cn=anna/o=acme" && new.unlock("a").is_ok());
        std::fs::remove_file(file("new.json")).unwrap();

        assert!(change(["old-password", "a", "b"]).is_err());
        assert!(change(["wrong", "a", "a"]).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "no temporary files stay");
        change(["old-password", "rotated", "rotated"]).unwrap();
        let new = load(&path).unwrap();
        assert_eq!(new.to_public().user_signing_public_key, id.user_signing_key_pair.public_key);
        assert!(new.unlock("rotated").is_ok() && new.unlock("old-password").is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
