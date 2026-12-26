//! UniFFI surface for Swift (and Kotlin).
mod app;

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
    /// The server did not take them, because of the rights there. They stay on this device.
    pub refused: u32,
    /// What came goes on being there, and the next `sync` goes on from here.
    pub cancelled: bool,
}
