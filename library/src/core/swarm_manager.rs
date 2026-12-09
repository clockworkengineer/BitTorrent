//! Swarm topology, peer connections, and choking state manager (SRP & ISP).
//!
//! Encapsulates connected peer mappings, swarm capacity ceilings, reputation scoring,
//! super-seeding distribution state, and round-trip latency profiling.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use std::collections::HashMap;
use std::sync::{Mutex, RwLock};

use crate::core::super_seeding::SuperSeedingState;
use crate::core::views::{PeerSnapshot, SwarmView};
use crate::network::latency_profiler::SwarmLatencyProfiler;
use crate::network::tracker::PeerDetails;
use crate::peer::Peer;
use crate::utils::util::{LockExt, RwLockExt};

/// Manages active peer connections, swarm admission limits, and peer reputation scoring.
pub struct SwarmManager {
    /// Active peer connections indexed by IP/identifier string.
    pub peer_swarm: Arc<RwLock<HashMap<String, Arc<Mutex<Peer>>>>>,
    /// Upper limit on simultaneously connected peers in this swarm.
    pub maximum_swarm_size: usize,
    /// Malicious or protocol-violating peer scores indexed by peer IP.
    pub bad_peer_scores: Mutex<HashMap<String, usize>>,
    /// Temporarily banned peer IPs mapped to ban expiry timestamp.
    pub banned_ips: Mutex<HashMap<String, std::time::Instant>>,
    /// BEP 16 super-seeding distribution and piece suggestion state.
    pub super_seeding: SuperSeedingState,
    /// Queue of disconnected peers ready to be advertised in outgoing PEX messages.
    pub pex_dropped_peers: Mutex<Vec<PeerDetails>>,
    /// Latency profiler tracking smoothed RTT and ECT per peer endpoint.
    pub latency_profiler: Mutex<SwarmLatencyProfiler>,
}

impl SwarmManager {
    /// Creates a new `SwarmManager` with the specified maximum swarm capacity.
    pub fn new(maximum_swarm_size: usize) -> Self {
        Self {
            peer_swarm: Arc::new(RwLock::new(HashMap::new())),
            maximum_swarm_size,
            bad_peer_scores: Mutex::new(HashMap::new()),
            banned_ips: Mutex::new(HashMap::new()),
            super_seeding: SuperSeedingState::default(),
            pex_dropped_peers: Mutex::new(Vec::new()),
            latency_profiler: Mutex::new(SwarmLatencyProfiler::new()),
        }
    }

    /// Attempts to insert an active peer into the swarm. Returns `false` if the peer is banned or the swarm is full.
    pub fn insert_peer(&self, ip: String, peer: Arc<Mutex<Peer>>) -> bool {
        if self.is_ip_banned(&ip) {
            return false;
        }
        let mut swarm = self.peer_swarm.write_safe();
        if swarm.len() >= self.maximum_swarm_size && !swarm.contains_key(&ip) {
            return false;
        }
        swarm.insert(ip, peer);
        true
    }

    /// Removes a peer from the active swarm, returning its handle if it was connected.
    pub fn remove_peer(&self, ip: &str) -> Option<Arc<Mutex<Peer>>> {
        let mut swarm = self.peer_swarm.write_safe();
        swarm.remove(ip)
    }

    /// Retrieves an `Arc` handle to a connected peer by IP or ID.
    pub fn get_peer(&self, ip: &str) -> Option<Arc<Mutex<Peer>>> {
        let swarm = self.peer_swarm.read_safe();
        swarm.get(ip).cloned()
    }

    /// Returns `true` if a peer with the given IP is currently connected.
    pub fn has_peer(&self, ip: &str) -> bool {
        let swarm = self.peer_swarm.read_safe();
        swarm.contains_key(ip)
    }

    /// Returns the number of currently connected peers in the swarm.
    pub fn connected_peers_count(&self) -> usize {
        let swarm = self.peer_swarm.read_safe();
        swarm.len()
    }

