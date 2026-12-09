//! Extensible BEP 10 Extension Protocol Handler Registry (Open/Closed Principle).
//!
//! Decouples `Peer::handle_peer_message` from concrete BEP-10 extension implementations
//! (`ut_metadata`, `ut_pex`, `ut_holepunch`) and allows registering new extensions
//! without modifying core peer message dispatch.

use crate::core::torrent_context::{TorrentContext, TorrentStatus};
use crate::error::BitTorrentError;
use crate::network::peer::{Peer, PeerAction};
use crate::utils::util::RwLockExt;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

/// Strategy trait for handling an incoming BEP-10 extended peer wire message (OCP).
pub trait ExtensionHandler: Send + Sync {
    /// Canonical BEP-10 extension name (e.g. `"ut_metadata"`, `"ut_pex"`, `"ut_holepunch"`).
    fn name(&self) -> &'static str;

    /// Optional local default extension ID when the remote peer sends using our advertised ID.
    fn default_local_id(&self) -> Option<u8> {
        None
    }

    /// Processes the raw BEP-10 extension payload, appending any outgoing [`PeerAction`]s.
    fn handle(
        &self,
        peer: &mut Peer,
        payload: &[u8],
        tc: &mut TorrentContext,
        actions: &mut Vec<PeerAction>,
    ) -> Result<(), BitTorrentError>;
}

/// Built-in BEP 9 (`ut_metadata`) extension handler.
pub struct UtMetadataHandler;

