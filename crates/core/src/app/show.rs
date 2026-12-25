//! What an app shows: categorized views, search, earlier states of documents and files.
use super::App;
use crate::edit::DocumentUpdate;
use crate::fulltext::{TextConfig, TextSearch};
use crate::history::Event;
use crate::query::{Aggregate, Filter};
use crate::view::{Column, Entry, EntryId, Marks, Read, View, ViewSource};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::path::Path;

/// As `MindooQueryViewDefinition` of the TypeScript variant, and which databases it shows.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Design {
    columns: Vec<Column>,
    // For each source without its own.
    filter: Option<Value>,
    text: Option<Value>,
    id_prefix: Option<Value>,
    categorization_style: Option<String>,
    #[serde(default)]
    sources: Vec<Source>,
}
#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Source {
    db: String,
    origin: Option<String>,
    filter: Option<Value>,
    text: Option<Value>,
    id_prefix: Option<Value>,
}

/// Which rows of a view.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
struct Page {
    /// Categories that are open, or with `allOpen` those that are closed.
    toggled: Vec<EntryId>,
    all_open: bool,
    /// Also open: categories up to this level.
    open_levels: usize,
    /// Only what is below this category, such as `Spain\\Madrid`.
    category: Option<String>,
    /// The `place` of the row before the first one.
    after: Option<String>,
    count: usize,
}
impl Default for Page {
    fn default() -> Self {
        Self { toggled: vec![], all_open: false, open_levels: 0, category: None, after: None, count: 50 }
    }
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row<'e> {
    origin: &'e str,
    id: &'e str,
    is_category: bool,
    is_open: bool,
    level: usize,
    place: String,
    #[serde(skip_serializing_if = "Value::is_null")]
    value: &'e Value,
    values: &'e Map<String, Value>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    totals: &'e BTreeMap<String, f64>,
    children: usize,
    descendants: usize,
}

/// A change of a document.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Change {
    /// For `doc_after` and `restore_doc`.
    id: String,
    kind: String,
    at: i64,
    /// Empty if nobody here knows the device.
    by: String,
    deleted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    attribution: Option<crate::attribution::Attribution>,
}

impl App {
    /// A page of a view: documents below categories, sorted and with totals. The rows stay on
    /// this device under `name`, so the next call only reads what changed; without a name they
    /// are made each time. Returns `{ "rows": [..], "next": place or null }`.
    pub fn view(&self, db: &str, name: Option<&str>, design: &str, page: &str) -> Result<String> {
        let design: Design = serde_json::from_str(design).context("the view is not valid")?;
        let page: Page = serde_json::from_str(page).context("the page is not valid")?;
        let mut view = View::of(design.columns);
        view = match design.categorization_style.as_deref() {
            None | Some("document_then_category") => view,
            Some("category_then_document") => view.categories_first(),
            Some(s) => bail!("invalid categorizationStyle \"{s}\""),
        };
        let mut sources = design.sources;
        if sources.is_empty() {
            sources.push(Source { db: db.into(), ..Default::default() });
        }
        for s in sources {
            let mut source = ViewSource::from(&self.db(&s.db)?);
            source.origin = s.origin;
            if let Some(f) = s.filter.or(design.filter.clone()) {
                source = source.filter(Filter::from_json(&f)?);
            }
            source.text = s.text.or(design.text.clone()).map(|t| TextSearch::from_json(&t)).transpose()?;
            source.id_prefixes = match s.id_prefix.or(design.id_prefix.clone()) {
                None => vec![],
                Some(Value::String(p)) => vec![p],
                Some(p) => serde_json::from_value(p).context("invalid idPrefix")?,
            };
            view = view.from(source);
        }
        if let Some(name) = name {
            view = view.stored(&self.tenant.views()?, name, "1");
        }
        let mut view = view.build()?;
        view.update()?;
        let mut nav = view.nav();
        if let Some(c) = &page.category {
            ensure!(nav.find_category(c)?.is_some(), "there is no category {c}");
            nav = nav.from_category(c);
        }
        nav.expand_to_level(page.open_levels);
        nav.set_expansion(Marks { all: page.all_open, others: page.toggled.into_iter().collect() });
        let count = page.count.clamp(1, 1000);
        // One more tells whether there are others.
        let mut rows = match &page.after {
            // The rows changed since: from the beginning.
            Some(place) if !nav.go_to(place)? => vec![],
            _ => nav.read(Read::next(count + 1))?,
        };
        let more = rows.len() > count;
        rows.truncate(count);
        let next = rows.last().filter(|_| more).map(|e| e.place());
        let shown: Vec<_> = rows.iter().map(|e| row(e, nav.is_expanded(e))).collect();
        Ok(json!({ "rows": shown, "next": next }).to_string())
    }
    /// Totals by groups, as `aggregate` of the TypeScript variant.
    pub fn aggregate(&self, db: &str, query: &str) -> Result<String> {
        let query = Aggregate::from_json(&serde_json::from_str(query).context("the query is no JSON")?)?;
        Ok(serde_json::to_string(&self.db(db)?.aggregate(&query)?)?)
    }

