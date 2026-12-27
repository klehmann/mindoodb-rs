//! What the client for Java and Kotlin on servers and desktops runs on: sessions of many people and
//! tenants in one process, below one directory. The names of the methods, what they take and what they
//! answer are those of the Node process that did this before, so programs stay as they are.
mod docs;
mod failure;
mod live;
mod nav;
mod root;
mod session;
mod syncing;

pub use failure::{Code, Refused};
pub use root::Root;
pub use session::{Reader, Session, Tell, Writer};

use std::sync::Arc;
uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum BridgeFailure {
    /// `code` is one of `ErrorCode` in Kotlin.
    #[error("{code}: {reason}")]
    Failed { code: String, reason: String },
}
fn failed(e: anyhow::Error) -> BridgeFailure {
    BridgeFailure::Failed { code: Code::of(&e).name().into(), reason: format!("{e:#}") }
}
type Answer<T> = Result<T, BridgeFailure>;
fn parsed(params: &str) -> Answer<serde_json::Value> {
    serde_json::from_str(params).map_err(|e| failed(failure::bad(format!("the parameters are no JSON: {e}"))))
}

/// Is told what a subscription brings, on a thread of its own. What is told waits until this returns.
#[uniffi::export(with_foreign)]
pub trait EventListener: Send + Sync {
    fn told(&self, subscription: String, event: String, payload: String);
}

/// Everything below one directory. All calls wait.
#[derive(uniffi::Object)]
pub struct CoreRoot(Root);
#[uniffi::export]
impl CoreRoot {
    #[uniffi::constructor]
    pub fn new(dir: String) -> Arc<Self> {
        Arc::new(Self(Root::new(dir)))
    }
    /// What needs no session: tenants, people, and joining. Takes and returns JSON.
    pub fn call(&self, method: String, params: String) -> Answer<String> {
        self.0.call(&method, &parsed(&params)?).map(|v| v.to_string()).map_err(failed)
    }
    pub fn open(&self, params: String, listener: Arc<dyn EventListener>) -> Answer<Arc<CoreSession>> {
        let tell = move |to: &str, event: &str, payload: serde_json::Value| listener.told(to.into(), event.into(), payload.to_string());
        self.0.open(&parsed(&params)?, Arc::new(tell)).map(|s| Arc::new(CoreSession(s))).map_err(failed)
    }
}
#[derive(uniffi::Object)]
pub struct CoreSession(Session);
#[uniffi::export]
impl CoreSession {
    pub fn info(&self) -> String {
        self.0.info().to_string()
    }
    pub fn call(&self, method: String, params: String) -> Answer<String> {
        self.0.call(&method, &parsed(&params)?).map(|v| v.to_string()).map_err(failed)
    }
    pub fn read(&self, params: String) -> Answer<Arc<CoreReader>> {
        self.0.read(&parsed(&params)?).map(|r| Arc::new(CoreReader(r))).map_err(failed)
    }
    pub fn write(&self, params: String) -> Answer<Arc<CoreWriter>> {
        self.0.write(&parsed(&params)?).map(|w| Arc::new(CoreWriter(w))).map_err(failed)
    }
    /// Nothing is told any more once this returns, except what is on its way.
    // Not `close`: in Kotlin that lets go of the object.
    pub fn end(&self) {
        self.0.close()
    }
}
/// A file of a document.
#[derive(uniffi::Object)]
pub struct CoreReader(Reader);
#[uniffi::export]
impl CoreReader {
    /// The next piece. None at the end.
    pub fn next(&self) -> Answer<Option<Vec<u8>>> {
        self.0.next().map_err(failed)
    }
}
/// A new file of a document. Without `finish` nothing of it stays.
#[derive(uniffi::Object)]
pub struct CoreWriter(Writer);
#[uniffi::export]
impl CoreWriter {
    pub fn write(&self, bytes: Vec<u8>) -> Answer<()> {
        self.0.write(bytes).map_err(failed)
    }
    pub fn finish(&self) -> Answer<String> {
        self.0.finish().map(|v| v.to_string()).map_err(failed)
    }
    pub fn cancel(&self) {
        self.0.cancel()
    }
}
