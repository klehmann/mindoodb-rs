//! UniFFI surface for Swift (and Kotlin).
mod app;
use mindoodb_core::error;

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum MindooError {
    #[error("{reason}")]
    Failed {
        reason: String,
        /// One of `ErrorKind`, by its name in the core.
        kind_name: String,
        /// Seconds the server wants to be left alone.
        wait: Option<f64>,
        /// Wrong PINs that are left.
        attempts_left: Option<u32>,
        is_locked: bool,
    },
}
fn failed(e: &anyhow::Error) -> MindooError {
    let info = error::info(e);
    MindooError::Failed {
        reason: format!("{e:#}"),
        kind_name: info.kind.name().into(),
        wait: info.retry_after.map(|w| w.as_secs_f64()),
        attempts_left: info.attempts_left,
        is_locked: info.is_locked,
    }
}
fn err(e: impl Into<anyhow::Error>) -> MindooError {
    failed(&e.into())
}

#[derive(uniffi::Record)]
pub struct SyncResult {
    pub received: u32,
    pub sent: u32,
    /// The server did not take them, because of the rights there. They stay on this device.
    pub refused: u32,
    /// What came goes on being there, and the next `sync` goes on from here.
    pub cancelled: bool,
}
