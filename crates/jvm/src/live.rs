//! What a program is told about: results of a query that changed, changed documents, changed views. Each
//! subscription has a thread, so one that is told slowly holds up no other.
use crate::docs::{document, texts};
use crate::session::{ask, Tell};
use anyhow::{Context, Result};
use mindoodb_core::app::App;
use mindoodb_core::db::Db;
use mindoodb_core::log;
use mindoodb_core::watch::Watch;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};

/// Wakes the thread of a subscription, or ends it.
struct Line {
    is_over: Arc<Mutex<bool>>,
    wake: SyncSender<()>,
}
#[derive(Default)]
pub struct Lines(Mutex<HashMap<String, Line>>);
/// The side of the thread.
pub struct Ear {
    is_over: Arc<Mutex<bool>>,
    woken: Receiver<()>,
    id: String,
    tell: Arc<Tell>,
}
impl Ear {
    /// Whether to go on.
    pub fn tell(&self, event: &str, payload: Value) -> bool {
        // Not while it is locked: whoever is told may end this.
        if *self.is_over.lock().unwrap() {
            return false;
        }
        (self.tell)(&self.id, event, payload);
        !*self.is_over.lock().unwrap()
    }
    fn wait(&self) -> bool {
        self.woken.recv().is_ok() && !*self.is_over.lock().unwrap()
    }
}
impl Lines {
    /// `watch` gets what it calls after a change. `run` is called first and then after changes; several in
    /// a row are one. It ends when `run` returns false.
    pub fn open(
        &self,
        id: &str,
        tell: Arc<Tell>,
        watch: impl FnOnce(Box<dyn Fn() + Send + Sync>) -> Result<Watch>,
        mut run: impl FnMut(&Ear) -> bool + Send + 'static,
    ) -> Result<()> {
        let (wake, woken) = sync_channel(1);
        let again = wake.clone();
        let watch = watch(Box::new(move || _ = again.try_send(())))?;
        let is_over = Arc::new(Mutex::new(false));
        let ear = Ear { is_over: is_over.clone(), woken, id: id.into(), tell };
        std::thread::Builder::new().name("mindoodb-live".into()).spawn(move || {
            let _watch = watch;
            while run(&ear) && ear.wait() {}
        })?;
        if let Some(old) = self.0.lock().unwrap().insert(id.into(), Line { is_over, wake }) {
            old.end();
        }
        Ok(())
    }
    pub fn close(&self, id: &str) {
        if let Some(line) = self.0.lock().unwrap().remove(id) {
            line.end();
        }
    }
    pub fn close_all(&self) {
        self.0.lock().unwrap().drain().for_each(|(_, line)| line.end());
    }
}
impl Line {
    fn end(self) {
        *self.is_over.lock().unwrap() = true;
        _ = self.wake.try_send(());
    }
}

/// Tells the first result, and then every other one.
pub fn query(lines: &Lines, app: Arc<App>, tell: Arc<Tell>, id: &str, db: &str, query: &Value, options: &Value) -> Result<()> {
    let (db, query, mut last) = (db.to_string(), query.clone(), None);
    let (watched, asked) = (app.clone(), (db.clone(), query.to_string()));
    let options = options.clone();
    lines.open(
        id,
        tell,
        |f| watched.watch_query(&asked.0, &asked.1, f),
        move |ear| match ask(&app, &db, &query, &options) {
            Ok(now) if last.as_ref() == Some(&now) => true,
            Ok(now) => {
                last = Some(now.clone());
                ear.tell("query-result", now)
            }
            Err(e) => ear.tell("query-error", json!({ "message": format!("{e:#}") })),
        },
    )
}

/// Which changes to tell.
#[derive(Clone)]
pub struct Feed {
    prefixes: Vec<String>,
    without_docs: bool,
}
impl Feed {
    pub fn of(p: &Value) -> Self {
        Self { prefixes: texts(&p["idPrefix"]).into_iter().map(Into::into).collect(), without_docs: p["metadataOnly"] == true }
    }
    fn wants(&self, id: &str) -> bool {
        let starts = |p: &String| id.strip_prefix(p.as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with('_'));
        self.prefixes.is_empty() || self.prefixes.iter().any(starts)
    }
    /// At most `limit` changes behind `at`, the place after them, and whether there are more.
    pub fn part(&self, db: &Db, mut at: i64, limit: usize) -> Result<(Vec<Value>, i64, bool)> {
        let mut out = vec![];
        loop {
            let (all, next, more) = db.changes_part(at, limit - out.len())?;
            for c in all.into_iter().filter(|c| self.wants(&c.doc_id)) {
                let cursor = cursor(c.cursor);
                if self.without_docs {
                    let meta = json!({ "docId": c.doc_id, "lastModified": c.last_modified, "isDeleted": c.deleted });
                    out.push(json!({ "meta": meta, "cursor": cursor }));
                } else if c.readable {
                    if let Some(d) = db.look(&c.doc_id)? {
                        out.push(json!({ "doc": document(d)?, "cursor": cursor }));
                    }
                }
            }
            at = next;
            if !more || out.len() >= limit {
                return Ok((out, at, more));
            }
        }
    }
    pub fn count(&self, db: &Db, at: i64) -> Result<usize> {
        let prefixes: Vec<&str> = self.prefixes.iter().map(String::as_str).collect();
        Ok(db.changes_since(at)?.with_prefixes(&prefixes).len())
    }
}
/// The place among the changes of a database.
pub fn cursor(at: i64) -> Value {
    json!({ "after": at })
}
/// One of the former client says nothing here: then everything counts as changed.
pub fn place(cursor: &Value) -> i64 {
    cursor["after"].as_i64().unwrap_or(0)
}

/// Every changed document, and then those that change.
pub fn changes(lines: &Lines, app: Arc<App>, tell: Arc<Tell>, id: &str, db: &str, from: i64, feed: Feed) -> Result<()> {
    const PART: usize = 50;
    let (watched, db, mine, mut at, mut is_first) = (app.clone(), db, db.to_string(), from, true);
    lines.open(
        id,
        tell,
        |f| watched.watch(db, f),
        move |ear| {
            let mut any = false;
            let mut go = || -> Result<bool> {
                let db = app.tenant().open_db(&mine)?;
                loop {
                    let (all, next, more) = feed.part(&db, at, PART)?;
                    for c in all {
                        any = true;
                        if !ear.tell("change", c) {
                            return Ok(false);
                        }
                    }
                    at = next;
                    if !more {
                        return Ok(true);
                    }
                }
            };
            match go() {
                Ok(false) => false,
                Ok(true) if std::mem::take(&mut is_first) || !any => ear.tell("caught-up", json!({ "cursor": cursor(at) })),
                Ok(true) => true,
                Err(e) => ear.tell("change-error", json!({ "message": format!("{e:#}") })),
            }
        },
    )
}

/// Tells after each change of a view, once `update` has brought it up to date.
pub fn view(
    lines: &Lines,
    tell: Arc<Tell>,
    id: &str,
    watch: impl FnOnce(Box<dyn Fn() + Send + Sync>) -> Result<Watch>,
    update: impl Fn() -> Result<()> + Send + 'static,
) -> Result<()> {
    let mut is_first = true;
    lines.open(id, tell, watch, move |ear| {
        // What changed before is no news.
        if std::mem::take(&mut is_first) {
            return true;
        }
        if let Err(e) = update().context("the view could not follow") {
            log!(Warn, "{e:#}");
        }
        ear.tell("view-changed", json!({}))
    })
}
