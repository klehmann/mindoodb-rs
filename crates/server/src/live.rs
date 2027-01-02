//! Messages that the server passes on to whoever listens right now, and what listeners
//! hear (reference: the live channel in `MindooDBServerCore.ts`, `SyncEventBus.ts`).
use crate::host::{Host, Op};
use crate::http::{Fail, R};
use axum::http::StatusCode;
use mindoodb_core::admissions::{is_call_channel, is_live_channel, LOBBY};
use mindoodb_core::lock::Mutex;
use mindoodb_core::login::Token;
use mindoodb_core::rights::USER_DIRECTORY_DB;
use mindoodb_core::tenant::Kind;
use mindoodb_core::trust::DIRECTORY_DB;
use mindoodb_core::{now_ms, validate};
use serde_json::{json, Value};
use std::collections::HashMap;

const MAX_DBS: usize = 8;
const MAX_CHANNELS: usize = 16;
/// Base64
const MAX_PAYLOAD: usize = 22_000;
/// Messages of one device in `WINDOW` milliseconds.
const MAX_MESSAGES: usize = 40;
const WINDOW: i64 = 10_000;

/// Something that happened in a tenant.
#[derive(Clone)]
pub struct News {
    pub tenant: String,
    /// The server it came from.
    pub origin: Option<String>,
    pub what: What,
}
#[derive(Clone)]
pub enum What {
    /// A store has something new; not what.
    Change(Kind, Value),
    Live(Message),
}
#[derive(Clone)]
pub struct Message {
    pub db: String,
    sender: String,
    payload: String,
    /// The sender's stream.
    from: Option<String>,
    channel: Option<String>,
    /// Only for this stream.
    to: Option<String>,
}

/// What one stream carries.
pub struct Listener {
    tenant: String,
    kind: Kind,
    /// Changes are for members only.
    changes: bool,
    stream: Option<String>,
    /// Databases with messages between members.
    dbs: Vec<String>,
    /// Databases and channels.
    channels: Vec<(String, String)>,
    /// A guest hears answers from its database.
    answers: Option<String>,
}

