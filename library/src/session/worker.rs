//! Supervised per-peer asynchronous wire worker loop.
//!
//! Manages peer handshakes, MSE/PE negotiation, BEP 9 metadata fetching, BEP 11 PEX,
//! BEP 6 Fast Extension grants, pipelined block requests, and panic-isolated supervision.

use crate::core::torrent_context::{TorrentContext, TorrentStatus};
use crate::error::BitTorrentError;
use crate::log_debug;
use crate::manager::Manager;
use crate::peer::{ConnectionType, Peer};
use crate::peer_message::PeerMessage;
use crate::tracker::PeerDetails;
use crate::utils::util::LockExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Marks a peer IP address as dead in the peer manager registry.
pub fn mark_peer_dead(manager: &Option<Arc<Manager>>, ip: &str) {
    if let Some(mgr) = manager {
        mgr.add_to_dead_peer_list(ip);
    }
}

/// Helper task to cooperatively delay thread execution.
pub async fn delay(duration: Duration) {
    #[cfg(feature = "std")]
    {
        let start = Instant::now();
        while start.elapsed() < duration {
            std::thread::sleep(std::time::Duration::from_millis(5));
            crate::util::yield_now().await;
        }
    }
    #[cfg(not(feature = "std"))]
    {
        let _ = duration;
        crate::util::yield_now().await;
    }
}

/// Checks outstanding block requests for a peer and releases/cancels them on timeout (> 15 seconds).
async fn check_request_timeouts(peer: &Mutex<Peer>, context: &Mutex<TorrentContext>) {
    let timed_out_requests = {
        let mut pg = peer.lock_safe();
        let mut timed_out = Vec::new();
        pg.reserved_blocks.retain(|&(pn, bi, time)| {
            if time.elapsed() > Duration::from_secs(15) {
                timed_out.push((pn, bi));
                false
            } else {
                true
            }
        });
        timed_out
    };

    if !timed_out_requests.is_empty() {
        let peer_ip = peer.lock_safe().ip.clone();
        let net_opt = {
            let ctx = context.lock_safe();
            let mut pg = peer.lock_safe();
            for &(pn, bi) in &timed_out_requests {
                ctx.release_block_request(pn, bi);
                pg.outstanding_requests_count = pg.outstanding_requests_count.saturating_sub(1);
            }
            ctx.record_peer_block_timeout(&peer_ip);
            pg.network.clone()
        };

        if let Some(net) = net_opt {
            for (pn, bi) in timed_out_requests {
                let begin = bi * crate::constants::BLOCK_SIZE as u32;
                let length = {
                    let ctx = context.lock_safe();
                    std::cmp::min(
                        crate::constants::BLOCK_SIZE as u32,
                        ctx.get_piece_length(pn).saturating_sub(begin),
                    )
                };
                let _ = net
                    .write_message(PeerMessage::Cancel {
                        index: pn,
                        begin,
                        length,
                    })
                    .await;
            }
        }
    }
}

// ─── Handshake ───────────────────────────────────────────────────────────────

/// Result type returned by [`perform_handshake`].
pub struct HandshakeResult {
    pub peer: Arc<Mutex<Peer>>,
    pub net: crate::peer_network::PeerNetwork,
    pub supports_extensions: bool,
}

