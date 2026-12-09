//! Distributed Hash Table (DHT) peer discovery
//!
//! Implements the Kademlia-based Mainline DHT (BEP 5) protocol over UDP, allowing
//! peers to discover routing table contacts and lookup torrent peer addresses without a tracker.
//!
//! # Example
//!
//! ```no_run
//! use bittorrent_rs::Dht;
//! use std::sync::mpsc::channel;
//!
//! # fn run() -> Result<(), Box<dyn std::error::Error>> {
//! // Create a new DHT node bound to port 6881
//! let dht = Dht::new(6881)?;
//!
//! // Start the background listener thread
//! dht.start()?;
//!
//! // Perform bootstrapping from common routers
//! dht.bootstrap();
//!
//! // Search for peers seeding/downloading a specific info hash
//! let (tx, rx) = channel();
//! dht.lookup_peers([0u8; 20], tx);
//! # Ok(())
//! # }
//! ```

use crate::bencode::{BNode, Bencode};
use crate::error::BitTorrentError;
use crate::tracker::PeerDetails;
use crate::utils::util::LockExt;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use sha1::Digest;
use std::net::{ToSocketAddrs, UdpSocket};
use std::sync::{
    Arc, Mutex,
    mpsc::{Sender, channel},
};
use std::thread;
use std::time::{Duration, Instant};

/// Per-IP sliding-window query rate limiter to mitigate DHT UDP query flooding and amplification.
pub struct DhtRateLimiter {
    window: Duration,
    max_queries_per_window: usize,
    max_tracked_ips: usize,
    counters: std::collections::HashMap<std::net::IpAddr, (Instant, usize)>,
}

impl DhtRateLimiter {
    pub fn new(window: Duration, max_queries_per_window: usize) -> Self {
        Self {
            window,
            max_queries_per_window,
            max_tracked_ips: 10_000,
            counters: std::collections::HashMap::new(),
        }
    }

    /// Returns `true` if a query from `ip` is permitted within the rate limit, `false` if throttled.
    pub fn allow(&mut self, ip: std::net::IpAddr) -> bool {
        let now = Instant::now();
        if self.counters.len() >= self.max_tracked_ips && !self.counters.contains_key(&ip) {
            let win = self.window;
            self.counters.retain(|_, (ts, _)| now.duration_since(*ts) < win);
            if self.counters.len() >= self.max_tracked_ips {
                return false;
            }
        }
        let entry = self.counters.entry(ip).or_insert((now, 0));
        if now.duration_since(entry.0) >= self.window {
            *entry = (now, 1);
            true
        } else if entry.1 < self.max_queries_per_window {
            entry.1 += 1;
            true
        } else {
            false
        }
    }
}

pub type NodeId = [u8; 20];

#[derive(Clone, Debug, PartialEq)]
pub struct DhtNode {
    pub id: NodeId,
    pub ip: String,
    pub port: u16,
}

/// Computes the XOR distance between two Node IDs.
pub fn xor_distance(a: &NodeId, b: &NodeId) -> [u8; 20] {
    let mut dist = [0u8; 20];
    for i in 0..20 {
        dist[i] = a[i] ^ b[i];
    }
    dist
}

/// Counts leading zeros of the XOR distance between two Node IDs.
pub fn count_leading_zeros(a: &NodeId, b: &NodeId) -> usize {
    let mut zeros = 0;
    for i in 0..20 {
        let x = a[i] ^ b[i];
        if x == 0 {
            zeros += 8;
        } else {
            zeros += x.leading_zeros() as usize;
            break;
        }
    }
    zeros
}

/// Kademlia Routing Table grouping nodes into 160 buckets.
#[derive(Debug)]
pub struct RoutingTable {
    pub local_id: NodeId,
    pub buckets: Vec<Vec<DhtNode>>,
}

impl RoutingTable {
    pub fn new(local_id: NodeId) -> Self {
        let mut buckets = Vec::with_capacity(160);
        for _ in 0..160 {
            buckets.push(Vec::new());
        }
        RoutingTable { local_id, buckets }
    }

