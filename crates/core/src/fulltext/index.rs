//! Which words are in which documents: a SQLite database in memory with an FTS5 table
//! (reference: `FulltextTable.ts`, `TableSearchEngine.ts`). It is a cache: whatever is
//! wrong with it, it can be built again.
use super::words::{distance, phrases};
use super::TextSearch;
use crate::summary::Position;
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Raise it when the tables change: older files are thrown away.
const VERSION: u32 = 1;
/// The words come in lower case already, and only spaces are between them.
const SCHEMA: &str = r#"
PRAGMA secure_delete=ON;
CREATE TABLE doc (id INTEGER PRIMARY KEY, doc_id TEXT NOT NULL UNIQUE);
CREATE VIRTUAL TABLE word USING fts5(tokens, content='', contentless_delete=1, tokenize="ascii tokenchars '._:,;'");
CREATE TABLE state (json TEXT NOT NULL);
"#;
const VOCABULARY: &str = "CREATE VIRTUAL TABLE temp.vocabulary USING fts5vocab(main, word, row)";
/// Between the number of a field and a word of it.
const OF: char = '\u{E000}';
/// Between two fields, so that no phrase goes across.
const END: &str = "\u{E001}";
/// So many similar words are looked for in place of one.
const SIMILAR: usize = 100;

/// A document with the words, and how well it matches: more is better. Only comparable
/// within one search.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TextHit {
    pub doc_id: String,
    pub score: f64,
}

