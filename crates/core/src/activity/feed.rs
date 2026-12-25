//! Where the events are (reference: `MemoryActivityTable.ts`).
use super::rules::{Fields, Role};
use crate::store::Cursor;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::{Mutex, MutexGuard};

/// What one person did to one thing without a longer break, or one business event.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEvent {
    /// The feed, `|` and its first entry, with `#` and the rule for a business event.
    pub id: String,
    pub feed_key: String,
    pub subject_doc_id: String,
    /// The rule for the subject.
    pub kind: String,
    pub verb: String,
    /// Public signing key.
    pub actor_key: String,
    /// When a server received the first and the last entry. Until then by the author's clock.
    pub first_time: i64,
    pub last_time: i64,
    /// Servers have received all of it.
    pub trusted: bool,
    /// So many entries no server has received yet.
    pub untrusted: usize,
    pub entry_count: usize,
    pub docs: Vec<EventDoc>,
    /// Of the subject, as they were then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Fields>,
    #[serde(default, skip_serializing_if = "super::rules::is_false")]
    pub highlight: bool,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventDoc {
    pub doc_id: String,
    /// The entries the event built upon, and the last ones of it. `Db::get_at_heads` opens
    /// the document as it was then. None before if the event created it.
    pub before: Vec<String>,
    pub after: Vec<String>,
    pub entry_count: usize,
    /// Of a part, see `PartRule::fields`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Fields>,
}
impl ActivityEvent {
    pub fn cursor(&self) -> ActivityCursor {
        ActivityCursor { last_time: self.last_time, id: self.id.clone() }
    }
    pub(super) fn is_business(&self) -> bool {
        self.id.contains('#')
    }
}

/// The last event of a page.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityCursor {
    pub last_time: i64,
    pub id: String,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ActivityQuery {
    /// None: all there are.
    pub feed_keys: Option<Vec<String>>,
    pub subject_doc_id: Option<String>,
    pub actor_keys: Option<Vec<String>>,
    pub exclude_actor_keys: Vec<String>,
    pub verbs: Option<Vec<String>>,
    /// Only what went on until then or later.
    pub since: Option<i64>,
    pub after: Option<ActivityCursor>,
    /// At most 500, and 50 if none is given.
    pub limit: Option<usize>,
}
impl ActivityQuery {
    fn has(&self, e: &ActivityEvent) -> bool {
        let one_of = |all: &Option<Vec<String>>, x: &String| all.as_ref().is_none_or(|a| a.contains(x));
        self.subject_doc_id.as_ref().is_none_or(|s| *s == e.subject_doc_id)
            && one_of(&self.actor_keys, &e.actor_key)
            && !self.exclude_actor_keys.contains(&e.actor_key)
            && one_of(&self.verbs, &e.verb)
            && self.since.is_none_or(|t| e.last_time >= t)
            && self.after.as_ref().is_none_or(|a| newest_first((e.last_time, &e.id), (a.last_time, &a.id)) == Ordering::Greater)
    }
}
fn newest_first(a: (i64, &String), b: (i64, &String)) -> Ordering {
    b.cmp(&a)
}
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityPage {
    /// The last one first.
    pub events: Vec<ActivityEvent>,
    pub next_cursor: Option<ActivityCursor>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Known {
    pub event: String,
    pub trusted: bool,
}
/// All about one database. As JSON it can be kept somewhere.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Feed {
    pub(super) cursor: Option<Cursor>,
    pub(super) epoch: Option<String>,
    pub(super) rules: String,
    /// Nothing older comes in.
    pub(super) since: i64,
    /// Entries were left out for want of these keys.
    pub(super) no_keys: BTreeSet<String>,
    pub(super) events: BTreeMap<String, ActivityEvent>,
    pub(super) entries: BTreeMap<String, Known>,
    pub(super) roles: BTreeMap<String, Option<Role>>,
    /// The last that was known of each subject.
    pub(super) subjects: BTreeMap<String, Fields>,
}
impl Feed {
    fn prune(&mut self, before: i64) -> usize {
        let gone: HashSet<String> = self.events.values().filter(|e| e.last_time < before).map(|e| e.id.clone()).collect();
        self.since = self.since.max(before);
        self.drop_events(&gone);
        gone.len()
    }
    fn drop_events(&mut self, gone: &HashSet<String>) {
        if !gone.is_empty() {
            self.events.retain(|id, _| !gone.contains(id));
            self.entries.retain(|_, e| !gone.contains(&e.event));
        }
    }
    /// The document was deleted for good.
    pub(super) fn forget(&mut self, doc_id: &str) {
        self.roles.remove(doc_id);
        self.subjects.remove(doc_id);
        let mut gone = HashSet::new();
        for e in self.events.values_mut() {
            e.docs.retain(|d| d.doc_id != doc_id);
            if e.subject_doc_id == doc_id || e.docs.is_empty() {
                gone.insert(e.id.clone());
            }
        }
        self.drop_events(&gone);
    }
}

/// The feeds of any number of databases, also of several tenants.
#[derive(Debug, Default)]
pub struct Activities(Mutex<BTreeMap<String, Feed>>);
impl Activities {
    pub(super) fn feeds(&self) -> MutexGuard<'_, BTreeMap<String, Feed>> {
        self.0.lock().unwrap()
    }
    pub fn keys(&self) -> Vec<String> {
        self.feeds().keys().cloned().collect()
    }
    /// The events of all these feeds together.
    pub fn query(&self, q: &ActivityQuery) -> ActivityPage {
        let limit = q.limit.unwrap_or(50).clamp(1, 500);
        let feeds = self.feeds();
        let wanted = feeds.iter().filter(|(key, _)| q.feed_keys.as_ref().is_none_or(|k| k.contains(key)));
        let mut found: Vec<&ActivityEvent> = wanted.flat_map(|(_, f)| f.events.values()).filter(|e| q.has(e)).collect();
        found.sort_by(|a, b| newest_first((a.last_time, &a.id), (b.last_time, &b.id)));
        let more = found.len() > limit;
        found.truncate(limit);
        let next_cursor = found.last().filter(|_| more).map(|e| e.cursor());
        ActivityPage { events: found.into_iter().cloned().collect(), next_cursor }
    }
    /// Removes older events, and nothing so old comes in again. Returns how many.
    pub fn prune(&self, key: &str, before: i64) -> usize {
        self.feeds().get_mut(key).map_or(0, |f| f.prune(before))
    }
    /// The next update builds it again.
    pub fn clear(&self, key: &str) {
        self.feeds().remove(key);
    }
    pub fn export(&self, key: &str) -> Option<Feed> {
        self.feeds().get(key).cloned()
    }
    pub fn import(&self, key: &str, feed: Feed) {
        self.feeds().insert(key.into(), feed);
    }
}
