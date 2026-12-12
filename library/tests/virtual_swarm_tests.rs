//! VirtualSwarm In-Memory Multi-Peer Test Harness & Attributes Verification Tests
//!
//! Exercises:
//! - In-memory peer-to-peer BitTorrent wire transfer (`VirtualSwarm`) over `MockSocket`
//!   without OS sockets or disk I/O
//! - `CancellationToken` cooperative shutdown primitive
//! - `BitTorrentError::is_retryable()` and `BitTorrentError::is_security_violation()`
//! - `Peer::handle_peer_message_into` reusable action buffer
//! - `TorrentSessionBuilder` `.clock()`, `.entropy()`, and `.extension_registry()` DI
//! - `#![no_std]`-compatible `peer_id::parse_peer_client`

use bittorrent_rs::io_traits::{AsyncSocket, CancellationToken, EntropySource, MockMonotonicClock};
use bittorrent_rs::network::extension_handler::{ExtensionHandler, ExtensionRegistry};
use bittorrent_rs::network::peer::{Peer, PeerAction};
use bittorrent_rs::network::peer_message::PeerMessage;
use bittorrent_rs::network::peer_network::PeerNetwork;
use bittorrent_rs::network::webrtc::WebRtcSocketAdapter;
use bittorrent_rs::{BitTorrentError, MockSocket, Socket, TorrentSession, parse_peer_client};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Minimal in-memory virtual swarm connecting two peers via paired in-memory sockets.
struct VirtualSwarmPair {
    seeder_net: PeerNetwork,
    leecher_net: PeerNetwork,
}

impl VirtualSwarmPair {
    fn new() -> Self {
        let (seeder_sock, leecher_sock) = WebRtcSocketAdapter::create_pair("virtual-swarm");
        Self {
            seeder_net: PeerNetwork::new(Arc::new(Socket::WebRtc(seeder_sock))),
            leecher_net: PeerNetwork::new(Arc::new(Socket::WebRtc(leecher_sock))),
        }
    }
}

#[test]
fn test_virtual_swarm_in_memory_handshake_and_block_transfer() {
    let swarm = VirtualSwarmPair::new();
    let info_hash = [0x42u8; 20];
    let seeder_id = *b"-BT0400-SEEDER000001";
    let leecher_id = *b"-BT0400-LEECHER00001";
    let block_payload = vec![0xCDu8; 16_384];

    futures::executor::block_on(async {
        // 1. Handshake exchange over in-memory VirtualSwarm
        swarm
            .seeder_net
            .write_handshake(&info_hash, &seeder_id)
            .await
            .unwrap();
        swarm
            .leecher_net
            .write_handshake(&info_hash, &leecher_id)
            .await
            .unwrap();

        let (lh_ih, lh_pid, _) = swarm.leecher_net.read_handshake_arrays().await.unwrap();
        assert_eq!(lh_ih, info_hash);
        assert_eq!(lh_pid, seeder_id);
        let (sh_ih, sh_pid, _) = swarm.seeder_net.read_handshake_arrays().await.unwrap();
        assert_eq!(sh_ih, info_hash);
        assert_eq!(sh_pid, leecher_id);

        // 2. Seeder sends HaveAll -> Leecher sends Interested -> Seeder sends Unchoke -> Leecher Requests -> Seeder sends Piece
        swarm
            .seeder_net
            .write_message(PeerMessage::HaveAll)
            .await
            .unwrap();
        let mut buf = vec![0u8; 32 * 1024];
        assert_eq!(
            swarm.leecher_net.read_message(&mut buf).await.unwrap(),
            PeerMessage::HaveAll
        );

        swarm
            .leecher_net
            .write_message(PeerMessage::Request {
                index: 0,
                begin: 0,
                length: 16_384,
            })
            .await
            .unwrap();
        assert_eq!(
            swarm.seeder_net.read_message(&mut buf).await.unwrap(),
            PeerMessage::Request {
                index: 0,
                begin: 0,
                length: 16_384
            }
        );

        swarm
            .seeder_net
            .write_message(PeerMessage::Piece {
                index: 0,
                begin: 0,
                block: &block_payload,
            })
            .await
            .unwrap();
        match swarm.leecher_net.read_message(&mut buf).await.unwrap() {
            PeerMessage::Piece {
                index,
                begin,
                block,
            } => {
                assert_eq!(index, 0);
                assert_eq!(begin, 0);
                assert_eq!(block, block_payload.as_slice());
            }
            other => panic!("Expected Piece, got {:?}", other),
        }
    });

    // Cleanly close both sides so relay threads exit
    swarm.seeder_net.socket().close();
    swarm.leecher_net.socket().close();
}