/// Establishes a socket connection, runs MSE negotiation if configured, and
/// completes the BitTorrent handshake.
///
/// Returns `Ok(HandshakeResult)` on success or `Err(())` if the connection
/// should be abandoned (peer is already marked dead by the time this returns).
pub async fn perform_handshake(
    peer_details: &PeerDetails,
    context: &Arc<Mutex<TorrentContext>>,
    manager: &Option<Arc<Manager>>,
    info_hash: &[u8],
    local_peer_id: &str,
) -> Result<HandshakeResult, ()> {
    let config = {
        let ctx = context.lock_safe();
        ctx.config.clone()
    };

    let socket = if peer_details.is_webrtc() {
        #[cfg(feature = "webrtc")]
        {
            let bridge_socket = {
                let ctx = context.lock_safe();
                ctx.webrtc_bridge.get_peer_socket(&peer_details.ip)
            };
            match bridge_socket {
                Some(adapter) => Arc::new(crate::Socket::WebRtc((*adapter).clone())),
                None => {
                    let adapter = crate::network::webrtc::WebRtcSocketAdapter::new("webtorrent");
                    Arc::new(crate::Socket::WebRtc(adapter))
                }
            }
        }
        #[cfg(not(feature = "webrtc"))]
        {
            mark_peer_dead(manager, &peer_details.ip);
            return Err(());
        }
    } else {
        match config
            .socket_factory
            .connect(&peer_details.ip, peer_details.port)
        {
            Ok(s) => s,
            Err(_) => {
                mark_peer_dead(manager, &peer_details.ip);
                return Err(());
            }
        }
    };

    let peer = Arc::new(Mutex::new(Peer::new_with_socket(
        peer_details.ip.clone(),
        peer_details.port,
        socket,
    )));

    if peer_details.is_webrtc() {
        let mut pg = peer.lock_safe();
        pg.connection_type = ConnectionType::WebRtc;
    }

    #[cfg_attr(not(feature = "mse"), allow(unused_mut))]
    let mut net = {
        let mut pg = peer.lock_safe();
        let (num_pieces, bitfield_len) = {
            let ctx = context.lock_safe();
            (ctx.number_of_pieces, ctx.bitfield.len())
        };
        pg.init_bitfield(num_pieces, bitfield_len);
        pg.set_event_listener(Arc::new(
            crate::network::peer_event::ContextEventListener::new(context.clone()),
        ));
        #[allow(deprecated)]
        pg.set_torrent_context(context.clone());
        match &pg.network {
            Some(n) => n.clone(),
            None => {
                mark_peer_dead(manager, &peer_details.ip);
                return Err(());
            }
        }
    };

    // MSE Diffie-Hellman handshake negotiation (only when enabled in config)
    #[cfg(feature = "mse")]
    if config.mse_enabled {
        let dh = crate::mse::DiffieHellman::new_with_entropy(config.entropy.as_ref());
        let local_pub_bytes = dh.public_key;
        if net.write(&local_pub_bytes).await.is_err() {
            mark_peer_dead(manager, &peer_details.ip);
            return Err(());
        }
        let mut remote_pub_bytes = [0u8; 96];
        if net.read_exact(&mut remote_pub_bytes).await.is_err() {
            mark_peer_dead(manager, &peer_details.ip);
            return Err(());
        }
        let secret = dh.compute_shared_secret(remote_pub_bytes);

        // Derive RC4 cipher keys from the shared secret
        use sha1::Digest;
        let mut enc_hasher = sha1::Sha1::new();
        enc_hasher.update(&secret);
        enc_hasher.update(b"initiator");
        let enc_key = enc_hasher.finalize();

        let mut dec_hasher = sha1::Sha1::new();
        dec_hasher.update(&secret);
        dec_hasher.update(b"receiver");
        let dec_key = dec_hasher.finalize();

        let rc4_enc = crate::mse::Rc4::new_drop1024(&enc_key);
        let rc4_dec = crate::mse::Rc4::new_drop1024(&dec_key);
        net.set_mse_ciphers(rc4_enc, rc4_dec);
        peer.lock_safe().network = Some(net.clone());
    }

    #[cfg(not(feature = "mse"))]
    if config.mse_enabled {
        log_debug!("MSE is not compiled in this build!");
        mark_peer_dead(manager, &peer_details.ip);
        return Err(());
    }

    if net
        .write_handshake(info_hash, local_peer_id.as_bytes())
        .await
        .is_err()
    {
        mark_peer_dead(manager, &peer_details.ip);
        return Err(());
    }
    log_debug!(
        "[peer {}:{}] handshake sent",
        peer_details.ip,
        peer_details.port
    );

    let (remote_info_hash, remote_peer_id, reserved) = match net.read_handshake().await {
        Ok(res) => res,
        Err(_) => {
            mark_peer_dead(manager, &peer_details.ip);
            return Err(());
        }
    };
    if remote_info_hash != info_hash {
        mark_peer_dead(manager, &peer_details.ip);
        return Err(());
    }
    // Reject trivially invalid all-zero info hashes.
    if remote_info_hash.iter().all(|&b| b == 0) {
        mark_peer_dead(manager, &peer_details.ip);
        return Err(());
    }

    let supports_extensions = (reserved[5] & 0x10) != 0;
    let supports_fast_extension = (reserved[7] & 0x04) != 0;
    {
        let mut pg = peer.lock_safe();
        pg.connected = true;
        pg.remote_peer_id = Some(remote_peer_id);
        pg.supports_extensions = supports_extensions;
        pg.supports_fast_extension = supports_fast_extension;
        pg.last_message_sent = Instant::now();
        pg.last_message_received = Instant::now();
    }

    // Send extension handshake advertising ut_metadata, ut_pex, and ut_holepunch support
    if supports_extensions {
        let (is_private, enable_pex, enable_holepunch) = {
            let ctx = context.lock_safe();
            (
                ctx.is_private,
                ctx.config.enable_pex,
                ctx.config.enable_holepunch,
            )
        };
        let payload: &[u8] = match (is_private || !enable_pex, enable_holepunch) {
            (true, false) => b"d1:md11:ut_metadatai1eee",
            (true, true) => b"d1:md12:ut_holepunchi3e11:ut_metadatai1eee",
            (false, false) => b"d1:md11:ut_metadatai1e6:ut_pexi2eee",
            (false, true) => b"d1:md12:ut_holepunchi3e11:ut_metadatai1e6:ut_pexi2eee",
        };
        if net
            .write_message(PeerMessage::Extended { ext_id: 0, payload })
            .await
            .is_err()
        {
            mark_peer_dead(manager, &peer_details.ip);
            return Err(());
        }
        peer.lock_safe().update_last_message_sent();
    }

    // Send initial piece availability (BEP 6 HaveAll / HaveNone or Bitfield; omitted in super-seeding mode)
    let (bitfield, is_super_seeding, number_of_pieces, is_seed, is_empty) = {
        let ctx = context.lock_safe();
        let num = ctx.number_of_pieces;
        let seed = ctx.is_download_complete()
            || (num > 0 && (0..num as u32).all(|p| ctx.is_piece_local(p)));
        let empty = num > 0 && (0..num as u32).all(|p| !ctx.is_piece_local(p));
        (
            ctx.bitfield.clone(),
            ctx.is_super_seeding(),
            num,
            seed,
            empty,
        )
    };

    if !is_super_seeding && number_of_pieces > 0 {
        if supports_fast_extension {
            if is_seed {
                if net.write_message(PeerMessage::HaveAll).await.is_err() {
                    mark_peer_dead(manager, &peer_details.ip);
                    return Err(());
                }
                peer.lock_safe().update_last_message_sent();
                log_debug!(
                    "[peer {}:{}] sent HaveAll",
                    peer_details.ip,
                    peer_details.port
                );
            } else if is_empty {
                if net.write_message(PeerMessage::HaveNone).await.is_err() {
                    mark_peer_dead(manager, &peer_details.ip);
                    return Err(());
                }
                peer.lock_safe().update_last_message_sent();
                log_debug!(
                    "[peer {}:{}] sent HaveNone",
                    peer_details.ip,
                    peer_details.port
                );
            } else if !bitfield.is_empty() {
                if net
                    .write_message(PeerMessage::Bitfield(&bitfield))
                    .await
                    .is_err()
                {
                    mark_peer_dead(manager, &peer_details.ip);
                    return Err(());
                }
                peer.lock_safe().update_last_message_sent();
                log_debug!(
                    "[peer {}:{}] sent Bitfield",
                    peer_details.ip,
                    peer_details.port
                );
            }
        } else if !bitfield.is_empty() {
            if net
                .write_message(PeerMessage::Bitfield(&bitfield))
                .await
                .is_err()
            {
                mark_peer_dead(manager, &peer_details.ip);
                return Err(());
            }
            peer.lock_safe().update_last_message_sent();
            log_debug!(
                "[peer {}:{}] sent Bitfield",
                peer_details.ip,
                peer_details.port
            );
        }
    }

    // BEP 6: Announce Allowed Fast pieces to remote peer upon connection
    if supports_fast_extension && number_of_pieces > 0 {
        let fast_set = crate::util::generate_allowed_fast_set(
            10,
            number_of_pieces,
            info_hash,
            &peer_details.ip,
        );
        for &fast_piece in &fast_set {
            if net
                .write_message(PeerMessage::AllowedFast(fast_piece))
                .await
                .is_err()
            {
                mark_peer_dead(manager, &peer_details.ip);
                return Err(());
            }
            peer.lock_safe().update_last_message_sent();
        }
        log_debug!(
            "[peer {}:{}] sent {} AllowedFast pieces",
            peer_details.ip,
            peer_details.port,
            fast_set.len()
        );
    }

    if net.write_message(PeerMessage::Unchoke).await.is_err() {
        mark_peer_dead(manager, &peer_details.ip);
        return Err(());
    }
    peer.lock_safe().update_last_message_sent();
    peer.lock_safe().am_choking = false;
    log_debug!(
        "[peer {}:{}] sent Unchoke",
        peer_details.ip,
        peer_details.port
    );

    if !is_seed {
        if net.write_message(PeerMessage::Interested).await.is_err() {
            mark_peer_dead(manager, &peer_details.ip);
            return Err(());
        }
        {
            let mut pg = peer.lock_safe();
            pg.update_last_message_sent();
            pg.am_interested = true;
        }
        log_debug!(
            "[peer {}:{}] sent Interested",
            peer_details.ip,
            peer_details.port
        );
    }

    Ok(HandshakeResult {
        peer,
        net,
        supports_extensions,
    })
}

