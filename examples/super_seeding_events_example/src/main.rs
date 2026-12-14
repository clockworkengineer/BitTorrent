//! Super-Seeding (BEP 16), Events, Custom Piece Selectors & Peer ID Identification Example
//!
//! Demonstrates:
//! - `EdgePrioritySelector` ("Download First & Last Pieces First")
//! - `EventBroadcaster` / `SessionEvent` pub-sub event bus
//! - `PolicyChokingStrategy` with `BitTyrantPolicy` and `StandardTitForTatPolicy`
//! - `parse_peer_client` decoding Azureus, Shadow, and vendor peer IDs
//! - `TorrentSessionBuilder` configured with `super_seeding(true)`

use bittorrent_rs::{
    BitTyrantPolicy, EdgePrioritySelector, EventBroadcaster, PieceSelector, PolicyChokingStrategy,
    SessionConfig, SessionEvent, StandardTitForTatPolicy,
    core::views::{PieceAvailabilityView, RemotePeerPieceView},
    network::peer_id::parse_peer_client,
};
use std::sync::Arc;

struct DemoAvailability {
    total: usize,
    local: Vec<bool>,
}

impl PieceAvailabilityView for DemoAvailability {
    fn number_of_pieces(&self) -> usize {
        self.total
    }
    fn piece_length(&self, _piece: u32) -> u32 {
        32_768
    }
    fn is_piece_local(&self, piece: u32) -> bool {
        self.local.get(piece as usize).copied().unwrap_or(false)
    }
    fn is_piece_wanted(&self, _piece: u32) -> bool {
        true
    }
    fn is_piece_verifying(&self, _piece: u32) -> bool {
        false
    }
    fn peer_count_for_piece(&self, _piece: u32) -> usize {
        1
    }
    fn pop_rarest_piece(&self, peer: &dyn RemotePeerPieceView) -> Option<u32> {
        (0..self.total as u32).find(|&p| !self.is_piece_local(p) && peer.is_piece_on_remote_peer(p))
    }
}

struct FullSeedPeer;
impl RemotePeerPieceView for FullSeedPeer {
    fn is_piece_on_remote_peer(&self, _piece: u32) -> bool {
        true
    }
}

fn main() {
    println!("=== Super-Seeding, Events, Selectors & Peer ID Example ===\n");

    // 1. EdgePrioritySelector ("Download First & Last Pieces First")
    let selector = EdgePrioritySelector::rarest_with_edges(2);
    let mut avail = DemoAvailability {
        total: 10,
        local: vec![false; 10],
    };
    let mut order = Vec::new();
    while let Some(piece) = selector.select_piece(&avail, &FullSeedPeer) {
        order.push(piece);
        avail.local[piece as usize] = true;
    }
    println!("[1] EdgePrioritySelector(edge_count=2) download order for 10 pieces:");
    println!("    {:?}\n", order);

    // 2. EventBroadcaster / SessionEvent pub-sub
    let bus = EventBroadcaster::new();
    let rx = bus.subscribe();
    bus.emit(SessionEvent::PieceCompleted {
        piece_index: 0,
        total_completed: 1,
        total_pieces: 10,
    });
    bus.emit(SessionEvent::PeerConnected {
        addr: "203.0.113.10:51413".into(),
        client: "qBittorrent 4.6.5".into(),
    });
    println!("[2] SessionEvent stream received:");
    while let Ok(ev) = rx.try_recv() {
        println!("    {:?}", ev);
    }
    println!();

    // 3. Pluggable Choking Policies + BEP 16 Super-Seeding config
    let mut cfg = SessionConfig::default();
    cfg.super_seeding = true;
    cfg.choking_strategy = Arc::new(PolicyChokingStrategy::new(Arc::new(
        BitTyrantPolicy::default(),
    )));
    let _standard_strategy =
        PolicyChokingStrategy::new(Arc::new(StandardTitForTatPolicy::default()));
    println!(
        "[3] SessionConfig ready: super_seeding={}, choking=BitTyrantPolicy\n",
        cfg.super_seeding
    );

    // 4. Peer Client Software Identification (`parse_peer_client`)
    println!("[4] Decoding BitTorrent Peer IDs:");
    for raw in [
        b"-qB4650-xxxxxxxxxxxx",
        b"-TR4050-xxxxxxxxxxxx",
        b"-UT3550-xxxxxxxxxxxx",
        b"-DE2110-xxxxxxxxxxxx",
        b"-BT0400-xxxxxxxxxxxx",
    ] {
        println!(
            "    {} -> {}",
            String::from_utf8_lossy(raw),
            parse_peer_client(raw)
        );
    }
}