    /// Adds a node to the routing table.
    pub fn add_node(&mut self, node: DhtNode) {
        if node.id == self.local_id {
            return;
        }
        let bucket_idx = count_leading_zeros(&self.local_id, &node.id).min(159);
        let bucket = &mut self.buckets[bucket_idx];

        if let Some(pos) = bucket.iter().position(|n| n.id == node.id) {
            // Update node position to mark it as recently active
            let active_node = bucket.remove(pos);
            bucket.push(active_node);
        } else if bucket.len() < 8 {
            bucket.push(node);
        }
    }

    /// Returns the closest nodes to a target ID.
    pub fn closest_nodes(&self, target: &NodeId, count: usize) -> Vec<DhtNode> {
        let mut all_nodes = Vec::new();
        for bucket in &self.buckets {
            for node in bucket {
                all_nodes.push(node.clone());
            }
        }

        all_nodes.sort_by(|a, b| {
            let dist_a = xor_distance(&a.id, target);
            let dist_b = xor_distance(&b.id, target);
            dist_a.cmp(&dist_b)
        });

        all_nodes.truncate(count);
        all_nodes
    }
}

// --- KRPC Bencode serialization helpers ---
fn encode_dict_start(out: &mut Vec<u8>) {
    out.push(b'd');
}
fn encode_dict_end(out: &mut Vec<u8>) {
    out.push(b'e');
}
fn encode_string(key: &str, out: &mut Vec<u8>) {
    out.extend_from_slice(format!("{}:{}", key.len(), key).as_bytes());
}
fn encode_bytes(bytes: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(format!("{}:", bytes.len()).as_bytes());
    out.extend_from_slice(bytes);
}

pub struct Dht {
    pub node_id: NodeId,
    pub socket: UdpSocket,
    pub routing_table: Arc<Mutex<RoutingTable>>,
    pub outstanding_queries: Arc<Mutex<BTreeMap<Vec<u8>, Sender<Vec<u8>>>>>,
    pub peer_cache: Arc<Mutex<BTreeMap<NodeId, Vec<(String, u16)>>>>,
    pub token_salt: u32,
    running: Arc<Mutex<bool>>,
}

impl Dht {
    pub fn new(port: u16) -> Result<Self, BitTorrentError> {
        let socket = UdpSocket::bind(format!("0.0.0.0:{}", port))
            .or_else(|_| UdpSocket::bind("0.0.0.0:0"))
            .map_err(BitTorrentError::Io)?;

        socket
            .set_read_timeout(Some(Duration::from_millis(500)))
            .map_err(BitTorrentError::Io)?;

        let mut node_id = [0u8; 20];
        for i in 0..20 {
            node_id[i] = rand::random();
        }

        let token_salt = rand::random::<u32>();

        Ok(Dht {
            node_id,
            socket,
            routing_table: Arc::new(Mutex::new(RoutingTable::new(node_id))),
            outstanding_queries: Arc::new(Mutex::new(BTreeMap::new())),
            peer_cache: Arc::new(Mutex::new(BTreeMap::new())),
            token_salt,
            running: Arc::new(Mutex::new(false)),
        })
    }

    /// Encodes a compact peer list element.
    fn encode_compact_peers(peers: &[(String, u16)]) -> Vec<Vec<u8>> {
        let mut result = Vec::new();
        for (ip, port) in peers {
            if let Ok(ip_addr) = ip.parse::<std::net::Ipv4Addr>() {
                let mut peer_bytes = Vec::new();
                peer_bytes.extend_from_slice(&ip_addr.octets());
                peer_bytes.extend_from_slice(&port.to_be_bytes());
                result.push(peer_bytes);
            } else if let Ok(ip_addr) = ip.parse::<std::net::Ipv6Addr>() {
                let mut peer_bytes = Vec::new();
                peer_bytes.extend_from_slice(&ip_addr.octets());
                peer_bytes.extend_from_slice(&port.to_be_bytes());
                result.push(peer_bytes);
            }
        }
        result
    }

