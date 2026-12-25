//! What a device may do in an open tenant: the rules of `access` applied to the
//! person the directory knows behind a signing key.
//!
//! These are the questions a server asks. It cannot read names or documents, so
//! it matches people by their hashes and leaves rules about fields to clients.
use crate::access::{is_rule_type, Content, Decision, Rules, Who, ADMIN, AUTHOR, EVERYONE};
use crate::keys::PUBLIC_INFOS_KEY;
use crate::people::{devices, strings, with_wildcards, WIPE};
use crate::trust::{escape, norm, DIRECTORY_DB, HEAD};
use crate::{now_ms, validate, Entry, Identity, Tenant};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::collections::HashSet;

/// Personal keys of the members, written by themselves.
pub const USER_DIRECTORY_DB: &str = "userdirectory";
pub const JOIN_REQUESTS_DB: &str = "joinrequests";
/// Databases of one person or team. Each has its own rules for who may deposit
/// or read, which are not supported yet.
const PERSONAL: [&str; 10] = ["mmail_", "mmailout_", "mbusy_", "mcal_", "mcon_", "mshare_", "mshelf_", "majob_", "tmail_", "tcal_"];

/// A rule to write. It names people, groups or pseudo names such as `$author`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Rule<'a> {
    pub id: &'a str,
    /// What it is about: `doc_create`, `doc_read` and so on.
    pub op: &'a str,
    /// Empty: all databases.
    pub db: &'a str,
    pub deny: bool,
    pub users: &'a [&'a str],
    pub groups: &'a [&'a str],
    pub pseudo: &'a [&'a str],
    /// Conditions on fields of the document (`withfields`).
    pub fields: Option<&'a Value>,
}

impl Tenant {
    /// Changes the tenant's access policy, or that of one database. The first
    /// policy switches access control on.
    pub fn set_policy(&self, admin: &Identity, db: Option<&str>, fields: &[(&str, Value)]) -> Result<()> {
        for (_, ids) in fields.iter().filter(|(k, _)| *k == "allowedDbIds") {
            strings(ids).iter().try_for_each(|id| validate::database_id(id))?;
        }
        if let Some((_, since)) = fields.iter().find(|(k, _)| *k == "requireMetadataSignatureSince") {
            ensure!(since.as_f64().is_some_and(|t| t >= 0.0), "requireMetadataSignatureSince must be a time in milliseconds");
        }
        if let Some((_, since)) = fields.iter().find(|(k, _)| *k == "requireUserKeyGenerationSignatureSince") {
            ensure!(since.as_f64().is_some_and(|t| t >= 0.0), "requireUserKeyGenerationSignatureSince must be a time in milliseconds");
        }
        let id = db.map_or("acl_defaultpolicy".into(), |db| format!("acl_dbpolicy_{}", escape(db)));
        self.write_kind(admin, &id, "defaultpolicy", fields)
    }
    /// Replaces the rule with the same id.
    pub fn set_rule(&self, admin: &Identity, r: &Rule) -> Result<()> {
        ensure!(is_rule_type(r.op), "rule has unknown type \"{}\"", r.op);
        ensure!(!r.id.is_empty(), "rule requires a non-empty id");
        let by_field = r.op.starts_with("doc_") && !["doc_read", "doc_read_all", "doc_deposit"].contains(&r.op);
        ensure!(r.fields.is_none() || by_field, "{} rules are database-level and cannot use `withfields`", r.op);
        let names = r.users.iter().chain(r.groups);
        let hashes: Vec<String> = names.map(|n| self.name_hash(n)).chain(r.pseudo.iter().map(|p| p.to_string())).collect();
        ensure!(!hashes.is_empty(), "rule requires a non-empty `users_hashes` array");
        let fields = [
            ("ruleId", json!(r.id)),
            ("dbid", json!(if r.db.is_empty() { "*" } else { r.db })),
            ("action", json!(if r.deny { "deny" } else { "allow" })),
            ("users_hashes", json!(hashes)),
            ("users_encrypted", json!(self.seal(&json!({ "usernames": r.users, "groups": r.groups }).to_string())?)),
            ("withfields", r.fields.cloned().unwrap_or(json!([]))),
        ];
        self.write_kind(admin, &format!("acl_rule_{}", escape(r.id)), r.op, &fields)
    }
    /// Asks every server and device to erase documents with their whole history.
    pub fn request_purge(&self, admin: &Identity, request: &str, db: &str, docs: &[&str]) -> Result<()> {
        ensure!(!request.is_empty() && !docs.is_empty(), "a purge request needs an id and documents");
        validate::database_id(db)?;
        let fields = [
            ("requestId", json!(request)),
            ("dbId", json!(db)),
            ("docIds", json!(docs)),
            ("preparedByPublicKey", json!(self.user().user_signing_public_key)),
            ("requestedAt", json!(now_ms())),
        ];
        self.write_kind(admin, &format!("acl_dochistorypurge_{}", escape(request)), "dochistorypurge", &fields)
    }
    fn write_kind(&self, admin: &Identity, id: &str, kind: &str, fields: &[(&str, Value)]) -> Result<()> {
        let mut all = vec![("form", json!("accesscontrol")), ("type", json!(kind))];
        all.extend(fields.iter().cloned());
        self.write_acl(admin, id, &all, &[])
    }
    pub(crate) fn write_acl(&self, admin: &Identity, id: &str, fields: &[(&str, Value)], remove: &[&str]) -> Result<()> {
        let db = self.open_db(DIRECTORY_DB)?;
        match db.find(id)? {
            Some(mut doc) => {
                let has: Vec<&str> = remove.iter().filter(|k| matches!(doc.get(**k), Ok(Some(_)))).copied().collect();
                db.edit_as(admin, &mut doc, fields, &has)
            }
            None => db.create_as(admin, Some(id), PUBLIC_INFOS_KEY, fields).map(|_| ()),
        }
    }

