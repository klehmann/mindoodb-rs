//! Makes a new server and others trust each other (reference: `add-to-network.ts`). The
//! same administrator must be known to all of them.
use crate::{arguments, identity};
use anyhow::{ensure, Context, Result};
use mindoodb_core::server_admin::{AdminRefused, ServerAdmin};
use mindoodb_core::Identity;
use serde_json::{json, Value};

pub const USAGE: &str = "usage: mdb add-to-network --new-server <url> --servers <url,url> --identity <file> [--password-file <file>]
The password also comes from MINDOODB_SYSTEM_ADMIN_PASSWORD, or the program asks for it.";

#[derive(Debug, PartialEq)]
pub struct Plan {
    pub new: String,
    pub servers: Vec<String>,
    pub identity: String,
    pub password_file: Option<String>,
}
impl Plan {
    pub fn read(args: &[String]) -> Result<Self> {
        let (mut known, free) = arguments(args, &["new-server", "servers", "identity", "password-file"])?;
        let url = |u: &str| u.trim().trim_end_matches('/').to_string();
        ensure!(free.is_empty(), USAGE);
        Ok(Self {
            new: url(&known.remove("new-server").context(USAGE)?),
            servers: known.remove("servers").context(USAGE)?.split(',').map(url).filter(|u| !u.is_empty()).collect(),
            identity: known.remove("identity").context(USAGE)?,
            password_file: known.remove("password-file"),
        })
    }
}

pub fn run(args: &[String], ask: &mut dyn FnMut(&str) -> Result<String>) -> Result<String> {
    let plan = Plan::read(args)?;
    let id = identity::load(&plan.identity)?;
    let from_env = std::env::var("MINDOODB_SYSTEM_ADMIN_PASSWORD").ok().filter(|p| !p.is_empty());
    let password = match (from_env, &plan.password_file) {
        (Some(p), _) => p,
        (None, Some(f)) => std::fs::read_to_string(f).with_context(|| format!("cannot read {f}"))?.trim_end_matches(['\r', '\n']).into(),
        (None, None) => ask("System admin password: ")?,
    };
    connect(&plan, &id.unlock(&password)?)
}
/// Goes on with the others when one fails.
pub fn connect(plan: &Plan, who: &Identity) -> Result<String> {
    let new = ServerAdmin::new(&plan.new, who);
    let about_new = new.info()?;
    let mut failed = vec![];
    for url in &plan.servers {
        let there = ServerAdmin::new(url, who);
        let done = there.info().and_then(|about| {
            introduce(&there, &about_new, &plan.new)?;
            introduce(&new, &about, url)
        });
        match done {
            Ok(()) => println!("{url}: trust established"),
            Err(e) => failed.push(format!("{url}: {e:#}")),
        }
    }
    ensure!(failed.is_empty(), "{} of {} servers failed:\n{}", failed.len(), plan.servers.len(), failed.join("\n"));
    Ok(format!("{} is now part of the network", about_new["name"].as_str().unwrap_or(&plan.new)))
}
/// With its address: a server without one is never called. Its role is what its own
/// configuration says.
fn introduce(to: &ServerAdmin, about: &Value, url: &str) -> Result<()> {
    let name = about["name"].as_str().context("the server does not say its name")?;
    let mut peer = json!({ "name": name, "url": url });
    for field in ["signingPublicKey", "encryptionPublicKey"] {
        peer[field] = json!(about[field].as_str().filter(|k| !k.is_empty()).with_context(|| format!("{url} has no {field}"))?);
    }
    if let Some(role) = about["clusterRole"].as_str().filter(|r| ["peer", "hub", "spoke"].contains(r)) {
        peer["role"] = json!(role);
    }
    match to.trust_server(&peer) {
        // From before, possibly without the address.
        Err(e) if e.downcast_ref::<AdminRefused>().is_some_and(|r| r.status == 409) => to.update_peer(name, &peer).map(|_| ()),
        r => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ts: add-to-network › parses --identity, --new-server, --servers, --password-file
    // ts: add-to-network › strips trailing slashes from server URLs
    #[test]
    fn options() {
        let read = |a: &[&str]| Plan::read(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        let new = [
            "--new-server",
            "http://localhost:3003//",
            "--servers",
            "http://localhost:1661, http://localhost:3001///",
            "--identity",
            "./id.json",
        ];
        let plan = read(&[&new[..], &["--password-file", "/run/secrets/pass"]].concat()).unwrap();
        assert_eq!((plan.new.as_str(), plan.identity.as_str()), ("http://localhost:3003", "./id.json"));
        assert_eq!(plan.servers, ["http://localhost:1661", "http://localhost:3001"]);
        assert_eq!(plan.password_file.as_deref(), Some("/run/secrets/pass"));
        assert_eq!(read(&new).unwrap().password_file, None);
        assert_eq!(read(&new[..4]).unwrap_err().to_string(), USAGE);
        assert!(read(&["--nonsense", "x"]).unwrap_err().to_string().contains("--nonsense"));
        assert!(read(&["--identity"]).is_err());
    }
}
