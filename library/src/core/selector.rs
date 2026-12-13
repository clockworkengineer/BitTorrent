//! Piece selection strategy traits and implementations
//!
//! Provides the pluggable `PieceSelector` trait to customize piece selection
//! strategies (e.g. rarest-first vs. sequential download).

use crate::core::views::{PieceAvailabilityView, RemotePeerPieceView};

/// Pluggable piece selection strategy (ISP & DIP).
pub trait PieceSelector: core::fmt::Debug + Send + Sync {
    /// Selects the next piece index to request from the remote peer using segregated views.
    fn select_piece(
        &self,
        availability: &dyn PieceAvailabilityView,
        peer: &dyn RemotePeerPieceView,
    ) -> Option<u32>;
}

/// Rarest-First piece selection strategy (default).
#[derive(Debug, Clone, Copy)]
pub struct RarestFirstSelector;

impl PieceSelector for RarestFirstSelector {
    /// Selects the next piece index to request from the remote peer using the availability view's
    /// prioritized index (O(log N) priority queue on TorrentContext or linear scan on mocks).
    fn select_piece(
        &self,
        availability: &dyn PieceAvailabilityView,
        peer: &dyn RemotePeerPieceView,
    ) -> Option<u32> {
        availability.pop_rarest_piece(peer)
    }
}

/// Sequential piece selection strategy (ideal for media streaming).
#[derive(Debug, Clone, Copy)]
pub struct SequentialSelector;

impl PieceSelector for SequentialSelector {
    fn select_piece(
        &self,
        availability: &dyn PieceAvailabilityView,
        peer: &dyn RemotePeerPieceView,
    ) -> Option<u32> {
        (0..availability.number_of_pieces() as u32).find(|&piece| {
            availability.is_piece_wanted(piece)
                && !availability.is_piece_local(piece)
                && !availability.is_piece_verifying(piece)
                && peer.is_piece_on_remote_peer(piece)
        })
    }
}

/// Streaming piece selection strategy (ideal for media streaming / seekable reading).
///
/// Prioritizes pieces within a forward window around an atomic playback cursor (`cursor_piece`).
/// When selecting a piece to download:
/// 1. Prioritizes missing pieces in `[cursor .. cursor + lookahead_window)` that the remote peer possesses.
/// 2. If all pieces in the lookahead window are already local or unavailable from this peer,
///    checks pieces beyond the window (`[cursor + lookahead_window .. total_pieces)`),
///    then wraps around to (`[0 .. cursor)`).
#[derive(Debug, Clone)]
pub struct StreamingPieceSelector {
    cursor_piece: alloc::sync::Arc<core::sync::atomic::AtomicU32>,
    lookahead_window: u32,
}

impl StreamingPieceSelector {
    /// Creates a new `StreamingPieceSelector` with an atomic cursor and a lookahead window (in pieces).
    pub fn new(
        cursor_piece: alloc::sync::Arc<core::sync::atomic::AtomicU32>,
        lookahead_window: u32,
    ) -> Self {
        Self {
            cursor_piece,
            lookahead_window,
        }
    }

    /// Returns a reference to the atomic playback cursor piece index.
    pub fn cursor_piece(&self) -> &alloc::sync::Arc<core::sync::atomic::AtomicU32> {
        &self.cursor_piece
    }

    /// Sets or updates the playback cursor piece index.
    pub fn set_cursor_piece(&self, piece: u32) {
        self.cursor_piece
            .store(piece, core::sync::atomic::Ordering::Relaxed);
    }

    /// Returns the lookahead window size in pieces.
    pub fn lookahead_window(&self) -> u32 {
        self.lookahead_window
    }
}

impl PieceSelector for StreamingPieceSelector {
    fn select_piece(
        &self,
        availability: &dyn PieceAvailabilityView,
        peer: &dyn RemotePeerPieceView,
    ) -> Option<u32> {
        let cursor = self
            .cursor_piece
            .load(core::sync::atomic::Ordering::Relaxed);
        let total_pieces = availability.number_of_pieces() as u32;

        if total_pieces == 0 {
            return None;
        }

        let window_end = (cursor.saturating_add(self.lookahead_window)).min(total_pieces);

        // 1. Check lookahead window [cursor .. cursor + lookahead_window)
        for piece in cursor..window_end {
            if availability.is_piece_wanted(piece)
                && !availability.is_piece_local(piece)
                && !availability.is_piece_verifying(piece)
                && peer.is_piece_on_remote_peer(piece)
            {
                return Some(piece);
            }
        }

        // 2. Check remaining pieces from window_end to end of torrent
        for piece in window_end..total_pieces {
            if availability.is_piece_wanted(piece)
                && !availability.is_piece_local(piece)
                && !availability.is_piece_verifying(piece)
                && peer.is_piece_on_remote_peer(piece)
            {
                return Some(piece);
            }
        }

        // 3. Wrap around [0 .. cursor)
        for piece in 0..cursor.min(total_pieces) {
            if availability.is_piece_wanted(piece)
                && !availability.is_piece_local(piece)
                && !availability.is_piece_verifying(piece)
                && peer.is_piece_on_remote_peer(piece)
            {
                return Some(piece);
            }
        }

        None
    }
}

