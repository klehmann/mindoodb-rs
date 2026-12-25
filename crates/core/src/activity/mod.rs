//! Who did what to which document, as people see it (reference: `src/core/activity`,
//! `docs/activity-feed.md`). Made from the entries of a database without reading them; only
//! what the documents are comes from the summary, by the rules of an app. Nothing here is
//! synced, everything can be built again.
mod feed;
mod rules;
use crate::db::Db;
use crate::store::{Cursor, Page};
#[cfg(not(target_family = "wasm"))]
use crate::summary::{delete_file, file, replace_file};
use crate::{clock, EntryMeta};
use anyhow::Result;
pub use feed::*;
use rules::{pick, Fields, Role};
pub use rules::{ActivityRules, FieldEvent, Match, PartRule, SubjectRule, When};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

/// Where a feed gets its entries and what is known of the documents.
pub trait ActivitySource {
    /// Entries behind a place, in the order they arrived here.
    fn scan(&self, after: Option<&Cursor>, limit: usize) -> Result<Page>;
    /// Another one means that the places are others, too.
    fn epoch(&self) -> Result<Option<String>> {
        Ok(None)
    }
    fn has_key(&self, key_id: &str) -> Result<bool>;
    /// Called once before each update.
    fn prepare(&self) -> Result<()> {
        Ok(())
    }
    /// The fields of these documents now, without those that are not known.
    fn fields(&self, ids: &[String]) -> Result<HashMap<String, serde_json::Map<String, serde_json::Value>>>;
    /// The same before the first entry of the feed.
    fn fields_before(&self, _ids: &[String]) -> Result<HashMap<String, serde_json::Map<String, serde_json::Value>>> {
        Ok(HashMap::new())
    }
}

