//! What a device may do in an open tenant: the rules of `access` applied to the
//! person the directory knows behind a signing key.
//!
//! These are the questions a server asks. It cannot read names or documents, so
//! it matches people by their hashes and leaves rules about fields to clients.
use crate::access::{group_name, Content, Decision, Rules, Who, ADMIN, AUTHOR, EVERYONE};
use crate::crypto::sha256_hex;
use crate::keys::PUBLIC_INFOS_KEY;
use crate::people::{devices, strings, with_wildcards, WIPE};
use crate::trust::{escape, norm, DIRECTORY_DB, HEAD, WITNESS};
use crate::{now_ms, policy, validate, Entry, Identity, Tenant};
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
    pub description: Option<&'a str>,
    /// Only for `doc_deposit`: how many people a deposited document may be for.
    pub max_recipients: Option<i64>,
    /// Only for `doc_deposit`: how the ids of such documents must start.
    pub doc_id_prefixes: Option<&'a [&'a str]>,
}

/// A rule as it is stored, with the names it is about if this user can read them.
#[derive(Clone, Debug)]
pub struct StoredRule {
    pub id: String,
    pub op: String,
    pub db: String,
    pub rule: Value,
    pub users: Option<Vec<String>>,
    pub groups: Option<Vec<String>>,
}

fn rule_doc(id: &str) -> String {
    format!("acl_rule_{}", escape(id))
}
fn witness_doc(public_key: &str) -> String {
    format!("{WITNESS}{}", sha256_hex(public_key.as_bytes()))
}

impl Tenant {
    /// Changes the tenant's access policy, or that of one database. The first
    /// policy switches access control on.
    pub fn set_policy(&self, admin: &Identity, db: Option<&str>, fields: &[(&str, Value)]) -> Result<()> {
        let all: serde_json::Map<String, Value> = fields.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        policy::check_policy(&all.into(), db.is_some())?;
        let id = db.map_or("acl_defaultpolicy".into(), |db| format!("acl_dbpolicy_{}", escape(db)));
        self.write_kind(admin, &id, "defaultpolicy", fields, &[])
    }
    /// Replaces the rule with the same id.
    pub fn set_rule(&self, admin: &Identity, r: &Rule) -> Result<()> {
        ensure!(!r.id.is_empty(), "rule requires a non-empty id");
        let groups = r.groups.iter().map(|g| self.name_hash(&group_name(g)));
        let mut hashes: Vec<String> = r.users.iter().map(|n| self.name_hash(n)).chain(groups).collect();
        hashes.extend(r.pseudo.iter().map(|p| p.to_string()));
        let mut seen = HashSet::new();
        hashes.retain(|h| seen.insert(h.clone()));
        let named = !r.users.is_empty() || !r.groups.is_empty();
        let sealed = if named { self.seal(&json!({ "usernames": r.users, "groups": r.groups }).to_string())? } else { String::new() };
        let mut fields = vec![
            ("ruleId", json!(r.id)),
            ("dbid", json!(if r.db.is_empty() { "*" } else { r.db })),
            ("action", json!(if r.deny { "deny" } else { "allow" })),
            ("users_hashes", json!(hashes)),
            ("users_encrypted", json!(sealed)),
            ("withfields", r.fields.cloned().unwrap_or(json!([]))),
        ];
        let some = [
            ("description", r.description.map(|d| json!(d))),
            ("maxRecipients", r.max_recipients.map(|n| json!(n))),
            ("docIdPrefixes", r.doc_id_prefixes.map(|p| json!(p))),
        ];
        let gone: Vec<&str> = some.iter().filter(|(_, v)| v.is_none()).map(|(k, _)| *k).collect();
        fields.extend(some.into_iter().filter_map(|(k, v)| Some((k, v?))));
        let mut all: serde_json::Map<String, Value> = fields.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
        all.insert("type".into(), json!(r.op));
        policy::check_rule(&all.into())?;
        self.write_kind(admin, &rule_doc(r.id), r.op, &fields, &gone)
    }
    pub fn delete_rule(&self, admin: &Identity, id: &str) -> Result<()> {
        self.delete_acl(admin, &rule_doc(id))
    }
    /// Rules in force, those for all databases too when asked for one.
    pub fn list_rules(&self, op: Option<&str>, db: Option<&str>) -> Result<Vec<StoredRule>> {
        let read = |rule: Value| {
            let text = |k: &str| rule[k].as_str().map(String::from);
            let named = text("users_encrypted").and_then(|s| serde_json::from_str::<Value>(&self.unseal(&s)?).ok());
            let names = |k: &str| named.as_ref().map(|n| strings(&n[k]));
            let (users, groups) = (names("usernames"), names("groups"));
            Some(StoredRule { id: text("ruleId")?, op: text("type")?, db: text("dbid").unwrap_or("*".into()), users, groups, rule })
        };
        let all = self.directory()?.rules_at(HEAD).rules.into_iter().filter_map(read);
        Ok(all.filter(|r| op.is_none_or(|op| r.op == op) && db.is_none_or(|db| r.db == db || r.db == "*")).collect())
    }

