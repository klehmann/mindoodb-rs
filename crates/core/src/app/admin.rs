//! Who is in the tenant, in which groups, and what they may do. Members can read all of it, only
//! administrators can change it, and others get it with the next `sync` on both sides.
use super::App;
use crate::access::{Content, Decision, ADMIN, AUTHOR, EVERYONE};
use crate::people::{Device, UserChange};
use crate::rights::Rule;
use crate::trust::{norm, HEAD};
use crate::{ids, names, Identity};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Map, Value};

#[derive(Clone, Debug, PartialEq)]
pub struct Person {
    pub name: String,
    /// The person at this device.
    pub is_me: bool,
    /// Those that name the person. A group can be in others.
    pub groups: Vec<String>,
    /// Empty of ones that may still work if the person was removed.
    pub devices: Vec<PersonDevice>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct PersonDevice {
    pub id: String,
    pub label: String,
    /// It gets nothing any more: an administrator removed it, or the person did.
    pub is_removed: bool,
    /// It shall delete the tenant when it connects next.
    pub shall_wipe: bool,
    pub is_this: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub name: String,
    pub members: Vec<String>,
}

macro_rules! operations {
    ($($(#[$doc:meta])* $name:ident = $text:literal,)*) => {
        /// What a rule is about.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Operation { $($(#[$doc])* $name),* }
        impl Operation {
            pub const ALL: &[Self] = &[$(Self::$name),*];
            /// As the TypeScript variant writes it.
            pub fn name(self) -> &'static str {
                match self { $(Self::$name => $text),* }
            }
        }
    };
}
operations! {
    Create = "doc_create",
    Change = "doc_change",
    Delete = "doc_delete",
    Undelete = "doc_undelete",
    /// Shortens what has to be read of a long history.
    Snapshot = "doc_snapshot",
    Read = "doc_read",
    /// Documents of others, where people otherwise only see their own.
    ReadOthers = "doc_read_all",
    /// Leaving a document for people in a database that one cannot read.
    Deposit = "doc_deposit",
    /// Language models, in apps that have some.
    UseAi = "llm_use",
    UseVoice = "llm_voice",
}
impl Operation {
    pub fn named(name: &str) -> Result<Self> {
        Self::ALL.iter().find(|o| o.name() == name).copied().with_context(|| format!("unknown operation \"{name}\""))
    }
}

/// Allows or forbids something to some people. Whatever forbids wins.
#[derive(Clone, Debug, PartialEq)]
pub struct AccessRule {
    /// Empty: a new one gets its own.
    pub id: String,
    pub operation: Operation,
    /// `*` for all. For reading and leaving documents also the start of a name with a `*`.
    pub database: String,
    pub allow: bool,
    pub people: Vec<String>,
    pub groups: Vec<String>,
    pub everyone: bool,
    pub admins: bool,
    /// Whoever created the document.
    pub author: bool,
    /// Only for documents that meet all of these conditions: a JSON array of `{"key", "op", "value"}`. The
    /// server cannot read documents, so the devices of the others check it.
    pub conditions: Option<String>,
    pub description: Option<String>,
    /// Only for `Deposit`: for how many people one document may be.
    pub max_recipients: Option<u32>,
    /// Only for `Deposit`: how the ids of the documents may start.
    pub id_prefixes: Option<Vec<String>>,
}

/// What people may do where no rule says otherwise.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Access {
    pub create: bool,
    pub change: bool,
    pub delete: bool,
    pub undelete: bool,
    pub read: bool,
    /// False: people only see the documents that they created.
    pub read_others: bool,
}
const DENY: [&str; 5] = ["denyDocCreate", "denyDocChange", "denyDocDelete", "denyDocUndelete", "denyDocRead"];
const SCOPE: &str = "docReadScope";
const OFF: &str = "disableAllAccessChecksAndPolicies";

fn device_id(signing_key: &str) -> String {
    crate::crypto::fingerprint(signing_key)
}
fn refs(all: &[String]) -> Vec<&str> {
    all.iter().map(String::as_str).collect()
}

impl App {
    fn admin_key(&self) -> Result<&Identity> {
        self.admin().context("only an administrator can do this")
    }
    /// The name of somebody, a group, or of all below a level, as in `*/Sales/Acme`.
    fn member(&self, name: &str) -> Result<String> {
        let name = name.trim();
        if name.starts_with('*') {
            return Ok(names::expand(name).trim_start_matches("cn=").into());
        }
        if !name.contains('/') && !self.tenant.group(name)?.is_empty() {
            return Ok(name.into());
        }
        super::full_name(name)
    }
    fn members(&self, all: &[&str]) -> Result<Vec<String>> {
        all.iter().map(|n| self.member(n)).collect()
    }
    /// The name under which the directory has somebody.
    fn known(&self, name: &str) -> Result<String> {
        let known = |n: &str| Ok::<_, anyhow::Error>(!self.tenant.grants(n)?.is_empty());
        if known(name)? {
            return Ok(name.into());
        }
        let full = super::full_name(name)?;
        ensure!(known(&full)?, "there is nobody with the name \"{name}\"");
        Ok(full)
    }