    // ---- words

    /// Which fields can be searched on this device, before searching: `{}` stands for all. The
    /// app says so at each start.
    pub fn set_search(&self, db: &str, config: &str) -> Result<()> {
        let config: TextConfig = serde_json::from_str(config).context("the configuration is not valid")?;
        self.db(db)?.fulltext_with(TextConfig { enabled: true, ..config }).map(|_| ())
    }
    /// The best documents first, as `[{ "docId", "score", .. }]`. `query` and `view` can search,
    /// too, with `text`.
    pub fn search(&self, db: &str, words: &str, limit: usize) -> Result<String> {
        let found = self.db(db)?.fulltext()?.search(&TextSearch::of(words), Some(limit))?;
        Ok(serde_json::to_string(&found.hits)?)
    }

    // ---- documents

    /// More than `update_doc` can: inside of fields, parts of texts and lists. In the format of
    /// the TypeScript variant's `applyDocumentUpdate`.
    pub fn change_doc(&self, db: &str, id: &str, update: &str) -> Result<()> {
        let update: DocumentUpdate = serde_json::from_str(update).context("the update is not valid")?;
        let db = self.db(db)?;
        db.update(&mut db.get(id)?, update)
    }
    pub fn undelete_doc(&self, db: &str, id: &str) -> Result<()> {
        self.db(db)?.undelete(id)
    }
    /// `limit` changes of a document from the one numbered `from` on, the oldest first.
    /// Returns `{ "changes": [..], "next": number or null }`.
    pub fn history(&self, db: &str, id: &str, from: usize, limit: usize) -> Result<String> {
        let page = self.db(db)?.history_page(id, from, limit, true)?;
        let mut names = BTreeMap::new();
        let mut changes = vec![];
        for Event { entry, deleted, attribution } in page.events {
            let key = &entry.created_by_public_key;
            if !names.contains_key(key) {
                names.insert(key.clone(), self.tenant.holder(key)?.map(|h| h.username).unwrap_or_default());
            }
            changes.push(Change {
                by: names[key].clone(),
                id: entry.id,
                kind: entry.entry_type,
                at: entry.created_at,
                deleted,
                attribution,
            });
        }
        Ok(json!({ "changes": changes, "next": page.next }).to_string())
    }
    /// The document as it was after one of its changes.
    pub fn doc_after(&self, db: &str, id: &str, change: &str) -> Result<Option<String>> {
        Ok(self.db(db)?.get_at_heads(id, &[change])?.map(|d| d.to_json()).transpose()?.map(|v| v.to_string()))
    }
    /// Makes the document read as it did after a change. What came in between stays in its
    /// history.
    pub fn restore_doc(&self, db: &str, id: &str, change: &str) -> Result<()> {
        self.db(db)?.restore(id, change).map(|_| ())
    }

    // ---- files

    /// The files of a document, as JSON.
    pub fn files(&self, db: &str, id: &str) -> Result<String> {
        Ok(serde_json::to_string(&self.db(db)?.get(id)?.attachments()?)?)
    }
    /// For files of any size. Returns the id of the file.
    pub fn add_file_from(&self, db: &str, id: &str, name: &str, mime_type: &str, path: &Path) -> Result<String> {
        self.attach(db, id, name, mime_type, File::open(path).with_context(|| format!("cannot read {}", path.display()))?)
    }
    /// Writes a file of a document to `path`, whatever its size.
    pub fn save_file(&self, db: &str, id: &str, file: &str, path: &Path) -> Result<()> {
        let db = self.db(db)?;
        let pieces = db.stream_attachment(&db.get(id)?, file, 0)?;
        let mut to = File::create(path).with_context(|| format!("cannot write {}", path.display()))?;
        let written = pieces.into_iter().try_for_each(|piece| Ok(to.write_all(&piece?)?));
        // Not a part that looks like the whole.
        written.inspect_err(|_| _ = std::fs::remove_file(path))
    }
    /// Bytes `start..end`, as a player asks for them.
    pub fn file_range(&self, db: &str, id: &str, file: &str, start: u64, end: u64) -> Result<Vec<u8>> {
        let db = self.db(db)?;
        db.read_attachment_range(&db.get(id)?, file, start, end)
    }
    pub fn remove_file(&self, db: &str, id: &str, file: &str) -> Result<()> {
        let db = self.db(db)?;
        db.edit(&mut db.get(id)?, |d| d.remove_attachment(file))
    }
}
fn row(e: &Entry, is_open: bool) -> Row<'_> {
    Row {
        origin: &e.origin,
        id: &e.id,
        is_category: e.is_category,
        is_open: e.is_category && is_open,
        level: e.level,
        place: e.place(),
        value: &e.value,
        values: &e.values,
        totals: &e.totals,
        children: e.children(),
        descendants: e.descendants(),
    }
}
