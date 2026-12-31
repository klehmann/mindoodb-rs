//! What a new server needs in its data directory: an identity and, if wanted, somebody who may
//! administer it (reference: `node/server/serverinit.ts`).
use crate::arguments;
use anyhow::{bail, ensure, Context, Result};
use mindoodb_core::names;
use mindoodb_core::user::PrivateUserId;
use serde_json::{json, Value};
use std::io::Write;
use std::path::Path;

pub const USAGE: &str = "usage: mdb init --name <server1/acme> --data-dir <directory> [--force] [--skip-admin]
The password of the identity comes from MINDOODB_SERVER_PASSWORD_FILE or MINDOODB_SERVER_PASSWORD, or is asked for.";
pub const NAME: &str = "must name a common name and an organization, e.g. \"server1/acme\" or \"cn=server1/o=acme\"";

fn line(question: &str) -> Result<String> {
    print!("{question}");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(answer.trim().to_string())
}

pub fn run(args: &[String], secret: &mut dyn FnMut(&str) -> Result<String>) -> Result<String> {
    let password = match std::env::var("MINDOODB_SERVER_PASSWORD_FILE").ok().filter(|f| !f.trim().is_empty()) {
        Some(f) => Some(std::fs::read_to_string(f.trim()).with_context(|| format!("cannot read {f}"))?.trim().to_string()),
        None => std::env::var("MINDOODB_SERVER_PASSWORD").ok(),
    };
    init(args, password.filter(|p| !p.is_empty()), &mut line, secret)
}

type Ask<'a> = &'a mut dyn FnMut(&str) -> Result<String>;

fn init(args: &[String], password: Option<String>, ask: Ask, secret: Ask) -> Result<String> {
    let flag = |f: &str| args.iter().any(|a| a == f);
    let (force, skip) = (flag("--force"), flag("--skip-admin"));
    let rest: Vec<_> = args.iter().filter(|a| *a != "--force" && *a != "--skip-admin").cloned().collect();
    let (known, free) = arguments(&rest, &["name", "data-dir"])?;
    ensure!(free.is_empty(), USAGE);
    let typed = known.get("name").context(USAGE)?;
    let name = names::setup(typed).with_context(|| format!("--name {NAME} (got \"{typed}\")"))?;
    let dir = Path::new(known.get("data-dir").context(USAGE)?);
    let (identity, config) = (dir.join("server.identity.json"), dir.join("config.json"));
    ensure!(force || !identity.exists(), "{} exists already. --force replaces it", identity.display());
    let password = match password {
        Some(p) => p,
        None => secret("Password for the identity of the server: ")?,
    };
    ensure!(!password.is_empty(), "a password is required");
    std::fs::create_dir_all(dir)?;

    let id = PrivateUserId::create(&name, &password)?;
    write(&identity, &json!(id))?;
    let trusted = dir.join("trusted-servers.json");
    if !trusted.exists() {
        write(&trusted, &json!([]))?;
    }
    let public = id.to_public();
    let mut out = format!(
        "Identity of the server {name}: {}\nPublic keys, for other servers:\n{}\n{}",
        identity.display(),
        public.user_signing_public_key,
        public.user_encryption_public_key
    );
    let rules = |user: &str, key: &str| {
        json!({ "capabilities": { "ALL:/system/*": [{ "username": user, "publicsignkey": key }] },
            "iroh": { "enabled": false, "secretKeyPath": "iroh-secret.key" } })
    };
    if skip || !ask("Create a system admin now? (y/N) ")?.eq_ignore_ascii_case("y") {
        if !config.exists() {
            write(&config, &rules("<INSERT_USERNAME>", "<INSERT_SIGNING_PUBLIC_KEY>"))?;
            out += &format!("\nNobody may administer it yet, see {}", config.display());
        }
        return Ok(out);
    }
    let admin = loop {
        let typed = ask("Name of the system admin (e.g. sysadmin/acme): ")?;
        ensure!(!typed.is_empty(), "a name is required");
        match names::setup(&typed) {
            Some(n) => break n,
            None => println!("The name {NAME}."),
        }
    };
    let password = secret("Password for the key of the system admin: ")?;
    ensure!(!password.is_empty(), "a password is required");
    ensure!(secret("Confirm the password: ")? == password, "the passwords do not match");
    let id = PrivateUserId::create(&admin, &password)?;
    let safe: String = admin.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() || "_=-".contains(c) { c } else { '-' }).collect();
    let safe = safe.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    let file = dir.join(format!("system-admin-{safe}.identity.json"));
    if file.exists() && !force {
        bail!("{} exists already", file.display());
    }
    write(&file, &json!(id))?;
    write(&config, &rules(&admin, &id.user_signing_key_pair.public_key))?;
    Ok(out + &format!("\nSystem admin {admin}: {}\nThis file belongs on the admin's own computer, not here.", file.display()))
}

pub fn write(path: &Path, v: &Value) -> Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options.open(path).and_then(|mut f| f.write_all((serde_json::to_string_pretty(v)? + "\n").as_bytes()));
    written.with_context(|| format!("cannot write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_server() {
        let dir = std::env::temp_dir().join(format!("mdbrs-init-{}", std::process::id()));
        let at = dir.to_str().unwrap();
        let call = |args: &[&str], answers: &[&str], secrets: &[&str]| {
            let args: Vec<_> = args.iter().chain(&["--data-dir", at]).map(|s| s.to_string()).collect();
            let (mut a, mut s) = (answers.iter(), secrets.iter());
            let mut next = |_: &str| Ok(a.next().unwrap().to_string());
            let mut secret = |_: &str| Ok(s.next().unwrap().to_string());
            init(&args, Some("server-pass".into()), &mut next, &mut secret)
        };
        let json = |name: &str| -> Value { serde_json::from_slice(&std::fs::read(dir.join(name)).unwrap()).unwrap() };
        assert!(call(&["--name", "server1"], &[], &[]).unwrap_err().to_string().contains("organization"));
        assert!(!dir.exists());

        call(&["--name", "server1/acme", "--skip-admin"], &[], &[]).unwrap();
        let id: PrivateUserId = serde_json::from_value(json("server.identity.json")).unwrap();
        assert!(id.username == "cn=server1/o=acme" && id.unlock("server-pass").is_ok());
        assert_eq!(json("config.json")["capabilities"]["ALL:/system/*"][0]["username"], json!("<INSERT_USERNAME>"));
        assert_eq!(json("trusted-servers.json"), json!([]));

        assert!(call(&["--name", "server1/acme"], &[], &[]).unwrap_err().to_string().contains("exists already"));
        assert_eq!(json("server.identity.json")["username"], json!(id.username));
        let again = ["--name", "server2/acme", "--force"];
        assert!(call(&again, &["y", "sysadmin/acme"], &["a", "b"]).is_err());
        call(&again, &["y", "sysadmin", "Sys Admin/acme"], &["a", "a"]).unwrap();
        let admin: PrivateUserId = serde_json::from_value(json("system-admin-cn=sys-admin-o=acme.identity.json")).unwrap();
        assert!(admin.unlock("a").is_ok());
        let rule = &json("config.json")["capabilities"]["ALL:/system/*"][0];
        assert_eq!(rule, &json!({ "username": "cn=Sys Admin/o=acme", "publicsignkey": admin.user_signing_key_pair.public_key }));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
