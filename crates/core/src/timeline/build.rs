//! From the entries of a document to the versions of a few of its fields.
use super::config::Resolved;
use super::{Run, Version};
use crate::attribution::Attribution;
use crate::db::Db;
use crate::doc::Document;
use crate::edit::Seg;
use crate::graph::place;
use crate::query::canonical;
use crate::summary::{self, SummaryConfig};
use crate::time::TimeBasis;
use crate::{plan, EntryMeta};
use anyhow::Result;
use serde_json::Value;
use std::collections::BTreeSet;

pub(super) type Values = Vec<Option<Value>>;

/// With the author and the agent.
type Made = (Version, String, Option<Attribution>);
pub(super) struct Built {
    pub key_id: String,
    pub versions: Vec<Made>,
    pub runs: Vec<(Run, String)>,
}
pub(super) enum Outcome {
    Built(Built),
    /// There is nothing yet.
    Nothing,
    /// A key is missing.
    Unreadable,
}

pub(super) fn values(doc: &Document, fields: &[String]) -> Result<Values> {
    let only = SummaryConfig {
        auto_include: false,
        include: fields.to_vec(),
        include_attachments: false,
        include_recipients: false,
        ..Default::default()
    };
    let mut found = summary::of_doc(doc, &only)?;
    Ok(fields.iter().map(|f| found.remove(f)).collect())
}
fn time(m: &EntryMeta, basis: TimeBasis) -> i64 {
    match basis {
        TimeBasis::Author => m.created_at,
        TimeBasis::Trusted => m.received_at.unwrap_or(m.created_at),
    }
}

/// Changes that make one version, from `first` to `last`.
struct Group<'m> {
    start: i64,
    time: i64,
    author: &'m str,
    exists: bool,
    first: usize,
    last: usize,
    /// The document was deleted or came back.
    ends: bool,
}

pub(super) fn build(db: &Db, id: &str, c: &Resolved) -> Result<Outcome> {
    let mut metas = db.valid_metas(id)?;
    let keys = db.ring_for(&metas)?;
    if !db.can_read(&keys, &metas) {
        return Ok(Outcome::Unreadable);
    }
    metas.retain(|m| m.is_replay() && (c.basis == TimeBasis::Author || !m.is_provisional()));
    metas.sort_by(|a, b| (time(a, c.basis), a.created_at, &a.id).cmp(&(time(b, c.basis), b.created_at, &b.id)));
    let ids: Vec<String> = metas.iter().map(|m| m.id.clone()).collect();
    let mut changes = std::collections::HashMap::new();
    {
        let store = db.store();
        for e in store.get(&ids)? {
            if store.is_genuine(&e) {
                changes.insert(e.meta.id.clone(), keys.decrypt(&e.meta.decryption_key_id, &e.data)?);
            }
        }
    }
    metas.retain(|m| changes.contains_key(&m.id));
    let Some(create) = metas.iter().find(|m| m.entry_type == "doc_create") else { return Ok(Outcome::Nothing) };
    let changes: Vec<Vec<u8>> = metas.iter().filter_map(|m| changes.remove(&m.id)).collect();
    let agents: Vec<Option<Attribution>> = changes.iter().map(|d| Attribution::of(d)).collect();
    let mut groups = groups(&metas, c);
    if c.agent_runs {
        groups = by_run(groups, &agents);
    }

    let mut doc = Document::empty(id, &create.decryption_key_id, create.created_at);
    let mut versions: Vec<Made> = vec![];
    let mut runs: Vec<(Run, String)> = vec![];
    let (mut open, mut open_key) = (false, String::new());
    for g in groups {
        for i in g.first..=g.last {
            let before = agents[i].is_some().then(|| doc.am.get_heads());
            doc.step(&metas[i], &changes[i])?;
            if let Some((a, before)) = agents[i].as_ref().zip(before) {
                let after = doc.am.get_heads();
                let field = |p: &automerge::Patch| match place(p).0.into_iter().next()? {
                    Seg::Key(k) => Some(k),
                    Seg::Index(_) => None,
                };
                let touched: BTreeSet<String> = doc.am.diff(&before, &after).iter().filter_map(field).collect();
                note(&mut runs, a, &metas[i], time(&metas[i], c.basis), touched);
            }
        }
        if let Some((v, ..)) = versions.last_mut().filter(|_| open) {
            v.to = Some(g.time);
        }
        if !g.exists {
            open = false;
            continue;
        }
        let values = values(&doc, &c.fields)?;
        let key: String = values.iter().map(|v| v.as_ref().map_or("-".into(), canonical) + "\n").collect();
        let merged = g.start < g.time;
        if open && key == open_key && !merged {
            versions.last_mut().expect("the open one").0.to = None;
            continue;
        }
        let agent = agents[g.first..=g.last].iter().rev().flatten().next().cloned();
        let version = Version { from: g.time, to: None, values, author: 0, run_from: merged.then_some(g.start), agent: None };
        versions.push((version, g.author.into(), agent));
        (open, open_key) = (true, key);
    }
    Ok(Outcome::Built(Built { key_id: create.decryption_key_id.clone(), versions, runs }))
}

