//! Sync server for the tenants in a data directory. The directory layout is the
//! Node server's, so either can run on it (not both at a time).
pub mod host;
pub mod http;
pub mod hub;
pub mod purges;
