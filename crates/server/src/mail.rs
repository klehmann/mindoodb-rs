//! Limits for what members drop into each other's mailboxes: bytes of a mail and mails
//! per hour. Only in memory, so a restart forgets them.
use mindoodb_core::personal::MailLimits;
use std::collections::HashMap;

const HOUR: i64 = 60 * 60 * 1000;
const MINUTE: i64 = 60 * 1000;

/// Of one store of one database.
#[derive(Default)]
pub struct Counters {
    /// By document: bytes, and when the last ones came.
    docs: HashMap<String, (u64, i64)>,
    /// By signing key: when documents were accepted.
    senders: HashMap<String, Vec<i64>>,
    pruned: i64,
}
impl Counters {
    /// Counts an entry, or says why it is over the limit.
    pub fn count(&mut self, limits: MailLimits, doc: &str, sender: &str, bytes: u64, is_new: bool, now: i64) -> Option<String> {
        self.prune(now);
        let bytes = bytes + self.docs.get(doc).map_or(0, |d| d.0);
        if bytes > limits.bytes {
            return Some(format!("internal mail is limited to {} bytes per mail", limits.bytes));
        }
        if is_new {
            let times = self.senders.entry(sender.into()).or_default();
            times.retain(|t| now - t < HOUR);
            if times.len() >= limits.per_hour {
                return Some(format!("internal mail is limited to {} mails per hour per sender and mailbox", limits.per_hour));
            }
            times.push(now);
        }
        self.docs.insert(doc.into(), (bytes, now));
        None
    }
    /// Keeps only the last hour, so that memory does not grow with the server's age.
    fn prune(&mut self, now: i64) {
        if now - self.pruned < MINUTE {
            return;
        }
        self.pruned = now;
        self.docs.retain(|_, (_, at)| now - *at < HOUR);
        self.senders.retain(|_, times| {
            times.retain(|t| now - t < HOUR);
            !times.is_empty()
        });
    }
    /// Documents and senders that are remembered.
    pub fn sizes(&self) -> (usize, usize) {
        (self.docs.len(), self.senders.len())
    }
}
