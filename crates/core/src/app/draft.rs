//! Drafts for apps. A database in a draft has a name like any other one, `draft:ID/NAME`, so
//! that everything that takes a name works in there, too.
use super::App;
use crate::db::Db;
use crate::draft::{Difference, Part, TenantDraft};
use crate::tenant::Tenant;
use anyhow::{Context, Result};
use serde_json::{json, Value};

const DRAFT: &str = "draft:";

/// The draft and the name in it. None for a live database.
fn split(db: &str) -> Option<(&str, &str)> {
    db.strip_prefix(DRAFT)?.split_once('/')
}
pub(super) fn database<'t>(tenant: &'t Tenant, db: &str) -> Result<Db<'t>> {
    match split(db) {
        Some((id, name)) => draft(tenant, id)?.open_db(name),
        None => tenant.open_db(db),
    }
}
fn draft<'t>(tenant: &'t Tenant, id: &str) -> Result<TenantDraft<'t>> {
    tenant.draft(id)?.with_context(|| format!("Draft {id} has ended (committed or discarded)"))
}
/// `other` where `db` is: databases that a query in a draft names are those of the draft.
pub(super) fn beside(db: &str, other: &str) -> String {
    match split(db) {
        Some((draft, _)) if split(other).is_none() => format!("{DRAFT}{draft}/{other}"),
        _ => other.into(),
    }
}
/// The live database of one in a draft.
pub(super) fn live(db: &str) -> Option<&str> {
    split(db).map(|(_, name)| name)
}
fn names(docs: Option<&[impl AsRef<str>]>) -> Option<Vec<&str>> {
    docs.map(|d| d.iter().map(AsRef::as_ref).collect())
}
fn part<'p>(db: Option<&'p str>, docs: Option<&'p [&'p str]>) -> Result<Part<'p>> {
    Ok(match (db, docs) {
        (None, None) => Part::All,
        (Some(db), None) => Part::Db(db),
        (Some(db), Some(docs)) => Part::Docs(db, docs),
        (None, Some(_)) => anyhow::bail!("documents need the name of their database"),
    })
}

impl App {
    pub(super) fn db(&self, db: &str) -> Result<Db<'_>> {
        database(&self.tenant, db)
    }
    fn draft(&self, id: &str) -> Result<TenantDraft<'_>> {
        draft(&self.tenant, id)
    }
    /// Changes that stay on this device until someone has looked at them. Returns the id.
    pub fn create_draft(&self, label: Option<&str>) -> Result<String> {
        Ok(self.tenant.create_draft(label)?.id().into())
    }
    /// `[{ "id", "createdAt", "label", "databases" }]`, the oldest first.
    pub fn drafts(&self) -> Result<String> {
        Ok(serde_json::to_string(&self.tenant.drafts()?)?)
    }
    /// What a draft changed, by database, in the format of the TypeScript variant's `listChanges`.
    pub fn draft_changes(&self, draft: &str, db: Option<&str>) -> Result<String> {
        let one = |c: &crate::draft::ChangedDb| {
            let mut out = serde_json::to_value(c)?;
            for (name, kind) in [("created", Difference::Created), ("changed", Difference::Changed), ("deleted", Difference::Deleted)] {
                out[name] = c.count(kind).into();
            }
            Ok(out)
        };
        let all = self.draft(draft)?.changes(db)?;
        Ok(Value::Array(all.iter().map(one).collect::<Result<_>>()?).to_string())
    }
    /// The fields of a document that differ, in the format of the TypeScript variant's `diff`.
    pub fn draft_diff(&self, draft: &str, db: &str, id: &str) -> Result<String> {
        let diff = self.draft(draft)?.diff(db, id)?;
        let one = |f: &crate::draft::FieldDiff| {
            let kind = match (&f.before, &f.after) {
                (None, _) => "added",
                (_, None) => "removed",
                _ => "changed",
            };
            let mut out = json!({ "field": f.field, "kind": kind });
            for (name, value) in [("before", &f.before), ("after", &f.after)] {
                if let Some(v) = value {
                    out[name] = v.clone();
                }
            }
            out
        };
        let fields: Vec<Value> = diff.fields.iter().map(one).collect();
        Ok(json!({ "dbId": db, "docId": id, "kind": diff.kind, "fields": fields }).to_string())
    }
    /// Moves all changes, those of a database or of some documents into the live ones, where the
    /// next sync finds them. A draft with nothing left ends. Returns `{ "databases", "finished" }`.
    pub fn commit_draft(&self, draft: &str, db: Option<&str>, docs: Option<&[impl AsRef<str>]>) -> Result<String> {
        let docs = names(docs);
        Ok(serde_json::to_string(&self.draft(draft)?.commit(part(db, docs.as_deref())?)?)?)
    }
    /// Drops them. Without a database the draft ends.
    pub fn discard_draft(&self, draft: &str, db: Option<&str>, docs: Option<&[impl AsRef<str>]>) -> Result<()> {
        let docs = names(docs);
        self.draft(draft)?.discard(part(db, docs.as_deref())?)
    }
}