/// "Download First & Last Pieces First" selector decorator.
///
/// Prioritizes the first `edge_count` and last `edge_count` wanted pieces of the torrent
/// (ideal for instant media container header/index preview without full sequential mode),
/// then delegates all remaining pieces to the wrapped inner [`PieceSelector`] (e.g.
/// [`RarestFirstSelector`]).
#[derive(Debug)]
pub struct EdgePrioritySelector {
    edge_count: u32,
    inner: alloc::sync::Arc<dyn PieceSelector>,
}

impl EdgePrioritySelector {
    /// Creates a new `EdgePrioritySelector` prioritizing `edge_count` leading and trailing pieces.
    pub fn new(edge_count: u32, inner: alloc::sync::Arc<dyn PieceSelector>) -> Self {
        Self {
            edge_count: edge_count.max(1),
            inner,
        }
    }

    /// Creates an `EdgePrioritySelector` wrapping [`RarestFirstSelector`] with `edge_count = 2`.
    pub fn rarest_with_edges(edge_count: u32) -> Self {
        Self::new(edge_count, alloc::sync::Arc::new(RarestFirstSelector))
    }
}

impl PieceSelector for EdgePrioritySelector {
    fn select_piece(
        &self,
        availability: &dyn PieceAvailabilityView,
        peer: &dyn RemotePeerPieceView,
    ) -> Option<u32> {
        let total = availability.number_of_pieces() as u32;
        if total == 0 {
            return None;
        }
        let head_end = self.edge_count.min(total);
        for piece in 0..head_end {
            if availability.is_piece_wanted(piece)
                && !availability.is_piece_local(piece)
                && !availability.is_piece_verifying(piece)
                && peer.is_piece_on_remote_peer(piece)
            {
                return Some(piece);
            }
        }
        let tail_start = total.saturating_sub(self.edge_count);
        for piece in tail_start..total {
            if availability.is_piece_wanted(piece)
                && !availability.is_piece_local(piece)
                && !availability.is_piece_verifying(piece)
                && peer.is_piece_on_remote_peer(piece)
            {
                return Some(piece);
            }
        }
        self.inner.select_piece(availability, peer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockAvail {
        total: usize,
        local: alloc::vec::Vec<bool>,
    }
    impl PieceAvailabilityView for MockAvail {
        fn number_of_pieces(&self) -> usize {
            self.total
        }
        fn piece_length(&self, _piece: u32) -> u32 {
            16_384
        }
        fn peer_count_for_piece(&self, _piece: u32) -> usize {
            1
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
        fn pop_rarest_piece(&self, peer: &dyn RemotePeerPieceView) -> Option<u32> {
            (0..self.total as u32)
                .rev()
                .find(|&p| !self.is_piece_local(p) && peer.is_piece_on_remote_peer(p))
        }
    }

    struct AllPeer;
    impl RemotePeerPieceView for AllPeer {
        fn is_piece_on_remote_peer(&self, _piece: u32) -> bool {
            true
        }
    }

    #[test]
    fn test_edge_priority_selector_picks_first_and_last_before_middle() {
        let sel = EdgePrioritySelector::rarest_with_edges(2);
        let mut avail = MockAvail {
            total: 10,
            local: alloc::vec![false; 10],
        };
        assert_eq!(sel.select_piece(&avail, &AllPeer), Some(0));
        avail.local[0] = true;
        assert_eq!(sel.select_piece(&avail, &AllPeer), Some(1));
        avail.local[1] = true;
        assert_eq!(sel.select_piece(&avail, &AllPeer), Some(8));
        avail.local[8] = true;
        assert_eq!(sel.select_piece(&avail, &AllPeer), Some(9));
        avail.local[9] = true;
        // Now falls back to inner selector (mock pops highest remaining = 7)
        assert_eq!(sel.select_piece(&avail, &AllPeer), Some(7));
    }
}