    /// The person behind a key as rules see them at `at`.
    pub fn who(&self, pem: &str, at: i64, is_author: bool) -> Result<Who> {
        let d = self.directory()?;
        let mut who = self.person(pem, at)?;
        // Groups can be members of groups.
        let groups = d.records.iter().filter(|(_, v)| v["form"] == "group" && v["type"] == "group");
        let groups: Vec<(&str, Vec<String>)> =
            groups.filter_map(|(_, v)| Some((v["groupName"].as_str()?, strings(&v["members_hashes"])))).collect();
        while let Some((name, _)) =
            groups.iter().find(|(name, members)| !who.groups.iter().any(|g| g == name) && members.iter().any(|m| who.hashes.contains(m)))
        {
            who.groups.push(name.to_string());
            who.hashes.extend(self.name_hashes(name));
        }
        who.hashes.insert(EVERYONE.into());
        who.hashes.extend(d.is_admin_at(pem, at).then(|| ADMIN.to_string()));
        who.hashes.extend(is_author.then(|| AUTHOR.to_string()));
        Ok(who)
    }
    /// Without groups. Empty for an administrator, who is no person of the
    /// tenant, and for a device without a grant.
    fn person(&self, pem: &str, at: i64) -> Result<Who> {
        let (d, key) = (self.directory()?, norm(pem));
        let mut who = Who::default();
        if d.is_admin_at(pem, at) || !d.is_granted_at(pem, at) {
            return Ok(who);
        }
        let holds = |v: &Value| v["type"] == "grantaccess" && devices(v).iter().any(|d| !d.revoked && norm(&d.signing_public_key) == key);
        let certified =
            |v: &Value| d.is_certified_at(pem, at) && v["type"] == "grantaccess" && v["username_hash"].as_str() == d.user_hash_at(pem, at);
        let mut grants = d.records.iter().rev();
        let Some((_, grant)) = grants.clone().find(|(_, v)| holds(v)).or_else(|| grants.find(|(_, v)| certified(v))) else {
            return Ok(who);
        };
        who.hashes.extend(strings(&grant["identity_hashes"]));
        who.hashes.extend(grant["username_hash"].as_str().map(String::from));
        let details = grant["user_details_encrypted"].as_str().and_then(|s| self.unseal(s));
        if let Some(name) = details.and_then(|d| Some(serde_json::from_str::<Value>(&d).ok()?["username"].as_str()?.to_string())) {
            who.usernames = with_wildcards(&name);
            who.hashes.extend(who.usernames.iter().flat_map(|v| self.name_hashes(v)));
            who.username = name;
        }
        Ok(who)
    }

