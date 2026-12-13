//! Session-wide configuration for `TorrentSession`.
//!
//! `SessionConfig` carries all tunable parameters: timeouts, feature flags,
//! pluggable socket/HTTP factories, and piece-selection hints.  Pass a custom
//! `SessionConfig` through `TorrentSessionBuilder::config()` to override the
//! defaults.

use std::sync::Arc;
use std::time::Duration;

/// Runtime configuration for a [`super::session::TorrentSession`].
///
/// All fields have sensible defaults via [`Default`]; override only what you need.
#[derive(Clone)]
pub struct SessionConfig {
    /// Timeout for establishing outgoing TCP connections (default: 10 s).
    pub connect_timeout: Duration,
    /// Timeout for socket read operations (default: 5 s).
    pub read_timeout: Duration,
    /// Timeout for socket write operations (default: 5 s).
    pub write_timeout: Duration,
    /// Minimum number of seconds between tracker re-announces (default: 60).
    pub min_reannounce_interval: u32,
    /// Factory used to create outbound peer sockets.
    pub socket_factory: Arc<dyn crate::io_traits::SocketFactory>,
    /// HTTP client used for HTTP tracker announces.
    #[cfg(feature = "http-tracker")]
    pub http_client: Arc<dyn crate::io_traits::HttpClient>,
    /// Enable the Kademlia DHT peer discovery subsystem.
    pub dht_enabled: bool,
    /// UDP port used for the DHT node (default: 6881).
    pub dht_port: u16,
    /// Listen port for incoming peer connections, LSD, and NAT-PMP (default: 6881).
    pub listen_port: u16,
    /// Enable Message Stream Encryption (MSE/PE) handshake obfuscation.
    pub mse_enabled: bool,
    /// Maximum concurrent peer connections per torrent (default: 50).
    pub max_connections: usize,
    /// Maximum candidate peers queued for discovery (default: 1000).
    pub max_peer_candidates: usize,
    /// Skip full piece hash verification of existing files on startup.
    pub skip_hash_check: bool,
    /// Allow Local Service Discovery even on private torrents.
    pub allow_private_lsd: bool,
    /// Timeout waiting for a peer handshake to complete (default: 5 s).
    pub handshake_timeout: Duration,
    /// Back-off delay before retrying a failed peer connection (default: 30 s).
    pub connection_backoff: Duration,
    /// Block size in bytes used for piece requests (default: `BLOCK_SIZE` constant).
    pub block_size: usize,
    /// Choking algorithm strategy.
    pub choking_strategy: Arc<dyn ChokingStrategy>,
    /// Enable Super-Seeding mode (BEP 16) when seeding.
    pub super_seeding: bool,
    /// Optional explicit IPv6 address to announce to dual-stack trackers (BEP 7).
    pub ipv6: Option<String>,
    /// Enable dual-stack IPv4/IPv6 peer connections and announcements (default: true).
    pub enable_ipv6: bool,
    /// Size of the in-memory block write cache in megabytes (default: 32 MB, 0 = disabled).
    pub disk_cache_size_mb: usize,
    /// Enable Peer Exchange (BEP 11 / ut_pex) for decentralized swarm discovery (default: true).
    pub enable_pex: bool,
    /// Enable Holepunch extension (BEP 55 / ut_holepunch) for NAT traversal (default: true).
    pub enable_holepunch: bool,
    /// Enable WebTorrent WebSocket tracker signaling and WebRTC peer data channels (default: true).
    pub enable_webtorrent: bool,
    /// Enable WebTorrent bridge mode bridging desktop TCP/uTP swarms with browser WebRTC swarms (default: true).
    pub webtorrent_bridge_mode: bool,
    /// Maximum concurrent WebRTC browser peers per torrent (default: 25).
    pub webtorrent_max_web_peers: usize,
    /// Enable persistent on-disk piece layers caching for BEP 52 Merkle trees (default: true).
    pub v2_piece_layers_cache_enabled: bool,
    /// Custom directory for `.layers` on-disk cache files (default: None -> `<download_path>/.piece_layers`).
    pub v2_piece_layers_cache_dir: Option<std::path::PathBuf>,
    /// Maximum in-memory size in megabytes for cached Merkle tree layers (default: 64 MB).
    pub v2_piece_layers_cache_max_mb: usize,
    /// Enable asynchronous multi-threaded piece hash verification worker pool (default: true).
    pub enable_async_verification: bool,
    /// Number of worker threads for background piece hashing (default: available CPUs, clamped 2..=8).
    pub verification_workers: usize,
    /// Maximum number of piece verification jobs queued in the worker pool (default: 1024).
    pub verification_queue_capacity: usize,
    /// Maximum concurrent pipelined metadata requests dispatched to a single peer (default: 4).
    pub metadata_pipeline_depth: usize,
    /// Timeout in seconds before an in-flight metadata request can be re-dispatched (default: 5).
    pub metadata_request_timeout_secs: u64,
    /// Enable adaptive multi-source erasure caching and straggler preemption in endgame mode (default: true).
    pub enable_adaptive_endgame: bool,
    /// Multiplier on peer ECT before an outstanding tail block request is considered stalled (default: 1.8).
    pub endgame_straggler_ratio: f64,
    /// Maximum redundant duplicate requests allowed per tail block in endgame mode (default: 2).
    pub endgame_max_clones_per_block: usize,
    /// Enable BEP 38 WebSeed health tracking, latency scoring, and dynamic failover (default: true).
    pub enable_webseed_health_tracker: bool,
    /// Number of consecutive failed requests before triggering circuit-breaker backoff (default: 3).
    pub webseed_failure_threshold: usize,
    /// Base cooldown duration in seconds for WebSeed mirror backoff (default: 10).
    pub webseed_base_cooldown_secs: u64,
    /// Maximum cooldown duration in seconds for WebSeed mirror backoff (default: 300).
    pub webseed_max_cooldown_secs: u64,
    /// WebSeed HTTP request timeout in seconds (default: 15).
    pub webseed_timeout_secs: u64,
    /// When `true`, blocks outbound HTTP tracker and WebSeed requests to loopback/private/link-local IPs (SSRF guard, default: false).
    pub block_private_tracker_ips: bool,
    /// Injectable monotonic microsecond clock for deterministic testing and embedded targets.
    pub clock: Arc<dyn crate::io_traits::MonotonicClock>,
    /// Injectable cryptographic entropy source for MSE/DH key generation.
    pub entropy: Arc<dyn crate::io_traits::EntropySource>,
    /// Optional per-session BEP-10 extension handler registry override.
    pub extension_registry: Option<Arc<crate::network::extension_handler::ExtensionRegistry>>,
    /// Per-session download speed cap in bytes/sec (`0` = unlimited).
    pub max_download_bps: u64,
    /// Per-session upload speed cap in bytes/sec (`0` = unlimited).
    pub max_upload_bps: u64,
    /// Optional shared global download rate limiter across multiple sessions.
    pub global_download_limiter: Option<Arc<crate::network::rate_limiter::RateLimiter>>,
    /// Optional shared global upload rate limiter across multiple sessions.
    pub global_upload_limiter: Option<Arc<crate::network::rate_limiter::RateLimiter>>,
    /// MSE/PE encryption policy (`Disabled`, `Preferred`, `Required`).
    pub encryption_mode: EncryptionMode,
    /// Optional IPv4/IPv6 blocklist filter applied to inbound/outbound peers.
    pub ip_filter: Option<Arc<crate::network::ip_filter::IpFilter>>,
    /// Optional SOCKS5 / HTTP CONNECT proxy configuration.
    pub proxy: Option<crate::network::proxy::ProxyConfig>,
    /// Network interface binding and VPN kill-switch configuration.
    pub interface_bind: crate::network::interface_bind::InterfaceBindConfig,
    /// Anonymous mode: suppresses local IP reporting, LSD, UPnP/NAT-PMP, and client version fingerprint.
    pub anonymous_mode: bool,
}