    /// Starts the background UDP socket listener thread.
    pub fn start(&self) -> Result<(), BitTorrentError> {
        let mut running_guard = self.running.lock_safe();
        if *running_guard {
            return Ok(());
        }
        *running_guard = true;

        let socket = self.socket.try_clone().map_err(BitTorrentError::Io)?;
        let routing_table = self.routing_table.clone();
        let peer_cache = self.peer_cache.clone();
        let token_salt = self.token_salt;
        let local_id = self.node_id;
        let outstanding_queries = self.outstanding_queries.clone();
        let running = self.running.clone();

        thread::spawn(move || {
            let mut buf = vec![0u8; 2048];
            let mut rate_limiter = DhtRateLimiter::new(Duration::from_secs(1), 20);
            while *running.lock_safe() {
                match socket.recv_from(&mut buf) {
                    Ok((n, src_addr)) => {
                        if let Ok(bnode) = Bencode::decode(&buf[..n]) {
                            let msg_type = bnode.dict_get(b"y").and_then(|n| n.as_string());
                            let tid = bnode.dict_get(b"t").and_then(|n| n.as_string());

                            if let (Some(y), Some(t)) = (msg_type, tid) {
                                // Drop oversized transaction IDs (> 32 bytes) to prevent UDP reflection/amplification (CVE-2015-5224)
                                if t.is_empty() || t.len() > 32 {
                                    continue;
                                }
                                if y == b"q" {
                                    if !rate_limiter.allow(src_addr.ip()) {
                                        continue;
                                    }
                                    // Handle incoming query requests
                                    let query = bnode.dict_get(b"q").and_then(|n| n.as_string());
                                    let args = bnode.dict_get(b"a");
                                    if let (Some(q), Some(a)) = (query, args) {
                                        let sender_id =
                                            a.dict_get(b"id").and_then(|n| n.as_string());
                                        if let Some(s_id) = sender_id {
                                            let mut id = [0u8; 20];
                                            if s_id.len() == 20 {
                                                id.copy_from_slice(s_id);
                                                routing_table.lock_safe().add_node(DhtNode {
                                                    id,
                                                    ip: src_addr.ip().to_string(),
                                                    port: src_addr.port(),
                                                });
                                            }
                                        }

                                        let mut reply = Vec::new();
                                        encode_dict_start(&mut reply);
                                        // r: response payload
                                        encode_string("r", &mut reply);
                                        encode_dict_start(&mut reply);

                                        if q == b"ping" {
                                            encode_string("id", &mut reply);
                                            encode_bytes(&local_id, &mut reply);
                                            encode_dict_end(&mut reply); // end r

                                            // t: tid
                                            encode_string("t", &mut reply);
                                            encode_bytes(t, &mut reply);
                                            // y: "r"
                                            encode_string("y", &mut reply);
                                            encode_string("r", &mut reply);
                                            encode_dict_end(&mut reply);

                                            let _ = socket.send_to(&reply, src_addr);
                                        } else if q == b"find_node" {
                                            let target_id_bytes =
                                                a.dict_get(b"target").and_then(|n| n.as_string());
                                            if let Some(target_bytes) = target_id_bytes {
                                                if target_bytes.len() != 20 {
                                                    continue;
                                                }
                                                let mut target = [0u8; 20];
                                                target.copy_from_slice(target_bytes);
                                                let closest = routing_table
                                                    .lock_safe()
                                                    .closest_nodes(&target, 8);
                                                let mut compact_nodes = Vec::new();
                                                for node in closest {
                                                    compact_nodes.extend_from_slice(&node.id);
                                                    if let Ok(ip_addr) =
                                                        node.ip.parse::<std::net::Ipv4Addr>()
                                                    {
                                                        compact_nodes
                                                            .extend_from_slice(&ip_addr.octets());
                                                    } else {
                                                        compact_nodes
                                                            .extend_from_slice(&[0, 0, 0, 0]);
                                                    }
                                                    compact_nodes.extend_from_slice(
                                                        &node.port.to_be_bytes(),
                                                    );
                                                }

                                                encode_string("id", &mut reply);
                                                encode_bytes(&local_id, &mut reply);
                                                encode_string("nodes", &mut reply);
                                                encode_bytes(&compact_nodes, &mut reply);
                                                encode_dict_end(&mut reply); // end r

                                                encode_string("t", &mut reply);
                                                encode_bytes(t, &mut reply);
                                                encode_string("y", &mut reply);
                                                encode_string("r", &mut reply);
                                                encode_dict_end(&mut reply);

                                                let _ = socket.send_to(&reply, src_addr);
                                            }
                                        } else if q == b"get_peers" {
                                            let ih_bytes = a
                                                .dict_get(b"info_hash")
                                                .and_then(|n| n.as_string());
                                            if let Some(ih) = ih_bytes {
                                                if ih.len() != 20 {
                                                    continue;
                                                }
                                                let mut target = [0u8; 20];
                                                target.copy_from_slice(ih);

                                                // Generate token
                                                let token = {
                                                    let mut hasher = sha1::Sha1::default();
                                                    hasher.update(
                                                        src_addr.ip().to_string().as_bytes(),
                                                    );
                                                    hasher.update(&token_salt.to_be_bytes());
                                                    hasher.finalize().to_vec()
                                                };

                                                encode_string("id", &mut reply);
                                                encode_bytes(&local_id, &mut reply);

                                                let cached_peers =
                                                    peer_cache.lock_safe().get(&target).cloned();
                                                if let Some(peers) = cached_peers {
                                                    encode_string("token", &mut reply);
                                                    encode_bytes(&token, &mut reply);
                                                    encode_string("values", &mut reply);
                                                    // Encode compact peers list
                                                    let compact =
                                                        Self::encode_compact_peers(&peers);
                                                    reply.push(b'l');
                                                    for item in compact {
                                                        encode_bytes(&item, &mut reply);
                                                    }
                                                    reply.push(b'e');
                                                } else {
                                                    let closest = routing_table
                                                        .lock_safe()
                                                        .closest_nodes(&target, 8);
                                                    let mut compact_nodes = Vec::new();
                                                    for node in closest {
                                                        compact_nodes.extend_from_slice(&node.id);
                                                        if let Ok(ip_addr) =
                                                            node.ip.parse::<std::net::Ipv4Addr>()
                                                        {
                                                            compact_nodes.extend_from_slice(
                                                                &ip_addr.octets(),
                                                            );
                                                        } else {
                                                            compact_nodes
                                                                .extend_from_slice(&[0, 0, 0, 0]);
                                                        }
                                                        compact_nodes.extend_from_slice(
                                                            &node.port.to_be_bytes(),
                                                        );
                                                    }
                                                    encode_string("nodes", &mut reply);
                                                    encode_bytes(&compact_nodes, &mut reply);
                                                    encode_string("token", &mut reply);
                                                    encode_bytes(&token, &mut reply);
                                                }
                                                encode_dict_end(&mut reply); // end r

                                                encode_string("t", &mut reply);
                                                encode_bytes(t, &mut reply);
                                                encode_string("y", &mut reply);
                                                encode_string("r", &mut reply);
                                                encode_dict_end(&mut reply);

                                                let _ = socket.send_to(&reply, src_addr);
                                            }
                                        } else if q == b"announce_peer" {
                                            let ih_bytes = a
                                                .dict_get(b"info_hash")
                                                .and_then(|n| n.as_string());
                                            let port_node = a
                                                .dict_get(b"port")
                                                .and_then(|n| n.as_number_bytes());
                                            let token_bytes =
                                                a.dict_get(b"token").and_then(|n| n.as_string());

                                            if let (Some(ih), Some(p_bytes), Some(tok)) =
                                                (ih_bytes, port_node, token_bytes)
                                            {
                                                let p_str = String::from_utf8_lossy(p_bytes);
                                                let port = p_str.parse::<u16>().unwrap_or(0);
                                                let expected_token = {
                                                    let mut hasher = sha1::Sha1::default();
                                                    hasher.update(
                                                        src_addr.ip().to_string().as_bytes(),
                                                    );
                                                    hasher.update(&token_salt.to_be_bytes());
                                                    hasher.finalize().to_vec()
                                                };

                                                if tok == expected_token.as_slice()
                                                    && port > 0
                                                    && ih.len() == 20
                                                {
                                                    const MAX_DHT_TRACKED_HASHES: usize = 10_000;
                                                    const MAX_DHT_PEERS_PER_HASH: usize = 200;
                                                    let mut target = [0u8; 20];
                                                    target.copy_from_slice(ih);
                                                    let mut cache = peer_cache.lock_safe();
                                                    if cache.contains_key(&target)
                                                        || cache.len() < MAX_DHT_TRACKED_HASHES
                                                    {
                                                        let list = cache
                                                            .entry(target)
                                                            .or_insert_with(Vec::new);
                                                        let ip = src_addr.ip().to_string();
                                                        if list.len() < MAX_DHT_PEERS_PER_HASH
                                                            && !list.iter().any(
                                                                |(existing_ip, existing_port)| {
                                                                    *existing_ip == ip
                                                                        && *existing_port == port
                                                                },
                                                            )
                                                        {
                                                            list.push((ip, port));
                                                        }
                                                    }
                                                }

                                                encode_string("id", &mut reply);
                                                encode_bytes(&local_id, &mut reply);
                                                encode_dict_end(&mut reply); // end r

                                                encode_string("t", &mut reply);
                                                encode_bytes(t, &mut reply);
                                                encode_string("y", &mut reply);
                                                encode_string("r", &mut reply);
                                                encode_dict_end(&mut reply);

                                                let _ = socket.send_to(&reply, src_addr);
                                            }
                                        }
                                    }
                                } else if y == b"r" {
                                    // Parse nodes from any incoming response to learn active DHT nodes
                                    if let Some(r_node) = bnode.dict_get(b"r") {
                                        if let Some(s_id) =
                                            r_node.dict_get(b"id").and_then(|n| n.as_string())
                                        {
                                            if s_id.len() == 20 {
                                                let mut id = [0u8; 20];
                                                id.copy_from_slice(s_id);
                                                routing_table.lock_safe().add_node(DhtNode {
                                                    id,
                                                    ip: src_addr.ip().to_string(),
                                                    port: src_addr.port(),
                                                });
                                            }
                                        }
                                        if let Some(nodes_bytes) =
                                            r_node.dict_get(b"nodes").and_then(|n| n.as_string())
                                        {
                                            let nodes = parse_compact_nodes_slice(nodes_bytes);
                                            let mut rt = routing_table.lock_safe();
                                            for node in nodes {
                                                rt.add_node(node);
                                            }
                                        }
                                        if let Some(nodes6_bytes) =
                                            r_node.dict_get(b"nodes6").and_then(|n| n.as_string())
                                        {
                                            let nodes6 =
                                                parse_compact_ipv6_nodes_slice(nodes6_bytes);
                                            let mut rt = routing_table.lock_safe();
                                            for node in nodes6 {
                                                rt.add_node(node);
                                            }
                                        }
                                    }

                                    // Match incoming response to outstanding query
                                    let mut queries = outstanding_queries.lock_safe();
                                    if let Some(sender) = queries.remove(t) {
                                        let _ = sender.send(buf[..n].to_vec());
                                    }
                                }
                            }
                        }
                    }
                    Err(ref err)
                        if err.kind() == std::io::ErrorKind::WouldBlock
                            || err.kind() == std::io::ErrorKind::TimedOut
                            || err.kind() == std::io::ErrorKind::ConnectionReset
                            || err.raw_os_error() == Some(10054) =>
                    {
                        // Periodic socket check or Windows WSAECONNRESET (10054) on ICMP unreachable
                    }
                    Err(_) => {
                        if !*running.lock_safe() {
                            break;
                        }
                    }
                }
            }
        });

        Ok(())
    }