    // ---- people

    /// Everybody who was let in, also those who were removed.
    pub fn people(&self) -> Result<Vec<Person>> {
        let (me, groups) = (self.tenant.my_name()?, self.groups()?);
        let one = |name: String| {
            let hashes = self.tenant.name_hashes(&name);
            let is_in = |g: &&Group| g.members.iter().any(|m| hashes.contains(&self.tenant.name_hash(m)));
            Ok(Person {
                is_me: names::equal(&name, &me),
                groups: groups.iter().filter(is_in).map(|g| g.name.clone()).collect(),
                devices: self.devices_of(&name)?.into_iter().map(|(d, wipe)| self.row(&d, wipe)).collect(),
                name,
            })
        };
        self.tenant.usernames()?.into_iter().map(one).collect()
    }
    fn row(&self, d: &Device, shall_wipe: bool) -> PersonDevice {
        PersonDevice {
            id: device_id(&d.signing_public_key),
            label: d.label.clone().unwrap_or_default(),
            is_removed: d.revoked,
            shall_wipe,
            is_this: norm(&d.signing_public_key) == norm(&self.tenant.who.signing_public_pem),
        }
    }
    /// All of a person, also those the person added or took back, each with whether it shall be wiped.
    fn devices_of(&self, name: &str) -> Result<Vec<(Device, bool)>> {
        let profile = self.tenant.profile(name)?;
        let mut all = profile.active;
        let mut add = |more: Vec<Device>| {
            for d in more {
                if all.iter().all(|o| norm(&o.signing_public_key) != norm(&d.signing_public_key)) {
                    all.push(d);
                }
            }
        };
        add(self.tenant.certified_devices(name)?);
        add(profile.revoked);
        add(self.tenant.withdrawn_devices(name)?);
        let wipe: Vec<String> = profile.wipe.iter().map(|k| norm(k)).collect();
        Ok(all.into_iter().map(|d| (wipe.contains(&norm(&d.signing_public_key)), d)).map(|(w, d)| (d, w)).collect())
    }
    /// Takes a device away from a person, or all if `device` is None. They get nothing any more, and nothing new
    /// from them counts. What a device has it keeps, unless it shall `wipe` it: then it deletes the tenant when it
    /// connects next.
    pub fn remove_person(&self, name: &str, device: Option<&str>, wipe: bool) -> Result<()> {
        let (admin, name) = (self.admin_key()?, self.known(name)?);
        let found = self.chosen(&name, device)?;
        let this = norm(&self.tenant.who.signing_public_pem);
        ensure!(found.iter().all(|k| norm(k) != this), "this is the device you are working with");
        let mut marked = self.tenant.profile(&name)?.wipe;
        marked.extend(found.iter().filter(|_| wipe).cloned());
        self.tenant.update_user(admin, &name, &UserChange { revoke: &refs(&found), wipe: Some(&refs(&marked)), ..Default::default() })
    }
    /// Signing keys.
    fn chosen(&self, name: &str, device: Option<&str>) -> Result<Vec<String>> {
        let mut found: Vec<String> = self.devices_of(name)?.into_iter().map(|(d, _)| d.signing_public_key).collect();
        found.retain(|k| device.is_none_or(|d| d == device_id(k)));
        ensure!(!found.is_empty() || device.is_none(), "{name} has no such device");
        Ok(found)
    }
    /// Not to delete the tenant any more, as long as the device has not connected.
    pub fn cancel_wipe(&self, name: &str, device: Option<&str>) -> Result<()> {
        let (admin, name) = (self.admin_key()?, self.known(name)?);
        let found = self.chosen(&name, device)?;
        self.tenant.cancel_wipe(admin, &name, &refs(&found))
    }