impl ExtensionHandler for UtMetadataHandler {
    fn name(&self) -> &'static str {
        "ut_metadata"
    }

    fn default_local_id(&self) -> Option<u8> {
        Some(1)
    }

    fn handle(
        &self,
        peer: &mut Peer,
        payload: &[u8],
        tc: &mut TorrentContext,
        actions: &mut Vec<PeerAction>,
    ) -> Result<(), BitTorrentError> {
        if let Ok((bnode, consumed)) = crate::bencode::Bencode::decode_partial(payload) {
            let msg_type = bnode.dict_get_int::<u8>(b"msg_type");
            let piece = bnode.dict_get_int::<u32>(b"piece");

            match msg_type {
                Some(1) => {
                    if let Some(p) = piece {
                        let size_opt = bnode
                            .dict_get_int::<usize>(b"total_size")
                            .or_else(|| bnode.dict_get_int::<usize>(b"metadata_size"));
                        if let Some(size) = size_opt {
                            if size > 0
                                && size <= crate::network::metadata_fetcher::MAX_METADATA_SIZE
                            {
                                peer.metadata_size = Some(size);
                                tc.metadata_size = Some(size);
                            }
                        }

                        let raw_data = &payload[consumed..];
                        let expected_len = if let Some(total) = tc.metadata_size {
                            if let Some(offset) = (p as usize).checked_mul(16384) {
                                if offset < total {
                                    (total - offset).min(16384)
                                } else {
                                    16384
                                }
                            } else {
                                16384
                            }
                        } else {
                            16384
                        };
                        let piece_bytes = if raw_data.len() > expected_len {
                            &raw_data[..expected_len]
                        } else {
                            raw_data
                        };
                        tc.metadata_pieces.insert(p, piece_bytes.to_vec());
                    }
                }
                Some(2) => {
                    if let Some(p) = piece {
                        tc.requested_metadata_pieces.remove(&p);
                    }
                }
                Some(0) => {
                    if let Some(ref metadata) = tc.info_dict_bytes {
                        if let Some(p) = piece {
                            if let Some(offset) = (p as usize).checked_mul(16384) {
                                if offset < metadata.len() {
                                    let end = (offset + 16384).min(metadata.len());
                                    let chunk = &metadata[offset..end];
                                    let header = alloc::format!(
                                        "d8:msg_typei1e5:piecei{}e10:total_sizei{}ee",
                                        p,
                                        metadata.len()
                                    );
                                    let mut res_payload = header.into_bytes();
                                    res_payload.extend_from_slice(chunk);
                                    actions.push(PeerAction::SendExtended {
                                        ext_id: *peer
                                            .extension_ids
                                            .get("ut_metadata")
                                            .unwrap_or(&1),
                                        payload: res_payload,
                                    });
                                }
                            }
                        }
                    } else if let Some(p) = piece {
                        let header = alloc::format!("d8:msg_typei2e5:piecei{}ee", p);
                        actions.push(PeerAction::SendExtended {
                            ext_id: *peer.extension_ids.get("ut_metadata").unwrap_or(&1),
                            payload: header.into_bytes(),
                        });
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// Built-in BEP 11 (`ut_pex`) extension handler.
pub struct UtPexHandler;

impl ExtensionHandler for UtPexHandler {
    fn name(&self) -> &'static str {
        "ut_pex"
    }

    fn default_local_id(&self) -> Option<u8> {
        Some(2)
    }

    fn handle(
        &self,
        _peer: &mut Peer,
        payload: &[u8],
        tc: &mut TorrentContext,
        actions: &mut Vec<PeerAction>,
    ) -> Result<(), BitTorrentError> {
        if !tc.is_pex_enabled() {
            return Ok(());
        }
        if let Ok(pex_msg) = crate::network::pex::PexMessage::decode(payload, &tc.info_hash) {
            let am_seed = tc.status == TorrentStatus::Seeding
                || tc.is_download_complete()
                || (tc.number_of_pieces > 0
                    && (0..tc.number_of_pieces as u32).all(|p| tc.is_piece_local(p)));
            let mut discovered = Vec::new();

            for peer in pex_msg.added_v4 {
                if am_seed && peer.flags.is_seed() {
                    continue;
                }
                discovered.push(peer.details);
            }

            if tc.config.enable_ipv6 {
                for peer in pex_msg.added_v6 {
                    if am_seed && peer.flags.is_seed() {
                        continue;
                    }
                    discovered.push(peer.details);
                }
            }

            tc.record_pex_added(discovered.len());

            let mut dropped = pex_msg.dropped_v4;
            if tc.config.enable_ipv6 {
                dropped.extend(pex_msg.dropped_v6);
            }
            tc.record_pex_dropped(&dropped);

            if !discovered.is_empty() {
                actions.push(PeerAction::DiscoverPeers(discovered));
            }
        }
        Ok(())
    }
}

/// Built-in BEP 55 (`ut_holepunch`) extension handler.
pub struct UtHolepunchHandler;

impl ExtensionHandler for UtHolepunchHandler {
    fn name(&self) -> &'static str {
        "ut_holepunch"
    }

    fn default_local_id(&self) -> Option<u8> {
        Some(3)
    }

    fn handle(
        &self,
        peer: &mut Peer,
        payload: &[u8],
        tc: &mut TorrentContext,
        actions: &mut Vec<PeerAction>,
    ) -> Result<(), BitTorrentError> {
        if !tc.is_holepunch_enabled() {
            return Ok(());
        }
        if let Ok(hp_msg) = crate::network::holepunch::HolepunchMessage::decode(payload) {
            match hp_msg.msg_type {
                crate::network::holepunch::HolepunchMessageType::Rendezvous => {
                    tc.holepunch_rendezvous_received
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    match tc.handle_holepunch_rendezvous(&peer.ip, peer.port, hp_msg.endpoint) {
                        Ok((connect_initiator, connect_target)) => {
                            tc.holepunch_connect_sent
                                .fetch_add(2, std::sync::atomic::Ordering::Relaxed);
                            actions.push(PeerAction::SendHolepunch {
                                target_ip: peer.ip.clone(),
                                message: connect_initiator,
                            });
                            actions.push(PeerAction::SendHolepunch {
                                target_ip: hp_msg.endpoint.ip().to_string(),
                                message: connect_target,
                            });
                        }
                        Err(err_code) => {
                            tc.holepunch_error_sent
                                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let err_msg = crate::network::holepunch::HolepunchMessage::error(
                                hp_msg.endpoint,
                                err_code,
                            );
                            actions.push(PeerAction::SendHolepunch {
                                target_ip: peer.ip.clone(),
                                message: err_msg,
                            });
                        }
                    }
                }
                crate::network::holepunch::HolepunchMessageType::Connect => {
                    tc.holepunch_connect_received
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let endpoint_ip = hp_msg.endpoint.ip().to_string();
                    if !tc.is_peer_in_swarm(&endpoint_ip) {
                        actions.push(PeerAction::HolepunchConnect(hp_msg.endpoint));
                    }
                }
                crate::network::holepunch::HolepunchMessageType::Error => {
                    tc.holepunch_error_received
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
        Ok(())
    }
}

/// Open/Closed registry mapping BEP-10 extension names and local IDs to [`ExtensionHandler`]s.
pub struct ExtensionRegistry {
    by_name: HashMap<String, Arc<dyn ExtensionHandler>>,
    by_local_id: HashMap<u8, Arc<dyn ExtensionHandler>>,
}

impl Default for ExtensionRegistry {
    fn default() -> Self {
        Self::with_defaults()
    }
}

impl ExtensionRegistry {
    /// Creates an empty `ExtensionRegistry`.
    pub fn new() -> Self {
        Self {
            by_name: HashMap::new(),
            by_local_id: HashMap::new(),
        }
    }

    /// Creates an `ExtensionRegistry` pre-populated with built-in BEP 9, BEP 11, and BEP 55 handlers.
    pub fn with_defaults() -> Self {
        let mut reg = Self::new();
        reg.register(Arc::new(UtMetadataHandler));
        reg.register(Arc::new(UtPexHandler));
        reg.register(Arc::new(UtHolepunchHandler));
        reg
    }

    /// Registers a BEP-10 extension handler.
    pub fn register(&mut self, handler: Arc<dyn ExtensionHandler>) {
        if let Some(id) = handler.default_local_id() {
            self.by_local_id.insert(id, handler.clone());
        }
        self.by_name.insert(handler.name().to_string(), handler);
    }

    /// Resolves and dispatches an incoming BEP-10 extended message (`ext_id != 0`).
    /// Returns `Ok(true)` if a matching handler processed the message, `Ok(false)` if unknown.
    pub fn dispatch(
        &self,
        ext_id: u8,
        peer: &mut Peer,
        payload: &[u8],
        tc: &mut TorrentContext,
        actions: &mut Vec<PeerAction>,
    ) -> Result<bool, BitTorrentError> {
        let handler = self.by_local_id.get(&ext_id).cloned().or_else(|| {
            peer.extension_ids
                .iter()
                .find(|(_, id)| **id == ext_id)
                .and_then(|(name, _)| self.by_name.get(name).cloned())
        });

        if let Some(h) = handler {
            h.handle(peer, payload, tc, actions)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

static GLOBAL_EXTENSION_REGISTRY: OnceLock<RwLock<ExtensionRegistry>> = OnceLock::new();

/// Returns a reference to the global BEP-10 [`ExtensionRegistry`].
pub fn global_extension_registry() -> &'static RwLock<ExtensionRegistry> {
    GLOBAL_EXTENSION_REGISTRY.get_or_init(|| RwLock::new(ExtensionRegistry::with_defaults()))
}

/// Registers a custom BEP-10 [`ExtensionHandler`] into the global registry (OCP).
pub fn register_global_extension(handler: Arc<dyn ExtensionHandler>) {
    global_extension_registry().write_safe().register(handler);
}