/// Message Stream Encryption (MSE / PE) connection policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EncryptionMode {
    /// Plaintext only (do not negotiate MSE).
    Disabled,
    /// Prefer MSE encryption when supported, fall back to plaintext.
    #[default]
    Preferred,
    /// Require MSE encryption; reject plaintext peers.
    Required,
}

pub trait ChokingStrategy: Send + Sync {
    fn spawn_choking_loop(
        &self,
        context: Arc<std::sync::Mutex<crate::core::torrent_context::TorrentContext>>,
        task_tx: std::sync::mpsc::Sender<
            core::pin::Pin<Box<dyn core::future::Future<Output = ()> + Send + 'static>>,
        >,
        manager: Option<Arc<crate::manager::Manager>>,
    );
}

#[derive(Debug, Clone, Copy, Default)]
pub struct StandardChoking;

impl std::fmt::Debug for SessionConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut ds = f.debug_struct("SessionConfig");
        ds.field("connect_timeout", &self.connect_timeout)
            .field("read_timeout", &self.read_timeout)
            .field("write_timeout", &self.write_timeout)
            .field("min_reannounce_interval", &self.min_reannounce_interval)
            .field("dht_enabled", &self.dht_enabled)
            .field("dht_port", &self.dht_port)
            .field("listen_port", &self.listen_port)
            .field("skip_hash_check", &self.skip_hash_check)
            .field("allow_private_lsd", &self.allow_private_lsd)
            .field("handshake_timeout", &self.handshake_timeout)
            .field("connection_backoff", &self.connection_backoff)
            .field("block_size", &self.block_size)
            .field("super_seeding", &self.super_seeding)
            .field("disk_cache_size_mb", &self.disk_cache_size_mb)
            .field("choking_strategy", &"Arc<dyn ChokingStrategy>");
        #[cfg(feature = "http-tracker")]
        ds.field("http_client", &self.http_client);
        ds.finish()
    }
}