/// A database and its summary. Of a draft only what the draft changed.
pub struct DbSource<'a>(pub Db<'a>);
fn read(db: &Db, ids: &[String]) -> Result<HashMap<String, Fields>> {
    let summary = db.summary()?;
    let one = |id: &String| Ok(summary.get(id)?.map(|e| (id.clone(), e.fields)));
    ids.iter().filter_map(|id| one(id).transpose()).collect()
}
impl ActivitySource for DbSource<'_> {
    fn scan(&self, after: Option<&Cursor>, limit: usize) -> Result<Page> {
        self.0.store().own_scan(after, limit)
    }
    fn epoch(&self) -> Result<Option<String>> {
        Ok(Some(self.0.store().epoch.clone()))
    }
    fn has_key(&self, key_id: &str) -> Result<bool> {
        Ok(self.0.ring([key_id])?.has(key_id))
    }
    fn prepare(&self) -> Result<()> {
        self.0.summary()?.update().map(|_| ())
    }
    fn fields(&self, ids: &[String]) -> Result<HashMap<String, Fields>> {
        read(&self.0, ids)
    }
    fn fields_before(&self, ids: &[String]) -> Result<HashMap<String, Fields>> {
        match self.0.draft {
            None => Ok(HashMap::new()),
            Some(_) => {
                let live = self.0.tenant.open_db(&self.0.id)?;
                live.summary()?.update()?;
                read(&live, ids)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ActivityUpdate {
    /// Entries read.
    pub scanned: usize,
    /// Those that became part of an event.
    pub added: usize,
    /// Events that are new or have changed.
    pub events: usize,
}

const MINUTE: i64 = 60_000;

/// Keeps one feed up to date.
pub struct ActivityIndex<'a> {
    pub key: String,
    pub source: Box<dyn ActivitySource + 'a>,
    pub rules: ActivityRules,
    pub table: Arc<Activities>,
    /// After a longer break a new event begins.
    pub session_gap_ms: i64,
    /// What is older when the feed is new is left out.
    pub initial_window_ms: i64,
    pub page_size: usize,
}
impl<'a> ActivityIndex<'a> {
    pub fn new(key: &str, source: impl ActivitySource + 'a, rules: ActivityRules, table: &Arc<Activities>) -> Self {
        Self {
            key: key.into(),
            source: Box::new(source),
            rules,
            table: table.clone(),
            session_gap_ms: 15 * MINUTE,
            initial_window_ms: 30 * crate::value::DAY,
            page_size: 500,
        }
    }
    pub fn query(&self, q: &ActivityQuery) -> ActivityPage {
        self.table.query(&ActivityQuery { feed_keys: Some(vec![self.key.clone()]), ..q.clone() })
    }
    pub fn prune(&self, before: i64) -> usize {
        self.table.prune(&self.key, before)
    }
    /// Takes in what is new in the source. If it fails, the next one goes on from there.
    pub fn update(&self) -> Result<ActivityUpdate> {
        let mut result = ActivityUpdate::default();
        self.source.prepare()?;
        let epoch = self.source.epoch()?;
        let rules = self.rules.fingerprint();
        let mut keys: HashMap<String, bool> = HashMap::new();
        let mut is_first = true;
        loop {
            let mut feeds = self.table.feeds();
            let new =
                || Feed { since: clock::now() - self.initial_window_ms, rules: rules.clone(), epoch: epoch.clone(), ..Default::default() };
            let feed = feeds.entry(self.key.clone()).or_insert_with(new);
            if std::mem::take(&mut is_first) {
                let mut again = epoch.is_some() && feed.epoch.is_some() && feed.epoch != epoch;
                for k in &feed.no_keys {
                    again |= self.source.has_key(k)?;
                }
                if again {
                    // Entries that are in it already are known by their ids.
                    (feed.cursor, feed.no_keys) = (None, BTreeSet::new());
                }
                feed.epoch.clone_from(&epoch);
                if feed.rules != rules {
                    feed.roles.clear();
                    feed.rules.clone_from(&rules);
                }
            }
            let page = self.source.scan(feed.cursor.as_ref(), self.page_size.max(1))?;
            result.scanned += page.entries.len();
            self.take_in(feed, &page.entries, &mut keys, &mut result)?;
            let more = page.more && page.next.is_some();
            feed.cursor = page.next.or(feed.cursor.take());
            if !more {
                return Ok(result);
            }
        }
    }

    /// Asks the source for everything first, so that nothing is done by halves.
    fn take_in(&self, feed: &mut Feed, metas: &[EntryMeta], keys: &mut HashMap<String, bool>, result: &mut ActivityUpdate) -> Result<()> {
        let mut no_keys = BTreeSet::new();
        let (mut fresh, mut witnessed): (Vec<&EntryMeta>, Vec<&EntryMeta>) = (vec![], vec![]);
        for m in metas.iter().filter(|m| base_verb(m).is_some() && !is_technical(&m.doc_id) && time(m) >= feed.since) {
            let key = &m.decryption_key_id;
            let readable = match keys.get(key) {
                Some(r) => *r,
                None => *keys.entry(key.clone()).or_insert(self.source.has_key(key)?),
            };
            match feed.entries.get(&m.id) {
                _ if !readable => _ = no_keys.insert(key.clone()),
                None => fresh.push(m),
                Some(known) if m.received_at.is_some() && !known.trusted => witnessed.push(m),
                Some(_) => {}
            }
        }

        // What the documents are.
        let read = |ids: &[String]| self.source.fields(ids);
        let docs: BTreeSet<&String> = fresh.iter().map(|m| &m.doc_id).collect();
        let unknown: Vec<String> = docs.iter().filter(|id| !feed.roles.contains_key(**id)).map(|id| id.to_string()).collect();
        let new_roles = if unknown.is_empty() { HashMap::new() } else { self.rules.roles(&unknown, &read)? };
        let role = |id: &String| feed.roles.get(id).or_else(|| new_roles.get(id)).and_then(Option::as_ref);
        let subjects: BTreeSet<String> = docs.iter().filter_map(|id| Some(role(id)?.subject.clone())).collect();
        let subjects: Vec<String> = subjects.into_iter().collect();
        // As they are now. Those that were deleted are missing.
        let mut now: HashMap<String, (usize, Fields)> = HashMap::new();
        if !subjects.is_empty() {
            for (id, fields) in read(&subjects)? {
                if let Some(rule) = self.rules.subject(&id, &fields) {
                    now.insert(id, (rule, pick(&fields, &self.rules.subjects[rule].fields)));
                }
            }
        }
        let unseen: Vec<String> = subjects.iter().filter(|id| !feed.subjects.contains_key(*id)).cloned().collect();
        let mut before = if unseen.is_empty() { HashMap::new() } else { self.source.fields_before(&unseen)? };
        before.extend(subjects.iter().filter_map(|id| Some((id.clone(), feed.subjects.get(id)?.clone()))));
        let names = |id: &String| Some(&self.rules.parts[role(id).filter(|r| r.subject != *id)?.part?].fields).filter(|f| !f.is_empty());
        let parts: Vec<String> = docs.iter().filter(|id| names(id).is_some()).map(|id| id.to_string()).collect();
        let mut part_fields = if parts.is_empty() { HashMap::new() } else { read(&parts)? };
        for (id, fields) in &mut part_fields {
            *fields = pick(fields, names(id).map_or(&[], |n| n));
        }

        // From here on nothing can fail.
        let mut touched: HashSet<String> = HashSet::new();
        feed.roles.extend(new_roles);
        feed.no_keys.extend(no_keys);
        for m in witnessed {
            let known = feed.entries.get_mut(&m.id).expect("known");
            known.trusted = true;
            if let Some(e) = feed.events.get_mut(&known.event) {
                e.untrusted = e.untrusted.saturating_sub(1);
                e.trusted = e.untrusted == 0;
                touched.insert(e.id.clone());
            }
        }
        let oldest = fresh.iter().map(|m| time(m)).min().unwrap_or(0) - self.session_gap_ms;
        let is_near = |e: &&ActivityEvent| e.last_time >= oldest && subjects.binary_search(&e.subject_doc_id).is_ok();
        let mut near: Vec<String> = feed.events.values().filter(is_near).map(|e| e.id.clone()).collect();
        for m in &fresh {
            let Some(role) = feed.roles.get(&m.doc_id).cloned().flatten() else { continue };
            let verb = role.verb.as_deref().filter(|_| role.subject != m.doc_id).or(base_verb(m)).unwrap_or("edit");
            if self.rules.subjects[role.rule].report.as_ref().is_some_and(|r| !r.iter().any(|v| v == verb)) {
                continue;
            }
            let t = time(m);
            let fits = |e: &&ActivityEvent| {
                e.subject_doc_id == role.subject
                    && e.actor_key == m.created_by_public_key
                    && !e.is_business()
                    && (e.verb == verb || (e.verb == "create" && verb == "edit"))
                    && t <= e.last_time + self.session_gap_ms
                    && t >= e.first_time - self.session_gap_ms
            };
            let open = near.iter().filter_map(|id| feed.events.get(id)).filter(fits).max_by_key(|e| e.last_time);
            let id = open.map_or_else(|| format!("{}|{}", self.key, m.id), |e| e.id.clone());
            if !feed.events.contains_key(&id) {
                feed.events.insert(id.clone(), self.event(&id, m, role.rule, &role, verb));
                near.push(id.clone());
            }
            let e = feed.events.get_mut(&id).expect("just made");
            add(e, m, |dep| feed.entries.get(dep).is_some_and(|k| k.event == id));
            if let Some(f) = now.get(&role.subject).map(|(_, f)| f).or_else(|| before.get(&role.subject)) {
                e.fields = Some(f.clone());
            }
            feed.entries.insert(m.id.clone(), Known { event: id.clone(), trusted: m.received_at.is_some() });
            touched.insert(id);
            result.added += 1;
        }
        for id in &touched {
            for d in feed.events.get_mut(id).into_iter().flat_map(|e| &mut e.docs) {
                // One that was deleted meanwhile keeps what the event had.
                if let Some(f) = part_fields.get(&d.doc_id) {
                    d.fields = Some(f.clone());
                }
            }
        }

        for (id, (rule, fields)) in now {
            let last = fresh.iter().rev().find(|m| feed.roles.get(&m.doc_id).and_then(Option::as_ref).is_some_and(|r| r.subject == id));
            if let Some((before, m)) = before.get(&id).zip(last) {
                for r in self.rules.subjects[rule].events.iter().filter(|r| r.when.is(before, &fields)) {
                    let event_id = format!("{}|{}#{}", self.key, m.id, r.id);
                    let role = Role { subject: id.clone(), rule, verb: None, part: None };
                    let mut e = self.event(&event_id, m, rule, &role, &r.id);
                    add(&mut e, m, |_| false);
                    (e.fields, e.highlight) = (Some(fields.clone()), r.highlight);
                    touched.insert(event_id.clone());
                    feed.events.insert(event_id, e);
                }
            }
            feed.subjects.insert(id, fields);
        }
        result.events += touched.len();
        Ok(())
    }
    fn event(&self, id: &str, m: &EntryMeta, rule: usize, role: &Role, verb: &str) -> ActivityEvent {
        ActivityEvent {
            id: id.into(),
            feed_key: self.key.clone(),
            subject_doc_id: role.subject.clone(),
            kind: self.rules.subjects[rule].id.clone(),
            verb: verb.into(),
            actor_key: m.created_by_public_key.clone(),
            first_time: time(m),
            last_time: time(m),
            trusted: true,
            ..Default::default()
        }
    }
}

/// None for entries that change nothing.
fn base_verb(m: &EntryMeta) -> Option<&'static str> {
    Some(match m.entry_type.as_str() {
        "doc_create" => "create",
        "doc_change" => "edit",
        "doc_delete" => "delete",
        "doc_undelete" => "restore",
        _ => return None,
    })
}
/// Setup, keys and rules.
fn is_technical(id: &str) -> bool {
    id == crate::draft::SETUP_DOC || id.starts_with('$') || id.starts_with("acl_")
}
fn time(m: &EntryMeta) -> i64 {
    m.received_at.unwrap_or(m.created_at)
}
/// `is_own` says whether an earlier entry belongs to the event.
fn add(e: &mut ActivityEvent, m: &EntryMeta, is_own: impl Fn(&String) -> bool) {
    e.first_time = e.first_time.min(time(m));
    e.last_time = e.last_time.max(time(m));
    e.entry_count += 1;
    if m.received_at.is_none() {
        e.untrusted += 1;
        e.trusted = false;
    }
    let i = e.docs.iter().position(|d| d.doc_id == m.doc_id).unwrap_or_else(|| {
        e.docs.push(EventDoc { doc_id: m.doc_id.clone(), ..Default::default() });
        e.docs.len() - 1
    });
    let d = &mut e.docs[i];
    d.entry_count += 1;
    for dep in &m.dependency_ids {
        if !is_own(dep) && !d.before.contains(dep) {
            d.before.push(dep.clone());
        }
    }
    d.after.retain(|id| !m.dependency_ids.contains(id));
    d.after.push(m.id.clone());
}

pub(crate) const FILE: &str = "activity.cache";
impl<'a> Db<'a> {
    /// The feed of this database, for the rules of an app. The summary has to have the
    /// fields of the rules. `Tenant::activities` holds those of all databases.
    pub fn activity(&self, rules: ActivityRules) -> Result<ActivityIndex<'a>> {
        let key = self.activity_key();
        #[cfg(not(target_family = "wasm"))]
        if let Some(path) = file(self, FILE).filter(|_| self.until.is_none() && !self.tenant.activities.feeds().contains_key(&key)) {
            // One that cannot be read is built again.
            let open = || -> Result<Feed> {
                Ok(serde_json::from_slice(&self.tenant.open_cache(&std::fs::read(path)?, &format!("{}/activity", self.id))?)?)
            };
            if let Ok(feed) = open() {
                self.tenant.activities.import(&key, feed);
            }
        }
        Ok(ActivityIndex::new(&key, DbSource(self.clone()), rules, &self.tenant.activities))
    }
    /// The tenant and the database.
    fn activity_key(&self) -> String {
        let key = format!("{}/{}", self.tenant.id(), self.id);
        match &self.draft {
            Some(d) => format!("{key}/draft/{d}"),
            None if self.ephemeral => format!("{key}/ephemeral"),
            None => key,
        }
    }
    #[cfg(not(target_family = "wasm"))]
    fn save_activity(&self) -> Result<()> {
        let feed = self.tenant.activities.export(&self.activity_key());
        if let Some((feed, path)) = feed.zip(file(self, FILE)) {
            replace_file(&path, &self.tenant.seal_cache(&serde_json::to_vec(&feed)?, &format!("{}/activity", self.id))?)?;
        }
        Ok(())
    }
    /// The document was deleted for good.
    pub(crate) fn forget_activity(&self, doc_id: &str) -> Result<()> {
        let is_open = self.tenant.activities.feeds().get_mut(&self.activity_key()).map(|f| f.forget(doc_id)).is_some();
        #[cfg(not(target_family = "wasm"))]
        if let Some(path) = file(self, FILE).filter(|p| p.exists()) {
            return if is_open { self.save_activity() } else { delete_file(&path) };
        }
        let _ = is_open;
        Ok(())
    }
}
impl crate::Tenant {
    /// What `Db::activity` knows, for lists over several databases.
    pub fn activities(&self) -> &Arc<Activities> {
        &self.activities
    }
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn save_activities(&self) -> Result<()> {
        let prefix = format!("{}/", self.id());
        for id in self.activities.keys().iter().filter_map(|k| k.strip_prefix(&prefix)).filter(|id| !id.contains('/')) {
            self.open_db(id)?.save_activity()?;
        }
        Ok(())
    }
}
