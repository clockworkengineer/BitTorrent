//! Local-first P2P LAN folder synchronization library (`sync_hub`).
//!
//! Coordinates filesystem watching, private `.torrent` generation, and encrypted
//! LSD/MSE synchronization sessions without central servers.

pub mod manager;
pub mod torrent_gen;
pub mod watcher;

pub use manager::{SyncManager, SyncSessionController};