#[test]
fn test_cancellation_token_and_error_predicates() {
    let token = CancellationToken::new();
    let clone = token.clone();
    assert!(!token.is_cancelled());
    assert!(!clone.is_cancelled());

    token.cancel();
    assert!(token.is_cancelled());
    assert!(clone.is_cancelled());

    // Error predicates
    assert!(
        BitTorrentError::Io(std::io::Error::new(std::io::ErrorKind::TimedOut, "timeout"))
            .is_retryable()
    );
    assert!(BitTorrentError::Tracker("503".into()).is_retryable());
    assert!(!BitTorrentError::SessionClosed.is_retryable());

    assert!(BitTorrentError::MessageTooLarge(999_999).is_security_violation());
    assert!(BitTorrentError::PieceHashMismatch(3).is_security_violation());
    assert!(
        BitTorrentError::ProtocolViolation {
            peer: "1.2.3.4".into(),
            reason: "bad".into()
        }
        .is_security_violation()
    );
    assert!(!BitTorrentError::SessionClosed.is_security_violation());
}

struct CountingExt(Arc<AtomicUsize>);
impl ExtensionHandler for CountingExt {
    fn name(&self) -> &'static str {
        "ut_custom_attr"
    }
    fn default_local_id(&self) -> Option<u8> {
        Some(9)
    }
    fn handle(
        &self,
        _peer: &mut Peer,
        _payload: &[u8],
        _tc: &mut bittorrent_rs::internals::TorrentContext,
        _actions: &mut Vec<PeerAction>,
    ) -> Result<(), BitTorrentError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct FixedEntropy;
impl EntropySource for FixedEntropy {
    fn fill_bytes(&self, dest: &mut [u8]) {
        dest.fill(0x5A);
    }
}

#[test]
fn test_builder_di_clock_entropy_extension_registry_and_reusable_actions() {
    let dir = std::env::temp_dir().join(format!("bt_attr_di_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let clock = Arc::new(MockMonotonicClock::new(42_000));
    let hits = Arc::new(AtomicUsize::new(0));
    let mut reg = ExtensionRegistry::with_defaults();
    reg.register(Arc::new(CountingExt(hits.clone())));

    let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=AttrTest";
    let session = TorrentSession::from_magnet(magnet, &dir)
        .clock(clock.clone())
        .entropy(Arc::new(FixedEntropy))
        .extension_registry(Arc::new(reg))
        .build()
        .unwrap();

    let ctx_arc = session.context();
    {
        let mut ctx = ctx_arc.lock().unwrap();
        assert_eq!(ctx.config.clock.now_us(), 42_000);

        let (sock, _tx, _rx) = MockSocket::new();
        let mut peer =
            Peer::new_with_socket("198.51.100.5".into(), 6881, Arc::new(Socket::Mock(sock)));
        peer.extension_ids.insert("ut_custom_attr".into(), 9);

        let mut reusable_actions = Vec::with_capacity(4);
        peer.handle_peer_message_into(
            PeerMessage::Extended {
                ext_id: 9,
                payload: b"d1:ai1ee",
            },
            &mut ctx,
            &mut reusable_actions,
        )
        .unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    assert!(parse_peer_client(b"-qB4600-123456789012").contains("qBittorrent"));
    let _ = std::fs::remove_dir_all(&dir);
}