impl Default for SessionConfig {
    fn default() -> Self {
        let connect_timeout = Duration::from_secs(10);
        let read_timeout = Duration::from_secs(5);
        let write_timeout = Duration::from_secs(5);
        SessionConfig {
            connect_timeout,
            read_timeout,
            write_timeout,
            min_reannounce_interval: 60,
            socket_factory: Arc::new(crate::peer_network::TcpSocketFactory {
                connect_timeout,
                read_timeout,
                write_timeout,
            }),
            #[cfg(feature = "http-tracker")]
            http_client: Arc::new(crate::io_traits::UreqHttpClient),
            dht_enabled: true,
            dht_port: 6881,
            listen_port: 6881,
            mse_enabled: false,
            max_connections: 50,
            max_peer_candidates: 1000,
            skip_hash_check: false,
            allow_private_lsd: false,
            handshake_timeout: Duration::from_secs(5),
            connection_backoff: Duration::from_secs(30),
            block_size: crate::constants::BLOCK_SIZE,
            choking_strategy: Arc::new(StandardChoking),
            super_seeding: false,
            ipv6: None,
            enable_ipv6: true,
            disk_cache_size_mb: 32,
            enable_pex: true,
            enable_holepunch: true,
            enable_webtorrent: true,
            webtorrent_bridge_mode: true,
            webtorrent_max_web_peers: 25,
            v2_piece_layers_cache_enabled: true,
            v2_piece_layers_cache_dir: None,
            v2_piece_layers_cache_max_mb: 64,
            enable_async_verification: false,
            verification_workers: {
                #[cfg(feature = "std")]
                {
                    std::thread::available_parallelism()
                        .map(|n| n.get().clamp(2, 8))
                        .unwrap_or(2)
                }
                #[cfg(not(feature = "std"))]
                {
                    1
                }
            },
            verification_queue_capacity: 1024,
            metadata_pipeline_depth: 4,
            metadata_request_timeout_secs: 5,
            enable_adaptive_endgame: true,
            endgame_straggler_ratio: 1.8,
            endgame_max_clones_per_block: 2,
            enable_webseed_health_tracker: true,
            webseed_failure_threshold: 3,
            webseed_base_cooldown_secs: 10,
            webseed_max_cooldown_secs: 300,
            webseed_timeout_secs: 15,
            block_private_tracker_ips: false,
            clock: Arc::new(crate::io_traits::StdMonotonicClock::new()),
            entropy: Arc::new(crate::io_traits::StdEntropySource),
            extension_registry: None,
            max_download_bps: 0,
            max_upload_bps: 0,
            global_download_limiter: None,
            global_upload_limiter: None,
            encryption_mode: EncryptionMode::Preferred,
            ip_filter: None,
            proxy: None,
            interface_bind: crate::network::interface_bind::InterfaceBindConfig::default(),
            anonymous_mode: false,
        }
    }
}

impl SessionConfig {
    /// Override the listen port for incoming connections, LSD, and NAT-PMP.
    pub fn with_listen_port(mut self, port: u16) -> Self {
        self.listen_port = port;
        self.dht_port = port;
        self
    }

    /// Sets an explicit IPv6 address to announce to dual-stack trackers (BEP 7).
    pub fn with_ipv6(mut self, ipv6: impl Into<String>) -> Self {
        self.ipv6 = Some(ipv6.into());
        self
    }

    /// Enables or disables dual-stack IPv6 peer connections and announcements.
    pub fn with_enable_ipv6(mut self, enable: bool) -> Self {
        self.enable_ipv6 = enable;
        self
    }

    /// Sets the in-memory block write cache size in megabytes (0 disables caching).
    pub fn with_disk_cache_size_mb(mut self, size_mb: usize) -> Self {
        self.disk_cache_size_mb = size_mb;
        self
    }

    /// Enables or disables Peer Exchange (BEP 11 / ut_pex).
    pub fn with_enable_pex(mut self, enable: bool) -> Self {
        self.enable_pex = enable;
        self
    }

    /// Enables or disables the Holepunch extension (BEP 55 / ut_holepunch).
    pub fn with_enable_holepunch(mut self, enable: bool) -> Self {
        self.enable_holepunch = enable;
        self
    }

    /// Enables or disables WebTorrent WebSocket tracker signaling and WebRTC Data Channels.
    pub fn with_enable_webtorrent(mut self, enable: bool) -> Self {
        self.enable_webtorrent = enable;
        self
    }