fn is_stream(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
fn forbidden(m: impl Into<String>) -> Fail {
    Fail(StatusCode::FORBIDDEN, None, m.into())
}
fn none() -> Fail {
    Fail::not_found("Live channel not available")
}
fn list(query: &HashMap<String, String>, name: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for s in query.get(name).map(String::as_str).unwrap_or_default().split(',').filter(|s| !s.is_empty()) {
        if !out.iter().any(|o| o == s) {
            out.push(s.into());
        }
    }
    out
}

impl Listener {
    /// Checks what someone wants to listen to.
    pub fn new(host: &Host, who: &Token, kind: Kind, query: &HashMap<String, String>) -> R<Self> {
        let stream = query.get("client").filter(|c| is_stream(c)).cloned();
        let asked = list(query, "livech");
        if asked.len() > MAX_CHANNELS {
            return Err(Fail::invalid(format!("At most {MAX_CHANNELS} live channels per stream")));
        }
        let mut channels = vec![];
        for a in asked {
            let found = a.split_once('|').filter(|(_, c)| is_live_channel(c));
            let (db, channel) = found.ok_or_else(|| Fail::invalid(format!("Unknown live channel \"{a}\"")))?;
            validate::database_id(db).map_err(|e| Fail::invalid(e.to_string()))?;
            channels.push((db.to_string(), channel.to_string()));
        }
        let tenant = host.tenant.id().to_string();
        if who.is_guest() {
            if kind != Kind::Docs {
                return Err(none());
            }
            let may = host.guest_channels(who)?.ok_or_else(|| forbidden("This guest has no live channel"))?;
            if stream.is_none() {
                return Err(Fail::invalid("A guest's stream needs a client id"));
            }
            if let Some((db, c)) = channels.iter().find(|(db, c)| !may.in_call || *db != may.db || !is_call_channel(c)) {
                return Err(forbidden(format!("A guest may not listen on \"{db}|{c}\"")));
            }
            return Ok(Self { tenant, kind, changes: false, stream, dbs: vec![], channels, answers: Some(may.db) });
        }
        let gate = query.get("dbId").filter(|d| !d.is_empty()).map_or("directory", String::as_str);
        let dbs = list(query, "live");
        if dbs.len() > MAX_DBS {
            return Err(Fail::invalid(format!("At most {MAX_DBS} live databases per stream")));
        }
        let mut open: Vec<&str> = vec![];
        for db in std::iter::once(gate).chain(dbs.iter().map(String::as_str)).chain(channels.iter().map(|(db, _)| db.as_str())) {
            if !open.contains(&db) {
                host.enter_for(who, db, kind, Op::Listen)?;
                open.push(db);
            }
        }
        Ok(Self { tenant, kind, changes: true, stream, dbs, channels, answers: None })
    }

    /// Whether someone may have lost their access with this.
    pub fn is_about_access(&self, news: &News) -> bool {
        let What::Change(Kind::Docs, data) = &news.what else { return false };
        news.tenant == self.tenant && [DIRECTORY_DB, USER_DIRECTORY_DB].iter().any(|db| data["dbId"] == *db)
    }
    /// As a server-sent event; None if it is not for this stream.
    pub fn frame(&self, news: &News) -> Option<String> {
        if news.tenant != self.tenant {
            return None;
        }
        match &news.what {
            What::Change(kind, data) => (self.changes && *kind == self.kind).then(|| format!("event: change\ndata: {data}\n\n")),
            What::Live(m) => self.hears(m).then(|| {
                let mut v = json!({ "dbId": m.db, "sender": m.sender, "payload": m.payload });
                if let Some(c) = &m.channel {
                    v["channel"] = json!(c);
                }
                if m.to.is_some() {
                    v["addressed"] = json!(true);
                }
                if let Some(f) = &m.from {
                    v["from"] = json!(f);
                }
                format!("event: live\ndata: {v}\n\n")
            }),
        }
    }
    fn hears(&self, m: &Message) -> bool {
        if m.from.is_some() && m.from == self.stream {
            return false; // its own
        }
        let messages = self.dbs.contains(&m.db);
        match (&m.to, &m.channel) {
            (Some(_), _) => {
                m.to == self.stream && (messages || self.answers.as_ref() == Some(&m.db) || self.channels.iter().any(|(db, _)| *db == m.db))
            }
            (None, Some(c)) => self.channels.iter().any(|(db, name)| *db == m.db && name == c),
            (None, None) => messages,
        }
    }
}

/// When devices sent their last messages.
#[derive(Default)]
pub struct Pace(Mutex<HashMap<String, Vec<i64>>>);
impl Pace {
    fn is_too_fast(&self, who: String) -> bool {
        let (mut all, now) = (self.0.lock().unwrap(), now_ms());
        if all.len() > 10_000 {
            all.retain(|_, times| times.iter().any(|t| now - t < WINDOW));
        }
        let times = all.entry(who).or_default();
        times.retain(|t| now - t < WINDOW);
        let full = times.len() >= MAX_MESSAGES;
        if !full {
            times.push(now);
        }
        full
    }
}

/// Checks a message. Who sent it says the token.
pub fn message(host: &Host, who: &Token, kind: Kind, body: &Value, pace: &Pace) -> R<Message> {
    if kind != Kind::Docs {
        return Err(none());
    }
    let db = body["dbId"].as_str().unwrap_or_default();
    validate::database_id(db).map_err(|e| Fail::invalid(e.to_string()))?;
    let payload = body["payload"].as_str().filter(|p| (1..=MAX_PAYLOAD).contains(&p.len()));
    let payload = payload.ok_or_else(|| Fail::invalid(format!("payload must be a string of at most {MAX_PAYLOAD} characters")))?;
    let optional = |name: &str, valid: fn(&str) -> bool, why: &str| match &body[name] {
        Value::Null => Ok(None),
        v => v.as_str().filter(|s| valid(s)).map(|s| Some(s.to_string())).ok_or_else(|| Fail::invalid(why)),
    };
    let channel = optional("channel", is_live_channel, "channel must be lobby or call:<id>")?;
    let to = optional("to", is_stream, "to must be a stream id")?;
    if who.is_guest() {
        let may = host.guest_channels(who)?.filter(|g| g.db == db).ok_or_else(|| forbidden("This guest may not publish here"))?;
        if !may.in_call && (channel.as_deref() != Some(LOBBY) || to.is_some()) {
            return Err(forbidden("A knock ticket may only knock in the lobby"));
        }
        if may.in_call && !channel.as_deref().is_some_and(is_call_channel) {
            return Err(forbidden("An admitted guest may only use call channels"));
        }
    } else {
        host.enter_for(who, db, kind, Op::Listen)?;
    }
    if pace.is_too_fast(format!("{}:{}", host.tenant.id(), who.device_signing_key)) {
        return Err(Fail(StatusCode::TOO_MANY_REQUESTS, None, "Too many live messages, slow down".into()));
    }
    let from = body["clientId"].as_str().filter(|c| is_stream(c)).map(String::from);
    Ok(Message { db: db.into(), sender: who.sub.clone(), payload: payload.into(), from, channel, to })
}
