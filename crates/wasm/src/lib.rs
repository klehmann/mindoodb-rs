//! Browser binding. Runs in a dedicated worker: OPFS sync access handles and
//! synchronous requests exist only there.
#![cfg(target_family = "wasm")]
use mindoodb_core::session::Session;
use wasm_bindgen::prelude::*;

pub mod app;
#[cfg(feature = "checks")]
mod checks;
pub mod stores;

fn err(e: impl std::fmt::Display) -> JsError {
    JsError::new(&format!("{e:#}"))
}

/// Makes OPFS the storage for all databases opened afterwards.
#[wasm_bindgen]
pub async fn use_opfs(directory: String) -> Result<(), JsError> {
    stores::use_directory(&directory).await.map_err(err)
}

/// Makes room for that many new files. `use_opfs` leaves room for 128, about 16 databases.
#[wasm_bindgen]
pub async fn reserve_opfs(files: usize) -> Result<(), JsError> {
    stores::reserve(files).await.map_err(err)
}

/// How many new files there is room for.
#[wasm_bindgen]
pub fn free_opfs() -> Result<usize, JsError> {
    stores::free().map_err(err)
}

/// The most memory that reading one document may need. A browser gives a worker 4 GB, and
/// whatever goes beyond that ends it.
#[wasm_bindgen]
pub fn set_document_budget(bytes: Option<f64>) -> Result<(), JsError> {
    mindoodb_core::load::set_budget(bytes.map(|b| b as u64)).map_err(err)
}

#[wasm_bindgen]
pub struct WebSession(Session);

#[wasm_bindgen]
impl WebSession {
    #[wasm_bindgen(constructor)]
    pub fn new(config_json: &str, path: &str) -> Result<WebSession, JsError> {
        Session::open(config_json, path).map(WebSession).map_err(err)
    }
    /// `[received, sent]`
    pub fn sync(&self) -> Result<Vec<u32>, JsError> {
        self.0.sync().map(|(a, b)| vec![a, b]).map_err(err)
    }
    pub fn doc_ids(&self, after: &str, limit: u32) -> Result<Vec<String>, JsError> {
        self.0.doc_ids(after, limit).map_err(err)
    }
    pub fn doc_json(&self, id: &str) -> Result<String, JsError> {
        self.0.doc_json(id).map_err(err)
    }
    pub fn create_doc(&self, title: &str) -> Result<String, JsError> {
        self.0.create_doc(title).map_err(err)
    }
    pub fn set_title(&self, id: &str, title: &str) -> Result<(), JsError> {
        self.0.set_title(id, title).map_err(err)
    }
}