    // ---- groups

    pub fn groups(&self) -> Result<Vec<Group>> {
        let one = |name: String| Ok(Group { members: self.tenant.group_members(&name)?, name });
        self.tenant.groups()?.into_iter().map(one).collect()
    }
    /// Makes the group if there is none. Members can be people, groups, or all below a level as in `*/Acme`.
    pub fn add_to_group(&self, group: &str, members: &[&str]) -> Result<()> {
        ensure!(!group.trim().is_empty() && !group.contains('/'), "\"{group}\" cannot be the name of a group");
        self.tenant.add_to_group(self.admin_key()?, group, &refs(&self.members(members)?))
    }
    pub fn remove_from_group(&self, group: &str, members: &[&str]) -> Result<()> {
        self.tenant.remove_from_group(self.admin_key()?, group, &refs(&self.members(members)?))
    }
    /// Rules that name it stay.
    pub fn delete_group(&self, group: &str) -> Result<()> {
        self.tenant.delete_group(self.admin_key()?, group)
    }

    // ---- rights

    /// None: there are no limits, everybody may do everything, and no rule counts. A new tenant begins like that.
    /// For a database with what the tenant says about all, where it has nothing of its own.
    pub fn access(&self, db: Option<&str>) -> Result<Option<Access>> {
        let rules = self.tenant.directory()?.rules_at(HEAD);
        // No database has an empty name.
        let db = db.unwrap_or_default();
        if rules.open(db).is_some() {
            return Ok(None);
        }
        let [create, change, delete, undelete, read] = DENY.map(|k| !rules.is(db, k, false));
        let own = rules.setting(db, SCOPE, |v| v.as_str().filter(|s| ["own", "all"].contains(s))) == Some("own");
        Ok(Some(Access { create, change, delete, undelete, read, read_others: !own }))
    }
    /// What people may do where no rule says otherwise. Without a database it is for all of them, and switches limits
    /// on: only then those of a database and rules count. None switches them off, or lets a database be like the others.
    pub fn set_access(&self, db: Option<&str>, access: Option<&Access>) -> Result<()> {
        let admin = self.admin_key()?;
        ensure!(db.is_none_or(|d| !d.is_empty() && !d.contains('*')), "limits are for one database or for all");
        let Some(a) = access else {
            return match db {
                Some(db) => self.tenant.clear_policy(admin, db, &[&DENY[..], &[SCOPE, OFF]].concat()),
                None if self.access(None)?.is_none() => Ok(()),
                None => self.tenant.set_policy(admin, None, &[(OFF, json!(true))]),
            };
        };
        let may = [a.create, a.change, a.delete, a.undelete, a.read];
        let mut fields: Vec<(&str, Value)> = DENY.into_iter().zip(may).map(|(k, may)| (k, json!(!may))).collect();
        fields.push((SCOPE, json!(if a.read_others { "all" } else { "own" })));
        fields.push((OFF, json!(false)));
        self.tenant.set_policy(admin, db, &fields)
    }
    pub fn rules(&self) -> Result<Vec<AccessRule>> {
        let one = |r: crate::rights::StoredRule| {
            let named: Vec<String> = crate::people::strings(&r.rule["users_hashes"]);
            let is = |pseudo: &str| named.iter().any(|n| n == pseudo);
            Ok(AccessRule {
                operation: Operation::named(&r.op)?,
                allow: r.rule["action"] == "allow",
                people: r.users.unwrap_or_default(),
                groups: r.groups.unwrap_or_default(),
                everyone: is(EVERYONE),
                admins: is(ADMIN),
                author: is(AUTHOR),
                conditions: r.rule["withfields"].as_array().filter(|a| !a.is_empty()).map(|a| json!(a).to_string()),
                description: r.rule["description"].as_str().map(String::from),
                max_recipients: r.rule["maxRecipients"].as_f64().map(|n| n as u32),
                id_prefixes: r.rule["docIdPrefixes"].is_array().then(|| crate::people::strings(&r.rule["docIdPrefixes"])),
                id: r.id,
                database: r.db,
            })
        };
        self.tenant.list_rules(None, None)?.into_iter().map(one).collect()
    }
    /// Adds a rule, or replaces the one with this id. Returns the id. Rules count as soon as the tenant has limits,
    /// see `set_access`: so they can be made in peace before.
    pub fn set_rule(&self, r: &AccessRule) -> Result<String> {
        let admin = self.admin_key()?;
        let id = if r.id.is_empty() { ids::object_id() } else { r.id.clone() };
        let people = self.members(&refs(&r.people))?;
        let conditions: Option<Value> =
            r.conditions.as_deref().map(serde_json::from_str).transpose().context("the conditions are not JSON")?;
        ensure!(conditions.as_ref().is_none_or(Value::is_array), "the conditions must be a list");
        let pseudo: Vec<&str> =
            [(EVERYONE, r.everyone), (ADMIN, r.admins), (AUTHOR, r.author)].into_iter().filter(|p| p.1).map(|p| p.0).collect();
        ensure!(!(people.is_empty() && r.groups.is_empty() && pseudo.is_empty()), "the rule is about nobody");
        let prefixes = r.id_prefixes.as_deref().map(refs);
        let rule = Rule {
            id: &id,
            op: r.operation.name(),
            db: &r.database,
            deny: !r.allow,
            users: &refs(&people),
            groups: &refs(&r.groups),
            pseudo: &pseudo,
            fields: conditions.as_ref(),
            description: r.description.as_deref(),
            max_recipients: r.max_recipients.map(i64::from),
            doc_id_prefixes: prefixes.as_deref(),
        };
        self.tenant.set_rule(admin, &rule)?;
        Ok(id)
    }
    pub fn delete_rule(&self, id: &str) -> Result<()> {
        self.tenant.delete_rule(self.admin_key()?, id)
    }
    /// Whether the person at this device may do it, without doing it. For `Create` with the `fields` of the
    /// document, for others with its `id`, and for `Change` with the fields that change. Without them
    /// it is about any document, and no rule with conditions applies.
    pub fn can(&self, what: Operation, db: &str, id: Option<&str>, fields: Option<&str>) -> Result<Decision> {
        let given: Option<Map<String, Value>> = fields.map(serde_json::from_str).transpose().context("the fields must be a JSON object")?;
        let doc = |id: &str| self.db(db)?.load(id, None);
        match (what, id) {
            (Operation::UseAi, _) => self.tenant.can_use_llm(),
            (Operation::UseVoice, _) => self.tenant.can_use_voice(),
            (Operation::ReadOthers, _) => {
                let who = self.tenant.who(&self.tenant.who.signing_public_pem, HEAD, false)?;
                Ok(self.tenant.directory()?.rules_at(HEAD).decide_read_all(db, &who))
            }
            (Operation::Create, _) if given.is_some() => {
                self.db(db)?.can_create(&crate::db::NewDoc { values: given.unwrap_or_default(), ..Default::default() })
            }
            (Operation::Change, Some(id)) => {
                let doc = doc(id)?;
                let mut after = doc.to_json()?;
                for (k, v) in given.unwrap_or_default() {
                    match (v.is_null(), after.as_object_mut()) {
                        (true, Some(all)) => _ = all.remove(&k),
                        (false, Some(all)) => _ = all.insert(k, v),
                        _ => {}
                    }
                }
                self.db(db)?.can_change(&doc, &after, None)
            }
            (Operation::Delete, Some(id)) => self.db(db)?.can_delete(&doc(id)?, None),
            (Operation::Undelete, Some(id)) => self.db(db)?.can_undelete(&doc(id)?, None),
            // Whether they are the author is only known with a document.
            _ => {
                let who = self.tenant.who(&self.tenant.who.signing_public_pem, HEAD, what == Operation::Create)?;
                let none = Content::Known { before: None, after: None };
                Ok(self.tenant.directory()?.rules_at(HEAD).decide(what.name(), db, &who, none))
            }
        }
    }
}