    /// Temporarily bans an IP address from joining the swarm for `duration`.
    pub fn ban_ip(&self, ip: &str, duration: std::time::Duration) {
        const MAX_BANNED_IPS: usize = 10_000;
        let now = std::time::Instant::now();
        let mut banned = self.banned_ips.lock_safe();
        if banned.len() >= MAX_BANNED_IPS {
            banned.retain(|_, expiry| *expiry > now);
            if banned.len() >= MAX_BANNED_IPS {
                return;
            }
        }
        banned.insert(ip.to_string(), now + duration);
    }

    /// Returns `true` if `ip` is currently banned from the swarm.
    pub fn is_ip_banned(&self, ip: &str) -> bool {
        let now = std::time::Instant::now();
        let mut banned = self.banned_ips.lock_safe();
        match banned.get(ip) {
            Some(&expiry) if expiry > now => true,
            Some(_) => {
                banned.remove(ip);
                false
            }
            None => false,
        }
    }

    /// Records a protocol violation score for an offending peer and returns their updated penalty count.
    /// Automatically bans the IP for 15 minutes once strikes reach 5.
    pub fn record_bad_peer(&self, ip: &str) -> usize {
        const MAX_TRACKED_SCORES: usize = 10_000;
        const AUTO_BAN_THRESHOLD: usize = 5;
        let new_score = {
            let mut scores = self.bad_peer_scores.lock_safe();
            if !scores.contains_key(ip) && scores.len() >= MAX_TRACKED_SCORES {
                return AUTO_BAN_THRESHOLD;
            }
            let entry = scores.entry(ip.to_string()).or_insert(0);
            *entry = entry.saturating_add(1);
            *entry
        };
        if new_score >= AUTO_BAN_THRESHOLD {
            self.ban_ip(ip, std::time::Duration::from_secs(15 * 60));
        }
        new_score
    }

    /// Checks if a peer has exceeded the bad peer infraction threshold.
    pub fn is_bad_peer(&self, ip: &str, threshold: usize) -> bool {
        let scores = self.bad_peer_scores.lock_safe();
        scores.get(ip).copied().unwrap_or(0) >= threshold
    }

    /// Clears all connected peers, reputation scores, and bans.
    pub fn clear(&self) {
        let mut swarm = self.peer_swarm.write_safe();
        swarm.clear();
        let mut scores = self.bad_peer_scores.lock_safe();
        scores.clear();
        let mut banned = self.banned_ips.lock_safe();
        banned.clear();
    }

    /// Enqueues a peer to be broadcasted as dropped in the next BEP 11 PEX frame.
    pub fn queue_pex_dropped(&self, peer: PeerDetails) {
        let mut guard = self.pex_dropped_peers.lock_safe();
        guard.push(peer);
    }

    /// Drains all currently queued PEX dropped peers.
    pub fn drain_pex_dropped(&self) -> Vec<PeerDetails> {
        let mut guard = self.pex_dropped_peers.lock_safe();
        std::mem::take(&mut *guard)
    }

    /// Generates point-in-time snapshots of all currently connected peers.
    pub fn peer_snapshots(&self) -> Vec<PeerSnapshot> {
        let swarm = self.peer_swarm.read_safe();
        let mut snapshots = Vec::with_capacity(swarm.len());
        for (ip, peer_arc) in swarm.iter() {
            let p = peer_arc.lock_safe();
            snapshots.push(PeerSnapshot {
                ip: ip.clone(),
                port: p.port,
                am_choking: p.am_choking,
                am_interested: p.am_interested,
                peer_choking: p.peer_choking.wait_one(0),
                peer_interested: p.peer_interested,
                download_rate: p.rolling_download_rate,
                upload_rate: p.rolling_upload_rate,
            });
        }
        snapshots
    }
}

impl SwarmView for SwarmManager {
    fn connected_peers_count(&self) -> usize {
        self.connected_peers_count()
    }

    fn unchoked_peers_count(&self) -> usize {
        let swarm = self.peer_swarm.read_safe();
        let mut count = 0;
        for peer_arc in swarm.values() {
            let p = peer_arc.lock_safe();
            if !p.peer_choking.wait_one(0) {
                count += 1;
            }
        }
        count
    }

    fn for_each_peer(&self, f: &mut dyn FnMut(&str, &PeerSnapshot)) {
        let snapshots = self.peer_snapshots();
        for snapshot in &snapshots {
            f(&snapshot.ip, snapshot);
        }
    }
}