fn groups<'m>(metas: &'m [EntryMeta], c: &Resolved) -> Vec<Group<'m>> {
    let mut groups: Vec<Group> = vec![];
    let mut created = false;
    for (i, m) in metas.iter().enumerate() {
        let (at, ends) = (time(m, c.basis), matches!(m.entry_type.as_str(), "doc_delete" | "doc_undelete"));
        created |= m.entry_type == "doc_create";
        let author = m.created_by_public_key.as_str();
        let soon = |g: &Group| c.coalesce > 0 && !ends && !g.ends && g.author == author && at - g.time <= c.coalesce;
        match groups.last_mut().filter(|g| g.time == at || soon(g)) {
            Some(g) => (g.time, g.last, g.exists, g.ends) = (at, i, created, g.ends || ends),
            None => groups.push(Group { start: at, time: at, author, exists: created, first: i, last: i, ends }),
        }
    }
    if let Some(from) = groups.iter().position(|g| g.ends) {
        for g in &mut groups[from..] {
            g.exists = g.exists && !plan::is_deleted(plan::grounded(metas[..=g.last].to_vec()).iter());
        }
    }
    groups
}
/// One after the other by the same run of an agent becomes one.
fn by_run<'m>(groups: Vec<Group<'m>>, agents: &[Option<Attribution>]) -> Vec<Group<'m>> {
    let run_of = |g: &Group| -> Option<String> {
        let mut ids = agents[g.first..=g.last].iter().map(|a| a.as_ref()?.run_id.clone());
        let first = ids.next().flatten().filter(|_| !g.ends)?;
        ids.all(|id| id.as_ref() == Some(&first)).then_some(first)
    };
    let mut out: Vec<Group> = vec![];
    let mut last_run = None;
    for g in groups {
        let run = run_of(&g);
        match out.last_mut().filter(|l| run.is_some() && run == last_run && l.author == g.author && !l.ends) {
            Some(l) => (l.time, l.last, l.exists) = (g.time, g.last, g.exists),
            None => {
                out.push(g);
                last_run = run;
            }
        }
    }
    out
}
/// A change without a run is a run of its own.
fn note(runs: &mut Vec<(Run, String)>, a: &Attribution, m: &EntryMeta, at: i64, touched: BTreeSet<String>) {
    let key = a.run_id.clone().unwrap_or_else(|| format!("~{}", m.id));
    let i = runs.iter().position(|(r, _)| r.run == key).unwrap_or_else(|| {
        let run = Run {
            run: key,
            run_id: a.run_id.clone(),
            from: at,
            to: at,
            author: 0,
            via: a.via.clone(),
            app: a.app.clone(),
            model: a.model.clone(),
            tools: vec![],
            fields: BTreeSet::new(),
            entries: 0,
            confirmed: true,
        };
        runs.push((run, m.created_by_public_key.clone()));
        runs.len() - 1
    });
    let r = &mut runs[i].0;
    (r.from, r.to) = (r.from.min(at), r.to.max(at));
    r.entries += 1;
    r.tools.extend(a.tool.iter().filter(|t| !r.tools.contains(t)).cloned().collect::<Vec<_>>());
    r.fields.extend(touched);
    r.confirmed &= a.confirmed;
}
