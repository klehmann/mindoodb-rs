//! UniFFI surface for Swift (and Kotlin).
mod app;

use mindoodb_core::session::Session;
use std::sync::Arc;

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum MindooError {
    #[error("{reason}")]
    Failed { reason: String },
}
fn err(e: impl std::fmt::Display) -> MindooError {
    MindooError::Failed { reason: format!("{e:#}") }
}

#[derive(uniffi::Record)]
pub struct SyncResult {
    pub received: u32,
    pub sent: u32,
}

#[derive(uniffi::Object)]
pub struct MindooSession(Session);

#[uniffi::export]
impl MindooSession {
    #[uniffi::constructor]
    pub fn open(config_json: String, store_path: String) -> Result<Arc<Self>, MindooError> {
        Ok(Arc::new(Self(Session::open(&config_json, &store_path).map_err(err)?)))
    }
    pub fn sync(&self) -> Result<SyncResult, MindooError> {
        let (received, sent) = self.0.sync().map_err(err)?;
        Ok(SyncResult { received, sent })
    }
    pub fn doc_ids(&self, after: String, limit: u32) -> Result<Vec<String>, MindooError> {
        self.0.doc_ids(&after, limit).map_err(err)
    }
    pub fn doc_json(&self, id: String) -> Result<String, MindooError> {
        self.0.doc_json(&id).map_err(err)
    }
    pub fn create_doc(&self, title: String) -> Result<String, MindooError> {
        self.0.create_doc(&title).map_err(err)
    }
    pub fn set_title(&self, id: String, title: String) -> Result<(), MindooError> {
        self.0.set_title(&id, &title).map_err(err)
    }
}