    /// Enables or disables WebTorrent cross-swarm bridge mode.
    pub fn with_webtorrent_bridge_mode(mut self, enable: bool) -> Self {
        self.webtorrent_bridge_mode = enable;
        self
    }

    /// Sets the maximum concurrent WebRTC browser peers for WebTorrent bridging.
    pub fn with_webtorrent_max_web_peers(mut self, max_peers: usize) -> Self {
        self.webtorrent_max_web_peers = max_peers;
        self
    }

    /// Enables or disables persistent on-disk piece layers caching for BEP 52 Merkle trees.
    pub fn with_v2_piece_layers_cache(mut self, enable: bool) -> Self {
        self.v2_piece_layers_cache_enabled = enable;
        self
    }

    /// Sets a custom directory for persistent on-disk `.layers` cache files.
    pub fn with_v2_piece_layers_cache_dir(mut self, path: impl AsRef<std::path::Path>) -> Self {
        self.v2_piece_layers_cache_dir = Some(path.as_ref().to_path_buf());
        self
    }

    /// Sets the maximum in-memory cache size in megabytes for cached Merkle tree layers.
    pub fn with_v2_piece_layers_cache_max_mb(mut self, size_mb: usize) -> Self {
        self.v2_piece_layers_cache_max_mb = size_mb;
        self
    }

    /// Enables or disables the asynchronous multi-threaded piece hash verification worker pool.
    pub fn with_async_verification(mut self, enable: bool) -> Self {
        self.enable_async_verification = enable;
        self
    }

    /// Configures the number of worker threads for background piece hashing.
    pub fn with_verification_workers(mut self, workers: usize) -> Self {
        self.verification_workers = workers.clamp(1, 32);
        self
    }

    /// Configures the maximum number of verification jobs queued in the worker pool.
    pub fn with_verification_queue_capacity(mut self, capacity: usize) -> Self {
        self.verification_queue_capacity = capacity.max(16);
        self
    }

    /// Configures the maximum concurrent pipelined metadata requests dispatched to a single peer.
    pub fn with_metadata_pipeline_depth(mut self, depth: usize) -> Self {
        self.metadata_pipeline_depth = depth.max(1);
        self
    }

    /// Configures the timeout in seconds before an in-flight metadata request can be re-dispatched.
    pub fn with_metadata_request_timeout(mut self, secs: u64) -> Self {
        self.metadata_request_timeout_secs = secs.max(1);
        self
    }

    /// Enables or disables adaptive multi-source erasure caching in endgame mode.
    pub fn with_adaptive_endgame(mut self, enable: bool) -> Self {
        self.enable_adaptive_endgame = enable;
        self
    }

    /// Configures the straggler ECT multiplier threshold for endgame preemption.
    pub fn with_endgame_straggler_ratio(mut self, ratio: f64) -> Self {
        self.endgame_straggler_ratio = ratio.max(1.1);
        self
    }

    /// Configures the maximum redundant clone requests allowed per block in endgame mode.
    pub fn with_endgame_max_clones_per_block(mut self, max_clones: usize) -> Self {
        self.endgame_max_clones_per_block = max_clones.clamp(1, 8);
        self
    }

    /// Enables or disables BEP 38 WebSeed health tracking and dynamic failover.
    pub fn with_webseed_health_tracker(mut self, enable: bool) -> Self {
        self.enable_webseed_health_tracker = enable;
        self
    }

    /// Configures the consecutive failure threshold before a WebSeed mirror is penalized.
    pub fn with_webseed_failure_threshold(mut self, threshold: usize) -> Self {
        self.webseed_failure_threshold = threshold.max(1);
        self
    }

    /// Configures the base and maximum cooldown in seconds for WebSeed circuit-breaker backoff.
    pub fn with_webseed_cooldowns(mut self, base_secs: u64, max_secs: u64) -> Self {
        self.webseed_base_cooldown_secs = base_secs.max(1);
        self.webseed_max_cooldown_secs = max_secs.max(self.webseed_base_cooldown_secs);
        self
    }

    /// Configures the WebSeed HTTP request timeout in seconds.
    pub fn with_webseed_timeout(mut self, secs: u64) -> Self {
        self.webseed_timeout_secs = secs.max(1);
        self
    }

    /// Sets a custom pluggable choking policy (OCP & SRP).
    pub fn with_choking_policy(
        mut self,
        policy: Arc<dyn crate::session::choking_policy::ChokingPolicy>,
    ) -> Self {
        self.choking_strategy = Arc::new(
            crate::session::choking_policy::PolicyChokingStrategy::new(policy),
        );
        self
    }

    /// Sets a custom choking strategy.
    pub fn with_choking_strategy(mut self, strategy: Arc<dyn ChokingStrategy>) -> Self {
        self.choking_strategy = strategy;
        self
    }
}