    /// Stops the background listener thread.
    pub fn stop(&self) {
        *self.running.lock_safe() = false;
    }

    /// Performs bootstrap seeding from common routers.
    pub fn bootstrap(&self) {
        let routers = vec![
            "router.bittorrent.com:6881",
            "router.utorrent.com:6881",
            "dht.transmissionbt.com:6881",
            "dht.libtorrent.org:25401",
        ];

        let local_id = self.node_id;
        for router in routers {
            let mut out = Vec::new();
            encode_dict_start(&mut out);
            encode_string("a", &mut out);
            encode_dict_start(&mut out);
            encode_string("id", &mut out);
            encode_bytes(&local_id, &mut out);
            encode_string("target", &mut out);
            encode_bytes(&local_id, &mut out);
            encode_dict_end(&mut out);

            encode_string("q", &mut out);
            encode_string("find_node", &mut out);

            let tid = vec![1, 2];
            encode_string("t", &mut out);
            encode_bytes(&tid, &mut out);

            encode_string("y", &mut out);
            encode_string("q", &mut out);
            encode_dict_end(&mut out);

            // Seed bootstrap nodes asynchronously
            let Ok(socket) = self.socket.try_clone() else {
                continue;
            };
            let addr_str = router.to_string();
            thread::spawn(move || {
                if let Ok(mut resolved) = addr_str.to_socket_addrs() {
                    if let Some(addr) = resolved.next() {
                        let _ = socket.send_to(&out, addr);
                    }
                }
            });
        }
    }

