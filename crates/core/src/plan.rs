//! Which snapshot to load for a document and which entries to replay on top, from
//! metadata alone (reference: `MaterializationPlanner.ts`).
use crate::EntryMeta;
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Debug, Default, PartialEq)]
pub struct Plan {
    pub doc_id: String,
    pub snapshot: Option<String>,
    /// Dependencies first; ties in id order.
    pub apply: Vec<String>,
}

type ById<'a> = HashMap<&'a str, &'a EntryMeta>;

fn roots(snapshot: &EntryMeta) -> Vec<&str> {
    let heads: Vec<&str> =
        snapshot.extra.get("snapshotHeadEntryIds").and_then(|v| v.as_array()).into_iter().flatten().filter_map(|v| v.as_str()).collect();
    if heads.is_empty() {
        snapshot.dependency_ids.iter().map(String::as_str).collect()
    } else {
        heads
    }
}

fn covered<'a>(snapshot: &'a EntryMeta, replay: &ById<'a>, snapshots: &ById<'a>) -> HashSet<&'a str> {
    let mut out = HashSet::new();
    let mut seen = HashSet::from([snapshot.id.as_str()]);
    let mut stack = roots(snapshot);
    while let Some(id) = stack.pop() {
        if let Some(e) = replay.get(id) {
            if out.insert(id) {
                stack.extend(e.dependency_ids.iter().map(String::as_str));
            }
        } else if let Some(s) = snapshots.get(id) {
            // A change written on top of a loaded snapshot names that snapshot.
            if seen.insert(id) {
                stack.extend(roots(s));
            }
        }
    }
    out
}

/// All entries that the document's heads build on.
fn reachable<'a>(replay: &ById<'a>) -> HashSet<&'a str> {
    let referenced: HashSet<&str> = replay.values().flat_map(|e| &e.dependency_ids).map(String::as_str).collect();
    let mut stack: Vec<&str> = replay.keys().filter(|id| !referenced.contains(*id)).copied().collect();
    let mut out = HashSet::new();
    while let Some(id) = stack.pop() {
        if let Some(e) = replay.get(id) {
            if out.insert(id) {
                stack.extend(e.dependency_ids.iter().map(String::as_str));
            }
        }
    }
    out
}

fn ancestors<'a>(id: &'a str, replay: &ById<'a>) -> HashSet<&'a str> {
    let mut out = HashSet::new();
    let mut stack = vec![id];
    while let Some(id) = stack.pop() {
        if let Some(e) = replay.get(id) {
            if out.insert(id) {
                stack.extend(e.dependency_ids.iter().map(String::as_str));
            }
        }
    }
    out
}

/// Whether the last word of a document's entries is a deletion. A delete or
/// undelete that another one builds on is out; of concurrent ones the newest
/// counts. Plain changes never bring a document back.
pub(crate) fn is_deleted<'a>(entries: impl Iterator<Item = &'a EntryMeta> + Clone) -> bool {
    let mut last: Vec<&EntryMeta> = entries.clone().filter(|e| matches!(e.entry_type.as_str(), "doc_delete" | "doc_undelete")).collect();
    if last.len() > 1 {
        let replay: ById = entries.map(|e| (e.id.as_str(), e)).collect();
        let superseded: HashSet<&str> =
            last.iter().flat_map(|e| ancestors(&e.id, &replay).into_iter().filter(|id| *id != e.id).collect::<Vec<_>>()).collect();
        last.retain(|e| !superseded.contains(e.id.as_str()));
    }
    last.iter().max_by_key(|e| (e.created_at, &e.id)).is_some_and(|e| e.entry_type == "doc_delete")
}

fn dependencies_first(ids: &HashSet<&str>, replay: &ById) -> Vec<String> {
    let mut open: HashMap<&str, usize> = HashMap::new();
    let mut dependents: HashMap<&str, Vec<&str>> = HashMap::new();
    for id in ids {
        let deps = replay[id].dependency_ids.iter().map(String::as_str).filter(|d| ids.contains(d));
        open.insert(id, deps.clone().count());
        for d in deps {
            dependents.entry(d).or_default().push(id);
        }
    }
    let mut ready: BTreeSet<&str> = open.iter().filter(|(_, n)| **n == 0).map(|(id, _)| *id).collect();
    let mut out = Vec::with_capacity(ids.len());
    while let Some(id) = ready.pop_first() {
        out.push(id.to_string());
        for d in dependents.get(id).into_iter().flatten() {
            let n = open.get_mut(d).expect("dependent is in the set");
            *n -= 1;
            if *n == 0 {
                ready.insert(d);
            }
        }
    }
    if out.len() != ids.len() {
        // Only damaged metadata has a cycle; still return every entry.
        out = ids.iter().map(|s| s.to_string()).collect();
        out.sort();
    }
    out
}

pub fn plan(doc_id: &str, entries: &[EntryMeta]) -> Plan {
    let by_id = |keep: fn(&EntryMeta) -> bool| entries.iter().filter(|e| keep(e)).map(|e| (e.id.as_str(), e)).collect::<ById>();
    let replay = by_id(EntryMeta::is_replay);
    let snapshots = by_id(|e| e.entry_type == "doc_snapshot");
    let needed = reachable(&replay);
    let mut best: Option<(&EntryMeta, HashSet<&str>, usize)> = None;
    for s in entries.iter().filter(|e| e.entry_type == "doc_snapshot") {
        let c = covered(s, &replay, &snapshots);
        let n = needed.iter().filter(|id| c.contains(*id)).count();
        if best.as_ref().is_none_or(|(b, _, m)| (n, s.created_at) > (*m, b.created_at)) {
            best = Some((s, c, n));
        }
    }
    let open = match &best {
        Some((_, c, _)) => needed.iter().filter(|id| !c.contains(*id)).copied().collect(),
        None => needed,
    };
    Plan { doc_id: doc_id.into(), snapshot: best.map(|(s, ..)| s.id.clone()), apply: dependencies_first(&open, &replay) }
}
