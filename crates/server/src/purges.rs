//! Which documents were erased for good, and which requests are done
//! (`purged-docs.json`, same format as the Node server's).
use anyhow::{Context, Result};
use mindoodb_core::trust::DIRECTORY_DB;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Data {
    version: u32,
    processed_request_doc_ids: BTreeSet<String>,
    purged_doc_ids: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Default)]
pub struct Purges {
    /// None keeps it in memory.
    file: Option<PathBuf>,
    data: Data,
}

impl Purges {
    pub fn open(file: PathBuf) -> Result<Self> {
        let data = match std::fs::read(&file) {
            // Starting over instead would let purged documents come back.
            Ok(b) => serde_json::from_slice(&b).with_context(|| format!("damaged file {}", file.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Data::default(),
            Err(e) => return Err(e).with_context(|| file.display().to_string()),
        };
        Ok(Self { file: Some(file), data })
    }
    /// The requests themselves have to reach every device, so they stay.
    pub fn is_request(db: &str, doc: &str) -> bool {
        db == DIRECTORY_DB && doc.starts_with("acl_dochistorypurge_")
    }
    pub fn has(&self, db: &str, doc: &str) -> bool {
        self.data.purged_doc_ids.get(db).is_some_and(|d| d.contains(doc)) && !Self::is_request(db, doc)
    }
    pub fn is_done(&self, request: &str) -> bool {
        self.data.processed_request_doc_ids.contains(request)
    }
    pub fn add(&mut self, db: &str, docs: &[String]) -> Result<()> {
        self.data.purged_doc_ids.entry(db.into()).or_default().extend(docs.iter().cloned());
        self.save()
    }
    pub fn finish(&mut self, request: String) -> Result<()> {
        self.data.processed_request_doc_ids.insert(request);
        self.save()
    }
    pub fn all(&self) -> Vec<(String, String)> {
        let pairs = self.data.purged_doc_ids.iter().flat_map(|(db, docs)| docs.iter().map(move |d| (db.clone(), d.clone())));
        pairs.filter(|(db, doc)| !Self::is_request(db, doc)).collect()
    }
    fn save(&mut self) -> Result<()> {
        self.data.version = 1;
        let Some(file) = &self.file else { return Ok(()) };
        let new = file.with_extension("json.new");
        std::fs::write(&new, serde_json::to_vec_pretty(&self.data)?)?;
        Ok(std::fs::rename(&new, file)?)
    }
}