    /// Recursively queries nodes closer to a target info_hash to discover active peers.
    pub fn lookup_peers(&self, info_hash: NodeId, peer_sender: Sender<PeerDetails>) {
        let routing_table = self.routing_table.clone();
        let Ok(socket_clone) = self.socket.try_clone() else {
            return;
        };
        let local_id = self.node_id;
        let outstanding_queries = self.outstanding_queries.clone();

        thread::spawn(move || {
            let mut queried = Vec::new();
            let mut candidates = routing_table.lock_safe().closest_nodes(&info_hash, 8);

            let mut retries = 0;
            while candidates.is_empty() && retries < 10 {
                thread::sleep(Duration::from_millis(500));
                candidates = routing_table.lock_safe().closest_nodes(&info_hash, 8);
                retries += 1;
            }

            let mut count = 0;
            while !candidates.is_empty() && count < 20 {
                let node = candidates.remove(0);
                if queried.contains(&node.id) {
                    continue;
                }
                queried.push(node.id);
                count += 1;

                // Send get_peers query
                let mut out = Vec::new();
                encode_dict_start(&mut out);
                encode_string("a", &mut out);
                encode_dict_start(&mut out);
                encode_string("id", &mut out);
                encode_bytes(&local_id, &mut out);
                encode_string("info_hash", &mut out);
                encode_bytes(&info_hash, &mut out);
                encode_dict_end(&mut out);

                encode_string("q", &mut out);
                encode_string("get_peers", &mut out);

                let tid = vec![node.id[0], node.id[1]];
                encode_string("t", &mut out);
                encode_bytes(&tid, &mut out);
                encode_string("y", &mut out);
                encode_string("q", &mut out);
                encode_dict_end(&mut out);

                let (tx, rx) = channel();
                outstanding_queries.lock_safe().insert(tid.clone(), tx);

                let target_addr = crate::util::format_socket_addr(&node.ip, node.port);
                if let Ok(mut resolved) = target_addr.to_socket_addrs() {
                    if let Some(addr) = resolved.next() {
                        let _ = socket_clone.send_to(&out, addr);
                    }
                }

                // Await response with short timeout
                if let Ok(reply) = rx.recv_timeout(Duration::from_secs(1)) {
                    if let Ok(bnode) = Bencode::decode(&reply) {
                        let r = bnode.dict_get(b"r");
                        if let Some(r_node) = r {
                            // Track nodes we discovered to populate routing table
                            let mut id = [0u8; 20];
                            id.copy_from_slice(&node.id);
                            routing_table.lock_safe().add_node(node.clone());

                            // 1. Check if values contains peers list
                            let values = r_node.dict_get(b"values");
                            if let Some(BNode::List(list)) = values {
                                for item in list {
                                    if let Some(peer_bytes) = item.as_string() {
                                        if peer_bytes.len() == 6 {
                                            let ip = format!(
                                                "{}.{}.{}.{}",
                                                peer_bytes[0],
                                                peer_bytes[1],
                                                peer_bytes[2],
                                                peer_bytes[3]
                                            );
                                            let port = peer_bytes[4..6]
                                                .try_into()
                                                .map(u16::from_be_bytes)
                                                .unwrap_or(0);
                                            let _ = peer_sender.send(PeerDetails {
                                                info_hash: info_hash.to_vec(),
                                                peer_id: None,
                                                ip,
                                                port,
                                            });
                                        } else if peer_bytes.len() == 18 {
                                            let decoded = crate::util::decode_compact_ipv6_peers(
                                                peer_bytes, 0,
                                            );
                                            for (ip, port) in decoded {
                                                let _ = peer_sender.send(PeerDetails {
                                                    info_hash: info_hash.to_vec(),
                                                    peer_id: None,
                                                    ip,
                                                    port,
                                                });
                                            }
                                        }
                                    }
                                }
                            }

                            // 2. Check closer nodes
                            let nodes = r_node.dict_get(b"nodes").and_then(|n| n.as_string());
                            if let Some(nodes_bytes) = nodes {
                                let closer = parse_compact_nodes_slice(nodes_bytes);
                                for c_node in closer {
                                    if !queried.contains(&c_node.id)
                                        && !candidates.iter().any(|c| c.id == c_node.id)
                                    {
                                        candidates.push(c_node);
                                    }
                                }
                            }

                            // 3. Check closer IPv6 nodes (BEP 32)
                            let nodes6 = r_node.dict_get(b"nodes6").and_then(|n| n.as_string());
                            if let Some(nodes6_bytes) = nodes6 {
                                let closer6 = parse_compact_ipv6_nodes_slice(nodes6_bytes);
                                for c_node in closer6 {
                                    if !queried.contains(&c_node.id)
                                        && !candidates.iter().any(|c| c.id == c_node.id)
                                    {
                                        candidates.push(c_node);
                                    }
                                }
                            }
                        }
                    }
                }
                outstanding_queries.lock_safe().remove(&tid);
            }
        });
    }
}

