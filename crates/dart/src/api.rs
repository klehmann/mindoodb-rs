//! flutter_rust_bridge surface. Methods run on a worker thread, so they do not
//! block the Dart isolate.
use anyhow::Result;
use flutter_rust_bridge::frb;
use mindoodb_core::session::Session;

#[frb(opaque)]
pub struct MindooSession(Session);

pub struct SyncResult {
    pub received: u32,
    pub sent: u32,
}

impl MindooSession {
    pub fn open(config_json: String, store_path: String) -> Result<MindooSession> {
        Ok(Self(Session::open(&config_json, &store_path)?))
    }
    pub fn sync_now(&self) -> Result<SyncResult> {
        let (received, sent) = self.0.sync()?;
        Ok(SyncResult { received, sent })
    }
    pub fn doc_ids(&self, after: String, limit: u32) -> Result<Vec<String>> {
        self.0.doc_ids(&after, limit)
    }
    pub fn doc_json(&self, id: String) -> Result<String> {
        self.0.doc_json(&id)
    }
    pub fn create_doc(&self, title: String) -> Result<String> {
        self.0.create_doc(&title)
    }
    pub fn set_title(&self, id: String, title: String) -> Result<()> {
        self.0.set_title(&id, &title)
    }
}
