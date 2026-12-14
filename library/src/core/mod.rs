//! Core BitTorrent domain models, metainfo parsing, Merkle trees, piece selection,
//! and torrent context state machines.

pub mod constants;
pub mod magnet;
#[cfg(feature = "v2")]
pub mod merkle;
#[cfg(feature = "std")]
pub mod metadata_bootstrap;
#[cfg(feature = "std")]
pub mod metadata_manager;
pub mod metainfo;
#[cfg(feature = "std")]
pub mod piece_accounting;
#[cfg(feature = "std")]
pub mod piece_manager;
#[cfg(feature = "std")]
pub mod piece_store;
pub mod selector;
#[cfg(feature = "std")]
pub mod storage_manager;
#[cfg(feature = "std")]
pub mod super_seeding;
#[cfg(feature = "std")]
pub mod swarm_manager;
#[cfg(feature = "std")]
pub mod swarm_topology;
#[cfg(feature = "std")]
pub mod telemetry_manager;
#[cfg(all(feature = "std", feature = "v2"))]
pub mod torrent_builder;
#[cfg(feature = "std")]
pub mod torrent_context;
#[cfg(all(feature = "std", feature = "v2"))]
pub mod torrent_upgrader;
#[cfg(feature = "std")]
pub mod transfer_metrics;
pub mod views;
