//! Only what makes up the present state of the documents: for a new device with a slow
//! connection. What a snapshot stands for stays away, and so do attachments, which are
//! fetched when somebody opens them. A later sync without this brings the rest.
use crate::store::{ScanFilter, Store};
use crate::transfer::{Options, Outcome, Peer, Phase, Progress};
use anyhow::Result;
use std::collections::HashSet;
use std::sync::atomic::Ordering;

/// Creations first: nothing counts without them.
pub(crate) const LIFECYCLE: [&str; 3] = ["doc_create", "doc_delete", "doc_undelete"];

/// Puts together what several answers name, each entry once.
#[derive(Default)]
pub(crate) struct Needed {
    ids: Vec<String>,
    known: HashSet<String>,
}
impl Needed {
    pub fn add(&mut self, ids: impl IntoIterator<Item = String>) {
        for id in ids {
            if self.known.insert(id.clone()) {
                self.ids.push(id);
            }
        }
    }
    pub fn done(self) -> Vec<String> {
        self.ids
    }
}

pub(crate) fn needed(store: &Store) -> Result<Vec<String>> {
    let (mut out, mut last) = (Needed::default(), vec![]);
    for kind in LIFECYCLE {
        let f = ScanFilter { entry_types: vec![kind.into()], ..Default::default() };
        let found = store.scan_filtered(None, usize::MAX, &f)?.entries.into_iter().map(|m| m.id);
        if kind == "doc_create" {
            out.add(found);
        } else {
            last.extend(found);
        }
    }
    let mut after = String::new();
    loop {
        let docs = store.doc_ids(&after, 1000)?;
        let Some(end) = docs.last() else { break };
        for id in &docs {
            let plan = store.plan(id)?;
            out.add(plan.snapshot.into_iter().chain(plan.apply));
        }
        after.clone_from(end);
    }
    out.add(last);
    Ok(out.done())
}

pub(crate) fn sync(source: &dyn Peer, target: &dyn Peer, o: &Options) -> Result<Outcome> {
    let mut out = Outcome::default();
    let cancelled = || o.cancel.is_some_and(|c| c.load(Ordering::Relaxed));
    let report = |out: &Outcome, phase, page| {
        if let Some(f) = o.progress {
            let total = (phase != Phase::Planning).then_some(out.scanned as i64);
            let (transferred, bytes) = (out.transferred, out.payload_bytes);
            f(&Progress { phase, transferred, bytes, scanned: out.scanned, total, page, batch: None, batch_size: o.batch });
        }
    };
    report(&out, Phase::Planning, 0);
    let needed = source.needed()?;
    out.scanned = needed.len();
    for (i, ids) in needed.chunks(o.batch.max(1)).enumerate() {
        if cancelled() {
            out.cancelled = true;
            return Ok(out);
        }
        let have = target.has(ids)?;
        let missing: Vec<String> = ids.iter().filter(|id| !have.contains(*id)).cloned().collect();
        if !missing.is_empty() {
            let entries = source.by_id(&missing)?;
            let sizes: Vec<(String, usize)> = entries.iter().map(|e| (e.meta.id.clone(), e.data.len())).collect();
            let ack = target.put(entries)?;
            if !ack.receipts.is_empty() {
                source.receipts(&ack.receipts)?;
            }
            let refused: HashSet<&str> = ack.rejected.iter().map(|r| r.id.as_str()).collect();
            for (_, size) in sizes.iter().filter(|(id, _)| !refused.contains(id.as_str())) {
                out.transferred += 1;
                out.payload_bytes += size;
            }
            out.abandoned.extend(ack.rejected.iter().cloned());
            out.rejected.extend(ack.rejected);
            if let Some(f) = o.after_page {
                f()?;
            }
        }
        report(&out, Phase::Transferring, i + 1);
    }
    report(&out, Phase::Complete, 0);
    Ok(out)
}
