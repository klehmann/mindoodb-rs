//! Spike: MindooDB core in Rust. Wire- and format-compatible with the
//! TypeScript implementation (entry layout v1, sync-v5, SQLite store schema v1).
pub mod crypto;
pub mod doc;
pub mod entry;
pub mod framing;
pub mod session;
pub mod store;
pub mod sync;

pub use crypto::{Identity, KeyRing};
pub use entry::{Entry, EntryMeta};
pub use store::Store;
pub use sync::HttpClient;

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
