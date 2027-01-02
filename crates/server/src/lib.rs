//! Sync server for the tenants in a data directory. The directory layout is the
//! Node server's, so either can run on it (not both at a time).
pub mod admin;
pub mod cluster;
pub mod compress;
pub mod config;
pub mod devices;
pub mod direct;
pub mod guests;
pub mod host;
pub mod http;
pub mod hub;
pub mod join_requests;
pub mod limits;
pub mod live;
pub mod mail;
mod memory;
pub mod peer_url;
pub mod peers;
pub mod purges;
pub mod replicator;
mod rest;
pub mod timestamps;