    /// Whether an entry that arrives now may be stored. `created` is the author of
    /// the document's first entry with the time it counts from.
    pub fn may_write(&self, rules: &Rules, entry: &Entry, db: &str, created: Option<(&str, i64)>) -> Result<Decision> {
        let (op, key) = (entry.meta.entry_type.as_str(), entry.meta.created_by_public_key.as_str());
        let d = self.directory()?;
        let is_author = op == "doc_create" || created.is_some_and(|c| d.is_same_person(c, (key, HEAD)));
        Ok(rules.decide(op, db, &self.who(key, HEAD, is_author)?, Content::Unknown))
    }

    /// Why the rules keep a trusted device out of a database.
    pub fn denies_db(&self, pem: &str, db: &str) -> Result<Option<String>> {
        let d = self.directory()?;
        if db == DIRECTORY_DB || db == USER_DIRECTORY_DB || d.is_admin_at(pem, HEAD) {
            return Ok(None);
        }
        let rules = d.rules_at(HEAD);
        if !rules.is_listed(db) {
            return Ok(Some(format!("Database \"{db}\" is not in the tenant's allowed database list")));
        }
        let read = rules.decide("doc_read", db, &self.who(pem, HEAD, false)?, Content::Unknown);
        Ok((!read.allowed).then(|| format!("Access denied to database \"{db}\": the user does not have read access ({})", read.reason)))
    }

    /// Why a server does not serve a database to a trusted device. More than
    /// `denies_db`: what this server cannot check yet, it refuses.
    pub fn refuses_db(&self, pem: &str, db: &str) -> Result<Option<String>> {
        let d = self.directory()?;
        if db == DIRECTORY_DB || db == USER_DIRECTORY_DB || d.is_admin_at(pem, HEAD) {
            return Ok(None);
        }
        let no = |why: &str| Ok(Some(format!("Access denied to database \"{db}\": {why}")));
        if db == JOIN_REQUESTS_DB {
            return no("joinrequests: tenant admins only");
        }
        let rules = d.rules_at(HEAD);
        let more = rules.default.as_ref().map(|d| strings(&d["personalDatabasePrefixes"])).unwrap_or_default();
        if PERSONAL.into_iter().chain(more.iter().map(String::as_str)).any(|p| db.len() > p.len() && db.starts_with(p)) {
            return no("this server does not support personal databases yet");
        }
        if let Some(why) = self.denies_db(pem, db)? {
            return Ok(Some(why));
        }
        if !rules.decide_read_all(db, &self.who(pem, HEAD, false)?).allowed {
            return no("this server cannot limit reading to a user's own documents yet");
        }
        Ok(None)
    }

    /// Document keys that were taken away from the user: a server neither sends
    /// them entries under these keys nor takes any.
    pub fn revoked_keys(&self, pem: &str) -> Result<HashSet<String>> {
        let (d, who) = (self.directory()?, self.person(pem, HEAD)?);
        let is_his = |(_, v): &(&String, &Value)| strings(&v["pullfrom_users_hashes"]).iter().any(|h| who.hashes.contains(h));
        let keys = d.acl_docs("keydistribution").filter(is_his).filter_map(|(_, v)| v["keyId"].as_str());
        Ok(keys.filter(|k| *k != PUBLIC_INFOS_KEY).map(String::from).collect())
    }

    /// What an administrator asked to erase: request, database and documents.
    pub fn purge_requests(&self) -> Result<Vec<(String, String, Vec<String>)>> {
        let d = self.directory()?;
        let read = |(id, v): (&String, &Value)| Some((id.clone(), v["dbId"].as_str()?.to_string(), strings(&v["docIds"])));
        Ok(d.acl_docs("dochistorypurge").filter_map(read).collect())
    }

    /// The directory document that asks a device to erase the tenant.
    pub fn wipe_doc(&self, pem: &str) -> Result<Option<String>> {
        let key = norm(pem);
        let asks = |v: &Value| strings(&v[WIPE]).iter().any(|k| norm(k) == key);
        Ok(self.directory()?.records.iter().find(|(_, v)| asks(v)).map(|(id, _)| id.clone()))
    }
}