    /// Servers whose receipts count. Only the first administrator decides that.
    pub fn trust_witness(&self, admin: &Identity, public_key: &str, url: Option<&str>) -> Result<()> {
        let mut fields = vec![("witnessPublicKey", json!(public_key))];
        fields.extend(url.map(|u| ("serverUrl", json!(u))));
        self.root_only(admin, "add trusted witnesses")?;
        self.write_kind(admin, &witness_doc(public_key), "trustedwitness", &fields, &[])
    }
    pub fn distrust_witness(&self, admin: &Identity, public_key: &str) -> Result<()> {
        self.root_only(admin, "remove trusted witnesses")?;
        self.delete_acl(admin, &witness_doc(public_key))
    }
    fn root_only(&self, admin: &Identity, what: &str) -> Result<()> {
        ensure!(norm(&admin.signing_public_pem) == norm(self.root_admin()), "Only the root admin key may {what}");
        Ok(())
    }

    /// What the current user could do right now. `doc` is what a document looks like
    /// before and after; without it no condition on fields can be met.
    pub fn can_do(&self, op: &str, db: &str, doc: Option<&Value>) -> Result<Decision> {
        let who = self.who(&self.user().user_signing_public_key, HEAD, true)?;
        Ok(self.directory()?.rules_at(HEAD).decide(op, db, &who, Content::Known { before: doc, after: doc }))
    }
    /// Whether the rules of an earlier time allowed something to a person.
    pub fn was_allowed_at(&self, op: &str, username: &str, db: &str, at: i64, doc: Option<&Value>) -> Result<Decision> {
        let mut who = Who { username: username.into(), usernames: with_wildcards(username), ..Default::default() };
        who.hashes.extend(who.usernames.iter().flat_map(|v| self.name_hashes(v)));
        self.add_groups(&mut who)?;
        who.hashes.insert(EVERYONE.into());
        // Rules no server has stamped yet count from now on.
        let at = if at >= now_ms() { HEAD } else { at };
        who.hashes.extend((op == "doc_create").then(|| AUTHOR.to_string()));
        Ok(self.directory()?.rules_at(at).decide(op, db, &who, Content::Known { before: doc, after: doc }))
    }

    /// Which language models may get data of the tenant. None: no limits.
    pub fn llm_policy(&self) -> Result<Option<Value>> {
        Ok(self.directory()?.rules_at(HEAD).default.and_then(|p| policy::read_llm(&p["llm"])))
    }
    /// The gateway for calls. Addresses that are not allowed are left out.
    pub fn media_policy(&self) -> Result<Option<Value>> {
        let Some(mut m) = self.directory()?.rules_at(HEAD).default.and_then(|p| policy::read_media(&p["media"])) else { return Ok(None) };
        if !m["gatewayUrl"].as_str().is_some_and(policy::is_media_gateway) {
            return Ok(None);
        }
        if let Some(urls) = m["mediaUrls"].as_array_mut() {
            urls.retain(|u| u.as_str().is_some_and(policy::is_media_server));
        }
        let empty = m["mediaUrls"].as_array().is_none_or(Vec::is_empty);
        m.as_object_mut().filter(|_| empty).map(|m| m.remove("mediaUrls"));
        Ok(Some(m))
    }
    /// The gateway for event and booking websites.
    pub fn events_policy(&self) -> Result<Option<Value>> {
        let Some(mut e) = self.directory()?.rules_at(HEAD).default.and_then(|p| policy::read_events(&p["events"])) else { return Ok(None) };
        if let Some(e) = e.as_object_mut() {
            e.retain(|_, u| u.as_str().is_some_and(policy::is_event_gateway));
        }
        Ok(Some(e).filter(|e| e["gatewayUrl"].is_string()))
    }
    /// Whether the assistant may work with the tenant's data for the current user.
    pub fn can_use_llm(&self) -> Result<Decision> {
        self.assistant(Rules::decide_llm_use)
    }
    pub fn can_use_voice(&self) -> Result<Decision> {
        self.assistant(Rules::decide_llm_voice)
    }
    fn assistant(&self, decide: impl Fn(&Rules, &Who) -> Decision) -> Result<Decision> {
        let (d, me) = (self.directory()?, &self.user().user_signing_public_key);
        if d.is_admin_at(me, HEAD) {
            return Ok(Decision { allowed: true, reason: "tenant admin".into(), rule: None, by_fields: false });
        }
        Ok(decide(&d.rules_at(HEAD), &self.who(me, HEAD, false)?))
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
        self.write_kind(admin, &format!("acl_dochistorypurge_{}", escape(request)), "dochistorypurge", &fields, &[])
    }
    pub(crate) fn delete_acl(&self, admin: &Identity, id: &str) -> Result<()> {
        let db = self.open_db(DIRECTORY_DB)?;
        db.find(id)?.map_or(Ok(()), |d| db.delete_as(admin, &d.id))
    }
    pub(crate) fn write_kind(&self, admin: &Identity, id: &str, kind: &str, fields: &[(&str, Value)], gone: &[&str]) -> Result<()> {
        let mut all = vec![("form", json!("accesscontrol")), ("type", json!(kind))];
        all.extend(fields.iter().cloned());
        self.write_acl(admin, id, &all, gone)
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
        self.add_groups(&mut who)?;
        who.hashes.insert(EVERYONE.into());
        who.hashes.extend(d.is_admin_at(pem, at).then(|| ADMIN.to_string()));
        who.hashes.extend(is_author.then(|| AUTHOR.to_string()));
        Ok(who)
    }
    /// The groups of the person whose hashes are known already.
    pub(crate) fn add_groups(&self, who: &mut Who) -> Result<()> {
        let d = self.directory()?;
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
        Ok(())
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