// ─── Magnet bootstrap ────────────────────────────────────────────────────────

/// Handles the magnet-link metadata exchange phase (ut_metadata).
///
/// Requests missing metadata pieces from this peer and assembles them into the
/// full info dictionary when complete.  Transitions the context from
/// `metadata-bootstrap` mode to a normal torrent download on success.
///
/// Returns `true` if the session should break out of the main peer loop.
pub async fn handle_magnet_bootstrap(
    peer_details: &PeerDetails,
    peer: &Arc<Mutex<Peer>>,
    net: &crate::peer_network::PeerNetwork,
    context: &Arc<Mutex<TorrentContext>>,
    manager: &Option<Arc<Manager>>,
) -> bool {
    let info_hash = context.lock_safe().info_hash.clone();

    // Request the next un-fetched metadata piece from this peer
    let request_piece = {
        let mut ctx = context.lock_safe();
        let pg = peer.lock_safe();
        if pg.supports_extensions {
            if let Some(&peer_ext_id) = pg.extension_ids.get("ut_metadata") {
                if let Some(size) = ctx.metadata_size {
                    let num_pieces = (size + 16383) / 16384;
                    let timeout =
                        Duration::from_secs(ctx.config.metadata_request_timeout_secs.max(1));
                    let mut target_piece = None;

                    // Prioritize piece 0 for expedited partial manifest resolution
                    if num_pieces > 0 && !ctx.metadata_pieces.contains_key(&0) {
                        let is_requested = ctx
                            .requested_metadata_pieces
                            .get(&0)
                            .map(|t| t.elapsed() < timeout)
                            .unwrap_or(false);
                        if !is_requested {
                            ctx.requested_metadata_pieces.insert(0, Instant::now());
                            target_piece = Some((0, peer_ext_id));
                        }
                    }

                    if target_piece.is_none() {
                        for p in 0..num_pieces as u32 {
                            if !ctx.metadata_pieces.contains_key(&p) {
                                let is_requested = ctx
                                    .requested_metadata_pieces
                                    .get(&p)
                                    .map(|t| t.elapsed() < timeout)
                                    .unwrap_or(false);
                                if !is_requested {
                                    ctx.requested_metadata_pieces.insert(p, Instant::now());
                                    target_piece = Some((p, peer_ext_id));
                                    break;
                                }
                            }
                        }
                    }
                    target_piece
                } else if !ctx.metadata_pieces.contains_key(&0) {
                    // Unknown metadata size: unconditionally request piece 0 to obtain total_size from peer's reply
                    let timeout =
                        Duration::from_secs(ctx.config.metadata_request_timeout_secs.max(1));
                    let is_requested = ctx
                        .requested_metadata_pieces
                        .get(&0)
                        .map(|t| t.elapsed() < timeout)
                        .unwrap_or(false);
                    if !is_requested {
                        ctx.requested_metadata_pieces.insert(0, Instant::now());
                        Some((0, peer_ext_id))
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    };

    if let Some((p, peer_ext_id)) = request_piece {
        let payload = alloc::format!("d8:msg_typei0e5:piecei{}ee", p).into_bytes();
        if net
            .write_message(PeerMessage::Extended {
                ext_id: peer_ext_id,
                payload: &payload,
            })
            .await
            .is_err()
        {
            mark_peer_dead(manager, &peer_details.ip);
            return true; // break
        }
        peer.lock_safe().update_last_message_sent();
    }

    // Check if we now have all metadata pieces and can assemble the info dict
    let transition_data = {
        let mut ctx = context.lock_safe();
        if let Some(size) = ctx.metadata_size {
            let num_pieces = (size + 16383) / 16384;
            if ctx.metadata_pieces.len() == num_pieces && ctx.info_dict_bytes.is_none() {
                let mut assembled = Vec::with_capacity(size);
                for p in 0..num_pieces as u32 {
                    if let Some(chunk) = ctx.metadata_pieces.get(&p) {
                        assembled.extend_from_slice(chunk);
                    }
                }
                if assembled.len() > size {
                    assembled.truncate(size);
                }
                let matches_hash = if info_hash.len() == 32 {
                    #[cfg(feature = "v2")]
                    {
                        use sha2::Digest;
                        let mut hasher = sha2::Sha256::new();
                        hasher.update(&assembled);
                        hasher.finalize().as_slice() == info_hash.as_slice()
                    }
                    #[cfg(not(feature = "v2"))]
                    {
                        false
                    }
                } else {
                    use sha1::Digest;
                    let mut hasher = sha1::Sha1::new();
                    hasher.update(&assembled);
                    hasher.finalize().as_slice() == info_hash.as_slice()
                };
                if matches_hash {
                    Some(assembled)
                } else {
                    ctx.metadata_pieces.clear();
                    ctx.requested_metadata_pieces.clear();
                    log_debug!("[magnet] metadata hash mismatch, re-downloading...");
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    };

    if let Some(assembled) = transition_data {
        let mut ctx = context.lock_safe();
        let dl_path = ctx.download_path.clone();
        if let Err(e) = ctx.transition_from_metadata(&assembled, &dl_path) {
            log_debug!(
                "[peer {}:{}] failed transition from metadata: {}",
                peer_details.ip,
                peer_details.port,
                e
            );
            mark_peer_dead(manager, &peer_details.ip);
            return true; // break
        }
        log_debug!(
            "[peer {}:{}] successfully transitioned from magnet to standard download",
            peer_details.ip,
            peer_details.port
        );
    }

    false // continue the main loop
}

// ─── Block requests ──────────────────────────────────────────────────────────

/// Issues up to 10 pipelined block `Request` messages to the peer when unchoked
/// and in downloading mode.
///
/// Returns `true` if a send error occurred and the caller should break the loop.
pub async fn send_block_requests(
    peer_details: &PeerDetails,
    peer: &Arc<Mutex<Peer>>,
    net: &crate::peer_network::PeerNetwork,
    context: &Arc<Mutex<TorrentContext>>,
    manager: &Option<Arc<Manager>>,
    outstanding_requests_count: usize,
    number_of_missing_pieces: usize,
) -> bool {
    let to_send = 10usize.saturating_sub(outstanding_requests_count);
    let mut none_count = 0;
    for _ in 0..to_send {
        let next_req = {
            let mut ctx = context.lock_safe();
            let pg = peer.lock_safe();
            let is_unchoked = pg.peer_choking.wait_one(0);
            if is_unchoked {
                ctx.next_block_request_for_peer(&pg)
            } else if pg.supports_fast_extension && !pg.allowed_fast_pieces.is_empty() {
                ctx.next_allowed_fast_block_request_for_peer(&pg)
            } else {
                None
            }
        };
        match next_req {
            Some((pn, begin, length)) => {
                let (global_dl, session_dl) = {
                    let ctx = context.lock_safe();
                    (
                        ctx.config.global_download_limiter.clone(),
                        ctx.download_limiter.clone(),
                    )
                };
                crate::network::rate_limiter::acquire_pair_async(
                    global_dl.as_ref(),
                    &session_dl,
                    length as u64,
                    Duration::from_secs(2),
                )
                .await;
                if net
                    .write_message(PeerMessage::Request {
                        index: pn,
                        begin,
                        length,
                    })
                    .await
                    .is_err()
                {
                    mark_peer_dead(manager, &peer_details.ip);
                    return true; // send error → break
                }
                {
                    let mut pg = peer.lock_safe();
                    let bi = begin / crate::constants::BLOCK_SIZE as u32;
                    pg.reserved_blocks.push((pn, bi, Instant::now()));
                    pg.outstanding_requests_count = pg.outstanding_requests_count.saturating_add(1);
                    pg.update_last_message_sent();
                }
                {
                    let ctx = context.lock_safe();
                    ctx.record_peer_request_sent(&peer_details.ip);
                }
            }
            None => {
                none_count += 1;
                break;
            }
        }
    }
    if none_count > 0 {
        log_debug!(
            "[peer {}:{}] no blocks available (outstanding={} missing_pieces={})",
            peer_details.ip,
            peer_details.port,
            outstanding_requests_count,
            number_of_missing_pieces
        );
    }
    false
}

// ─── Main peer-loop ──────────────────────────────────────────────────────────

/// The inner read/write loop executed after a successful handshake.
///
/// Drives PEX, message dispatch, magnet bootstrap, block requesting,
/// keep-alive, and timeout handling until the session ends or the peer dies.
async fn run_peer_loop(
    peer_details: &PeerDetails,
    peer: &Arc<Mutex<Peer>>,
    net: &mut crate::peer_network::PeerNetwork,
    context: &Arc<Mutex<TorrentContext>>,
    manager: &Option<Arc<Manager>>,
) {
    // Allocate a generous 128 KiB buffer to comfortably fit large bitfields, extended handshakes, and piece blocks without truncation
    let mut heap_buf = vec![0u8; 131072];
    let read_buffer_backing = heap_buf.as_mut_slice();
    let mut last_pex_sent = Instant::now();
    let mut sent_peers: std::collections::HashMap<String, u16> = std::collections::HashMap::new();
    let atomic_status = context.lock_safe().atomic_status.clone();
    let mut post_bootstrap_announced = !context.lock_safe().pieces_info_hash.is_empty();

    loop {
        // Pause / ended check
        if atomic_status.load(std::sync::atomic::Ordering::Relaxed) == TorrentStatus::Ended as u8 {
            break;
        }
        let is_paused = context.lock_safe().is_paused();
        if is_paused {
            delay(Duration::from_millis(100)).await;
            continue;
        }

        // ── Periodic PEX broadcast ────────────────────────────────────────
        let (supports_extensions, is_pex_enabled) = {
            let ctx = context.lock_safe();
            let pg = peer.lock_safe();
            (pg.supports_extensions, ctx.is_pex_enabled())
        };
        if supports_extensions
            && is_pex_enabled
            && last_pex_sent.elapsed() > Duration::from_secs(60)
        {
            let pex_ext_id = {
                let pg = peer.lock_safe();
                pg.extension_ids.get("ut_pex").cloned()
            };
            if let Some(ext_id) = pex_ext_id {
                let (pex_msg, newly_sent) = {
                    let ctx = context.lock_safe();
                    ctx.generate_pex_message(&sent_peers, Some(&peer_details.ip))
                };
                sent_peers = newly_sent;

                if !pex_msg.is_empty() {
                    let pex_payload = pex_msg.encode();
                    if net
                        .write_message(PeerMessage::Extended {
                            ext_id,
                            payload: &pex_payload,
                        })
                        .await
                        .is_ok()
                    {
                        peer.lock_safe().update_last_message_sent();
                    }
                }
            }
            last_pex_sent = Instant::now();
        }

        // ── Read next message ─────────────────────────────────────────────
        let message = match net.read_message(&mut *read_buffer_backing).await {
            Ok(m) => m,
            Err(err) => {
                if let BitTorrentError::Io(ref io_err) = err {
                    if io_err.kind() == std::io::ErrorKind::WouldBlock
                        || io_err.kind() == std::io::ErrorKind::TimedOut
                    {
                        check_request_timeouts(peer, context).await;

                        let (last_sent, last_recv) = {
                            let pg = peer.lock_safe();
                            (pg.last_message_sent, pg.last_message_received)
                        };

                        if last_recv.elapsed() > Duration::from_secs(120) {
                            log_debug!(
                                "[peer {}:{}] 120s idle timeout, dropping",
                                peer_details.ip,
                                peer_details.port
                            );
                            mark_peer_dead(manager, &peer_details.ip);
                            break;
                        }

                        if last_sent.elapsed() > Duration::from_secs(120) {
                            log_debug!(
                                "[peer {}:{}] sending keep-alive",
                                peer_details.ip,
                                peer_details.port
                            );
                            if net.write_message(PeerMessage::KeepAlive).await.is_ok() {
                                peer.lock_safe().update_last_message_sent();
                            }
                        }

                        let is_downloading = atomic_status
                            .load(std::sync::atomic::Ordering::Relaxed)
                            == TorrentStatus::Downloading as u8;
                        let is_magnet_bootstrap = context.lock_safe().pieces_info_hash.is_empty();
                        if is_magnet_bootstrap && is_downloading {
                            if handle_magnet_bootstrap(peer_details, peer, net, context, manager)
                                .await
                            {
                                break;
                            }
                        } else if !is_magnet_bootstrap && is_downloading {
                            let (peer_choking_set, outstanding_count, missing_count, can_fast) = {
                                let pg = peer.lock_safe();
                                (
                                    pg.peer_choking.wait_one(0),
                                    pg.outstanding_requests_count,
                                    pg.number_of_missing_pieces,
                                    pg.supports_fast_extension
                                        && !pg.allowed_fast_pieces.is_empty(),
                                )
                            };
                            if (peer_choking_set || can_fast)
                                && send_block_requests(
                                    peer_details,
                                    peer,
                                    net,
                                    context,
                                    manager,
                                    outstanding_count,
                                    missing_count,
                                )
                                .await
                            {
                                break;
                            }
                        }
                        continue;
                    }
                }
                log_debug!(
                    "[peer {}:{}] read error: {}",
                    peer_details.ip,
                    peer_details.port,
                    err
                );
                mark_peer_dead(manager, &peer_details.ip);
                break;
            }
        };

        // ── Dispatch message ──────────────────────────────────────────────
        let actions_res = {
            let mut ctx = context.lock_safe();
            let mut pg = peer.lock_safe();
            pg.handle_peer_message(message, &mut ctx)
        };
        let actions = match actions_res {
            Ok(a) => a,
            Err(_) => {
                mark_peer_dead(manager, &peer_details.ip);
                break;
            }
        };

        if Peer::execute_actions(peer, actions, net, context, &peer_details.ip, manager)
            .await
            .is_err()
        {
            mark_peer_dead(manager, &peer_details.ip);
            break;
        }

        // Drain any completed background piece hash verification results
        {
            let mut ctx = context.lock_safe();
            let storage = ctx.storage.clone();
            ctx.drain_verification_results(&*storage);
        }

        check_request_timeouts(peer, context).await;

        let (
            peer_choking_set,
            outstanding_requests_count,
            number_of_missing_pieces,
            can_request_fast,
        ) = {
            let pg = peer.lock_safe();
            (
                pg.peer_choking.wait_one(0),
                pg.outstanding_requests_count,
                pg.number_of_missing_pieces,
                pg.supports_fast_extension && !pg.allowed_fast_pieces.is_empty(),
            )
        };

        let is_downloading = atomic_status.load(std::sync::atomic::Ordering::Relaxed)
            == TorrentStatus::Downloading as u8;

        let is_magnet_bootstrap = context.lock_safe().pieces_info_hash.is_empty();

        // ── Magnet bootstrap ──────────────────────────────────────────────
        if is_magnet_bootstrap && is_downloading {
            if handle_magnet_bootstrap(peer_details, peer, net, context, manager).await {
                break;
            }
        }

        // ── Block requests ────────────────────────────────────────────────
        if !is_magnet_bootstrap && !post_bootstrap_announced {
            post_bootstrap_announced = true;
            // Send initial piece availability and Interested now that we know the piece layout
            let (bitfield, supports_fast, is_seed, is_empty, num_pieces) = {
                let ctx = context.lock_safe();
                let num = ctx.number_of_pieces;
                let seed = ctx.is_download_complete()
                    || (num > 0 && (0..num as u32).all(|p| ctx.is_piece_local(p)));
                let empty = num > 0 && (0..num as u32).all(|p| !ctx.is_piece_local(p));
                let pg = peer.lock_safe();
                (
                    ctx.bitfield.clone(),
                    pg.supports_fast_extension,
                    seed,
                    empty,
                    num,
                )
            };

            if num_pieces > 0 {
                if supports_fast {
                    if is_seed {
                        let _ = net.write_message(PeerMessage::HaveAll).await;
                    } else if is_empty {
                        let _ = net.write_message(PeerMessage::HaveNone).await;
                    } else if !bitfield.is_empty() {
                        let _ = net.write_message(PeerMessage::Bitfield(&bitfield)).await;
                    }
                } else if !bitfield.is_empty() {
                    let _ = net.write_message(PeerMessage::Bitfield(&bitfield)).await;
                }
            }

            let is_seed = {
                let ctx = context.lock_safe();
                ctx.status == TorrentStatus::Seeding || ctx.is_download_complete()
            };
            if !is_seed {
                let _ = net.write_message(PeerMessage::Interested).await;
                {
                    let mut pg = peer.lock_safe();
                    pg.am_interested = true;
                    pg.update_last_message_sent();
                }
            }
        }

        if !is_magnet_bootstrap && (peer_choking_set || can_request_fast) && is_downloading {
            if send_block_requests(
                peer_details,
                peer,
                net,
                context,
                manager,
                outstanding_requests_count,
                number_of_missing_pieces,
            )
            .await
            {
                break;
            }
        }

        // If download completed, we continue running in the loop to seed pieces to peers
    }
}

// ─── Entry point ─────────────────────────────────────────────────────────────

/// Establishes transport connection, performs handshakes, and executes the
/// read/write loop for a peer connection.
///
/// This is the top-level function spawned by the session for each peer.
/// Internally it delegates to:
/// - `perform_handshake` — socket connect, MSE, BitTorrent handshake, initial messages
/// - `run_peer_loop` — the message dispatch / PEX / request loop
/// - `handle_magnet_bootstrap` (inside the loop) — metadata piece exchange
/// - `send_block_requests` (inside the loop) — pipelined block requests
pub async fn handle_peer_session(
    peer_details: PeerDetails,
    context: Arc<Mutex<TorrentContext>>,
    manager: Option<Arc<Manager>>,
) {
    let info_hash = context.lock_safe().info_hash.clone();
    let local_peer_id = crate::peer_id::get();

    if let Some(ref mgr) = manager {
        if mgr.is_peer_dead(&peer_details.ip) {
            return;
        }
    }

    if context.lock_safe().is_peer_blacklisted(&peer_details.ip) {
        return;
    }

    let hs = match perform_handshake(
        &peer_details,
        &context,
        &manager,
        &info_hash,
        &local_peer_id,
    )
    .await
    {
        Ok(hs) => hs,
        Err(()) => return,
    };

    let HandshakeResult { peer, mut net, .. } = hs;

    {
        let ctx = context.lock_safe();
        if !ctx.add_peer(peer.clone()) {
            return;
        }
    }

    run_peer_loop(&peer_details, &peer, &mut net, &context, &manager).await;

    log_debug!(
        "[peer {}:{}] thread exiting",
        peer_details.ip,
        peer_details.port
    );
    {
        let mut ctx = context.lock_safe();
        {
            let pg = peer.lock_safe();
            for &(pn, bi, _) in &pg.reserved_blocks {
                ctx.release_block_request(pn, bi);
            }
        }
        if ctx.pieces_info_hash.is_empty() {
            ctx.requested_metadata_pieces.clear();
        }
        ctx.on_peer_disconnect(&peer_details.ip);
        ctx.remove_peer(&peer_details.ip);
    }
}