/// Goes into the file with the words.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(super) struct State {
    version: u32,
    /// How far the summary was followed. None: not at all.
    pub position: Option<Position>,
    /// The configuration of the words.
    pub fingerprint: String,
    /// All documents were read once since it was empty.
    pub complete: bool,
    /// By their numbers.
    fields: Vec<String>,
}
pub(super) struct Index {
    db: Connection,
    pub state: State,
    /// Changes the file does not have.
    pub unsaved: usize,
}
impl Index {
    pub fn new() -> Result<Self> {
        let db = Connection::open_in_memory()?;
        db.execute_batch(SCHEMA)?;
        db.execute_batch(VOCABULARY)?;
        Ok(Self { db, state: State { version: VERSION, ..State::default() }, unsaved: 0 })
    }
    #[cfg(not(target_family = "wasm"))]
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let mut db = Connection::open_in_memory()?;
        db.deserialize_read_exact(rusqlite::MAIN_DB, bytes, bytes.len(), false)?;
        let json: String = db.query_row("SELECT json FROM state", [], |r| r.get(0))?;
        let state: State = serde_json::from_str(&json)?;
        anyhow::ensure!(state.version == VERSION, "an index of another version");
        db.execute_batch("PRAGMA secure_delete=ON")?;
        db.execute_batch(VOCABULARY)?;
        Ok(Self { db, state, unsaved: 0 })
    }
    #[cfg(not(target_family = "wasm"))]
    pub fn image(&mut self) -> Result<Vec<u8>> {
        self.db.execute("DELETE FROM state", [])?;
        self.db.execute("INSERT INTO state VALUES (?)", [serde_json::to_string(&self.state)?])?;
        Ok(self.db.serialize(rusqlite::MAIN_DB)?.to_vec())
    }
    /// For a summary that was copied, too.
    pub fn copy(&mut self, position: Position) -> Result<Self> {
        let db = crate::sqlite::copy_memory(&mut self.db)?;
        db.execute_batch("PRAGMA secure_delete=ON")?;
        db.execute_batch(VOCABULARY)?;
        Ok(Self { db, state: State { position: Some(position), ..self.state.clone() }, unsaved: 0 })
    }
    /// Empty, for this configuration.
    pub fn reset(&mut self, fingerprint: String) -> Result<()> {
        *self = Self { unsaved: 1, ..Self::new()? };
        self.state.fingerprint = fingerprint;
        Ok(())
    }
    pub fn len(&self) -> Result<usize> {
        Ok(self.db.query_row("SELECT count(*) FROM doc", [], |r| r.get::<_, i64>(0))? as usize)
    }
    pub fn fields(&self) -> Vec<String> {
        let mut all = self.state.fields.clone();
        all.sort();
        all
    }

    /// Returns whether it was there.
    pub fn remove(&mut self, doc_id: &str) -> Result<bool> {
        let id: Option<i64> =
            self.db.prepare_cached("DELETE FROM doc WHERE doc_id=? RETURNING id")?.query_row([doc_id], |r| r.get(0)).optional()?;
        let Some(id) = id else { return Ok(false) };
        self.db.prepare_cached("DELETE FROM word WHERE rowid=?")?.execute([id])?;
        self.unsaved += 1;
        Ok(true)
    }
    /// So that nothing of what was removed is left, not even unseen.
    pub fn clean(&mut self) -> Result<()> {
        Ok(self.db.execute_batch("INSERT INTO word(word) VALUES('optimize')")?)
    }
    /// In place of what was there. A document without text is not in the index.
    pub fn put(&mut self, doc_id: &str, fields: &BTreeMap<String, String>) -> Result<()> {
        self.remove(doc_id)?;
        let mut tokens = String::new();
        for (field, text) in fields {
            let words: Vec<String> = phrases(text).into_iter().flatten().collect();
            if words.is_empty() {
                continue;
            }
            let number = self.state.fields.iter().position(|f| f == field).unwrap_or_else(|| {
                self.state.fields.push(field.clone());
                self.state.fields.len() - 1
            });
            for w in &words {
                tokens.extend([w, " "]);
            }
            tokens.extend([END, " "]);
            for w in &words {
                tokens.push_str(&format!("{number}{OF}{w} "));
            }
            tokens.extend([END, " "]);
        }
        if !tokens.is_empty() {
            self.db.prepare_cached("INSERT INTO doc(doc_id) VALUES (?)")?.execute([doc_id])?;
            self.db
                .prepare_cached("INSERT INTO word(rowid, tokens) VALUES (?,?)")?
                .execute(params![self.db.last_insert_rowid(), tokens])?;
            self.unsaved += 1;
        }
        Ok(())
    }

    /// Words like this one that are somewhere, the most similar first.
    fn similar(&self, word: &str, max: usize) -> Result<Vec<String>> {
        let own: Vec<char> = word.chars().collect();
        let mut q = self.db.prepare_cached("SELECT term FROM vocabulary")?;
        let mut rows = q.query([])?;
        let mut found = vec![];
        while let Some(r) = rows.next()? {
            let term = r.get_ref(0)?.as_str()?;
            if term != END && !term.contains(OF) {
                let distance = distance(&own, &term.chars().collect::<Vec<_>>(), max).filter(|d| *d > 0);
                found.extend(distance.map(|d| (d, term.to_string())));
            }
        }
        found.sort();
        found.truncate(SIMILAR);
        Ok(found.into_iter().map(|(_, term)| term).collect())
    }
    /// As FTS5 wants it. None if nothing can match.
    fn expression(&self, s: &TextSearch) -> Result<Option<String>> {
        let numbers: Option<Vec<usize>> =
            s.fields.as_ref().map(|l| l.iter().filter_map(|f| self.state.fields.iter().position(|o| o == f)).collect());
        let all = phrases(&s.query);
        if all.is_empty() || numbers.as_ref().is_some_and(Vec::is_empty) {
            return Ok(None);
        }
        let quoted = |words: &[String], prefix: bool, out: &mut Vec<String>| {
            let star = if prefix { "*" } else { "" };
            match &numbers {
                None => out.push(format!("\"{}\"{star}", words.join(" "))),
                Some(numbers) => out.extend(numbers.iter().map(|n| {
                    let words: Vec<String> = words.iter().map(|w| format!("{n}{OF}{w}")).collect();
                    format!("\"{}\"{star}", words.join(" "))
                })),
            }
        };
        let mut parts = vec![];
        for phrase in &all {
            let mut either = vec![];
            quoted(phrase, s.prefix, &mut either);
            if let [word] = &phrase[..] {
                let length = word.chars().count();
                let max = if s.fuzzy < 1.0 { ((length as f64 * s.fuzzy).round() as usize).min(6) } else { s.fuzzy as usize };
                if max > 0 {
                    self.similar(word, max)?.iter().for_each(|w| quoted(std::slice::from_ref(w), false, &mut either));
                }
            }
            parts.push(format!("({})", either.join(" OR ")));
        }
        Ok(Some(parts.join(if s.any { " OR " } else { " AND " })))
    }
    /// The best ones first.
    pub fn search(&self, s: &TextSearch, limit: Option<usize>) -> Result<Vec<TextHit>> {
        let Some(expression) = self.expression(s)? else { return Ok(vec![]) };
        let sql = "SELECT d.doc_id, -bm25(word) AS score FROM word JOIN doc d ON d.id=word.rowid
                   WHERE word MATCH ? ORDER BY score DESC, d.doc_id LIMIT ?";
        let mut q = self.db.prepare_cached(sql)?;
        let limit = limit.map_or(-1, |l| i64::try_from(l).unwrap_or(-1));
        let hits = q.query_map(params![expression, limit], |r| Ok(TextHit { doc_id: r.get(0)?, score: r.get(1)? }))?;
        Ok(hits.collect::<Result<_, _>>()?)
    }
}