/// Decodes compact node representations into `DhtNode` objects.
fn parse_compact_nodes_slice(bytes: &[u8]) -> Vec<DhtNode> {
    let mut nodes = Vec::new();
    let mut offset = 0;
    while offset + 26 <= bytes.len() {
        let mut id = [0u8; 20];
        id.copy_from_slice(&bytes[offset..offset + 20]);
        let ip = format!(
            "{}.{}.{}.{}",
            bytes[offset + 20],
            bytes[offset + 21],
            bytes[offset + 22],
            bytes[offset + 23]
        );
        let port = bytes[offset + 24..offset + 26]
            .try_into()
            .map(u16::from_be_bytes)
            .unwrap_or(0);
        nodes.push(DhtNode { id, ip, port });
        offset += 26;
    }
    nodes
}

/// Decodes compact IPv6 node representations into `DhtNode` objects (BEP 32).
fn parse_compact_ipv6_nodes_slice(bytes: &[u8]) -> Vec<DhtNode> {
    let mut nodes = Vec::new();
    let mut offset = 0;
    while offset + 38 <= bytes.len() {
        let mut id = [0u8; 20];
        id.copy_from_slice(&bytes[offset..offset + 20]);
        let mut ip_bytes = [0u8; 16];
        ip_bytes.copy_from_slice(&bytes[offset + 20..offset + 36]);
        let ip = std::net::Ipv6Addr::from(ip_bytes).to_string();
        let port = bytes[offset + 36..offset + 38]
            .try_into()
            .map(u16::from_be_bytes)
            .unwrap_or(0);
        nodes.push(DhtNode { id, ip, port });
        offset += 38;
    }
    nodes
}
