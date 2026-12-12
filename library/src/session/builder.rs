//! Builder types for constructing a [`super::session::TorrentSession`].
//!
//! Use [`TorrentSessionBuilder`] to configure and construct a session from a `.torrent` file
//! or a magnet link.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::error::BitTorrentError;
use crate::manager::Manager;
use crate::selector::{PieceSelector, RarestFirstSelector};

use crate::storage::fast_resume::FastResumeData;

use super::config::SessionConfig;
use super::session::TorrentSession;
use crate::utils::util::LockExt;

use core::marker::PhantomData;

/// The source of a torrent session (either a `.torrent` file or a magnet link).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TorrentSource {
    File(PathBuf),
    Magnet(String),
}

impl From<PathBuf> for TorrentSource {
    fn from(p: PathBuf) -> Self {
        TorrentSource::File(p)
    }
}

impl From<&Path> for TorrentSource {
    fn from(p: &Path) -> Self {
        TorrentSource::File(p.to_path_buf())
    }
}

impl From<&str> for TorrentSource {
    fn from(s: &str) -> Self {
        if s.starts_with("magnet:") {
            TorrentSource::Magnet(s.to_string())
        } else {
            TorrentSource::File(PathBuf::from(s))
        }
    }
}

impl From<String> for TorrentSource {
    fn from(s: String) -> Self {
        if s.starts_with("magnet:") {
            TorrentSource::Magnet(s)
        } else {
            TorrentSource::File(PathBuf::from(s))
        }
    }
}

/// Typestate marker indicating the builder is in an uninitialized state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Initial;

/// Typestate marker indicating the builder has all mandatory fields and is ready to configure or build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ready;

/// Fluent builder for configuring and creating a `TorrentSession`.
///
/// Supports both typestate initialization (`TorrentSessionBuilder<Initial>` -> `TorrentSessionBuilder<Ready>`)
/// and direct creation via [`TorrentSessionBuilder::new`] or [`TorrentSession::builder`].
///
/// # Examples
/// ```no_run
/// use bittorrent_rs::TorrentSession;
///
/// // Create from a torrent file
/// let session = TorrentSession::builder("my.torrent", "/downloads")
///     .seeding(false)
///     .build()
///     .unwrap();
///
/// // Create from a magnet link
/// let magnet_session = TorrentSession::from_magnet("magnet:?xt=urn:btih:...", "/downloads")
///     .build()
///     .unwrap();
///
/// // Create and immediately start in a single call
/// let running_session = TorrentSession::builder("my.torrent", "/downloads")
///     .start()
///     .unwrap();
/// ```
pub struct TorrentSessionBuilder<State = Ready> {
    pub(super) source: TorrentSource,
    pub(super) download_path: PathBuf,
    pub(super) seeding: bool,
    pub(super) manager: Option<Arc<Manager>>,
    pub(super) config: SessionConfig,
    pub(super) selector: Arc<dyn PieceSelector>,
    pub(super) fast_resume: Option<FastResumeData>,
    pub(super) fast_resume_file: Option<PathBuf>,
    pub(super) web_seeds: Vec<String>,
    pub(super) auto_inject_webtorrent: bool,
    pub(super) selected_files: Option<Vec<usize>>,
    pub(super) _marker: PhantomData<State>,
}

impl TorrentSessionBuilder<Initial> {
    /// Creates a new builder in the uninitialized `Initial` typestate.
    pub fn initial() -> Self {
        TorrentSessionBuilder {
            source: TorrentSource::File(PathBuf::new()),
            download_path: PathBuf::new(),
            seeding: false,
            manager: None,
            config: SessionConfig::default(),
            selector: Arc::new(RarestFirstSelector),
            fast_resume: None,
            fast_resume_file: None,
            web_seeds: Vec::new(),
            auto_inject_webtorrent: true,
            selected_files: None,
            _marker: PhantomData,
        }
    }

    /// Sets the source for the torrent session.
    pub fn with_source(mut self, source: impl Into<TorrentSource>) -> Self {
        self.source = source.into();
        self
    }

    /// Sets the destination download directory and transitions the builder into the `Ready` typestate.
    pub fn with_download_path(
        self,
        download_path: impl AsRef<Path>,
    ) -> TorrentSessionBuilder<Ready> {
        TorrentSessionBuilder {
            source: self.source,
            download_path: download_path.as_ref().to_path_buf(),
            seeding: self.seeding,
            manager: self.manager,
            config: self.config,
            selector: self.selector,
            fast_resume: self.fast_resume,
            fast_resume_file: self.fast_resume_file,
            web_seeds: self.web_seeds,
            auto_inject_webtorrent: self.auto_inject_webtorrent,
            selected_files: self.selected_files,
            _marker: PhantomData,
        }
    }
}

impl TorrentSessionBuilder<Ready> {
    /// Creates a new builder with the given torrent file and download directory.
    pub fn new(torrent_path: impl AsRef<Path>, download_path: impl AsRef<Path>) -> Self {
        TorrentSessionBuilder {
            source: TorrentSource::File(torrent_path.as_ref().to_path_buf()),
            download_path: download_path.as_ref().to_path_buf(),
            seeding: false,
            manager: None,
            config: SessionConfig::default(),
            selector: Arc::new(RarestFirstSelector),
            fast_resume: None,
            fast_resume_file: None,
            web_seeds: Vec::new(),
            auto_inject_webtorrent: true,
            selected_files: None,
            _marker: PhantomData,
        }
    }

    /// Creates a new builder from a magnet URI and a target download directory.
    pub fn from_magnet(magnet_link: impl Into<String>, download_path: impl AsRef<Path>) -> Self {
        TorrentSessionBuilder {
            source: TorrentSource::Magnet(magnet_link.into()),
            download_path: download_path.as_ref().to_path_buf(),
            seeding: false,
            manager: None,
            config: SessionConfig::default(),
            selector: Arc::new(RarestFirstSelector),
            fast_resume: None,
            fast_resume_file: None,
            web_seeds: Vec::new(),
            auto_inject_webtorrent: true,
            selected_files: None,
            _marker: PhantomData,
        }
    }

    /// Reconfigures the source for the torrent session.
    pub fn with_source(mut self, source: impl Into<TorrentSource>) -> Self {
        self.source = source.into();
        self
    }

    /// Reconfigures the destination download directory.
    pub fn with_download_path(mut self, download_path: impl AsRef<Path>) -> Self {
        self.download_path = download_path.as_ref().to_path_buf();
        self
    }

    /// Overrides session configuration via a custom [`SessionConfig`].
    pub fn with_config(mut self, config: SessionConfig) -> Self {
        self.config = config;
        self
    }

    /// Sets a custom piece-selection strategy (default: `RarestFirstSelector`).
    pub fn with_selector(mut self, selector: Arc<dyn PieceSelector>) -> Self {
        self.selector = selector;
        self
    }

    /// Sets whether the session begins in seeding mode (all pieces already local).
    pub fn with_seeding(mut self, seeding: bool) -> Self {
        self.seeding = seeding;
        self
    }

    /// Attaches a peer manager registry for dead-peer tracking across sessions.
    pub fn with_manager(mut self, manager: Arc<Manager>) -> Self {
        self.manager = Some(manager);
        self
    }

    /// Attaches pre-parsed BEP 47 fast-resume data for instant verification and resume.
    pub fn with_fast_resume(mut self, data: FastResumeData) -> Self {
        self.fast_resume = Some(data);
        self
    }

    /// Attaches a path to a `.resume` or `.fastresume` file for instant verification and resume.
    pub fn with_fast_resume_file(mut self, path: impl AsRef<Path>) -> Self {
        self.fast_resume_file = Some(path.as_ref().to_path_buf());
        self
    }

    /// Sets whether the session begins in seeding mode (all pieces already local).
    pub fn seeding(mut self, seeding: bool) -> Self {
        self.seeding = seeding;
        self
    }

    /// Sets whether super-seeding mode (BEP 16) is enabled when seeding.
    pub fn super_seeding(mut self, super_seeding: bool) -> Self {
        self.config.super_seeding = super_seeding;
        self
    }

    /// Sets an explicit IPv6 address to announce to dual-stack trackers (BEP 7).
    pub fn ipv6(mut self, ipv6: impl Into<String>) -> Self {
        self.config.ipv6 = Some(ipv6.into());
        self
    }

    /// Enables or disables dual-stack IPv6 peer connections and announcements.
    pub fn enable_ipv6(mut self, enable: bool) -> Self {
        self.config.enable_ipv6 = enable;
        self
    }

    /// Attaches a peer manager registry for dead-peer tracking across sessions.
    pub fn manager(mut self, manager: Arc<Manager>) -> Self {
        self.manager = Some(manager);
        self
    }

    /// Overrides all session timeouts and feature flags via a custom `SessionConfig`.
    pub fn config(mut self, config: SessionConfig) -> Self {
        self.config = config;
        self
    }

    /// Sets the in-memory block write cache size in megabytes (0 disables caching).
    pub fn disk_cache_size_mb(mut self, size_mb: usize) -> Self {
        self.config.disk_cache_size_mb = size_mb;
        self
    }

    /// Enables or disables Peer Exchange (BEP 11 / ut_pex).
    pub fn enable_pex(mut self, enable: bool) -> Self {
        self.config.enable_pex = enable;
        self
    }

    /// Enables or disables the Holepunch extension (BEP 55 / ut_holepunch).
    pub fn enable_holepunch(mut self, enable: bool) -> Self {
        self.config.enable_holepunch = enable;
        self
    }

    /// Enables or disables WebTorrent WebSocket tracker signaling and WebRTC Data Channels.
    pub fn enable_webtorrent(mut self, enable: bool) -> Self {
        self.config.enable_webtorrent = enable;
        self
    }

    /// Enables or disables WebTorrent cross-swarm bridge mode.
    pub fn webtorrent_bridge_mode(mut self, enable: bool) -> Self {
        self.config.webtorrent_bridge_mode = enable;
        self
    }

    /// Sets the maximum concurrent WebRTC browser peers for WebTorrent bridging.
    pub fn webtorrent_max_web_peers(mut self, max_peers: usize) -> Self {
        self.config.webtorrent_max_web_peers = max_peers;
        self
    }

    /// Enables or disables persistent on-disk piece layers caching for BEP 52 Merkle trees.
    pub fn enable_piece_layers_cache(mut self, enabled: bool) -> Self {
        self.config.v2_piece_layers_cache_enabled = enabled;
        self
    }

    /// Sets a custom directory for persistent on-disk `.layers` cache files.
    pub fn piece_layers_cache_dir(mut self, path: impl AsRef<Path>) -> Self {
        self.config.v2_piece_layers_cache_dir = Some(path.as_ref().to_path_buf());
        self
    }

    /// Sets the maximum in-memory cache size in megabytes for cached Merkle tree layers.
    pub fn piece_layers_cache_max_mb(mut self, max_mb: usize) -> Self {
        self.config.v2_piece_layers_cache_max_mb = max_mb;
        self
    }

    /// Enables or disables the asynchronous multi-threaded piece hash verification worker pool.
    pub fn enable_async_verification(mut self, enable: bool) -> Self {
        self.config.enable_async_verification = enable;
        self
    }

    /// Sets the number of worker threads for background piece hash verification.
    pub fn verification_workers(mut self, workers: usize) -> Self {
        self.config.verification_workers = workers.clamp(1, 32);
        self
    }

    /// Sets the maximum queue capacity for the piece hash verification worker pool.
    pub fn verification_queue_capacity(mut self, capacity: usize) -> Self {
        self.config.verification_queue_capacity = capacity.max(16);
        self
    }

    /// Returns a reference to the configured SessionConfig.
    pub fn get_config(&self) -> &SessionConfig {
        &self.config
    }

    /// Sets a custom piece-selection strategy (default: `RarestFirstSelector`).
    pub fn selector(mut self, selector: Arc<dyn PieceSelector>) -> Self {
        self.selector = selector;
        self
    }

    /// Attaches pre-parsed BEP 47 fast-resume data for instant verification and resume.
    pub fn fast_resume(mut self, data: FastResumeData) -> Self {
        self.fast_resume = Some(data);
        self
    }

    /// Attaches pre-parsed BEP 47 fast-resume data for instant verification and resume.
    pub fn fast_resume_data(mut self, data: FastResumeData) -> Self {
        self.fast_resume = Some(data);
        self
    }

    /// Attaches a path to a `.resume` or `.fastresume` file for instant verification and resume.
    pub fn fast_resume_file(mut self, path: impl AsRef<Path>) -> Self {
        self.fast_resume_file = Some(path.as_ref().to_path_buf());
        self
    }

    /// Adds an HTTP/HTTPS WebSeed mirror URL (BEP 19) to be used alongside peer downloads.
    pub fn with_web_seed(mut self, url: impl Into<String>) -> Self {
        let u = url.into();
        if !self.web_seeds.contains(&u) {
            self.web_seeds.push(u);
        }
        self
    }

    /// Adds multiple HTTP/HTTPS WebSeed mirror URLs (BEP 19) to be used alongside peer downloads.
    pub fn with_web_seeds(mut self, urls: impl IntoIterator<Item = String>) -> Self {
        for u in urls {
            if !self.web_seeds.contains(&u) {
                self.web_seeds.push(u);
            }
        }
        self
    }

    /// Configures whether canonical public WebTorrent WebSocket trackers are automatically
    /// injected when bootstrapping a magnet session with WebTorrent enabled (default: `true`).
    pub fn auto_inject_webtorrent_trackers(mut self, auto_inject: bool) -> Self {
        self.auto_inject_webtorrent = auto_inject;
        self
    }

    /// Sets specific 0-based file indices to select for download (BEP 53 `so=`).
    pub fn select_files(mut self, indices: &[usize]) -> Self {
        let mut sorted = indices.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        self.selected_files = Some(sorted);
        self
    }

    /// Adds an inclusive 0-based range of file indices to select for download (BEP 53 `so=`).
    pub fn select_file_range(mut self, start: usize, end: usize) -> Self {
        let mut files = self.selected_files.unwrap_or_default();
        for idx in start..=end {
            if !files.contains(&idx) {
                files.push(idx);
            }
        }
        files.sort_unstable();
        self.selected_files = Some(files);
        self
    }

    /// Configures the maximum concurrent pipelined metadata requests dispatched to a single peer.
    pub fn metadata_pipeline_depth(mut self, depth: usize) -> Self {
        self.config.metadata_pipeline_depth = depth.max(1);
        self
    }

    /// Configures the timeout in seconds before an in-flight metadata request can be re-dispatched.
    pub fn metadata_request_timeout(mut self, secs: u64) -> Self {
        self.config.metadata_request_timeout_secs = secs.max(1);
        self
    }

    /// Enables or disables adaptive multi-source erasure caching in endgame mode.
    pub fn enable_adaptive_endgame(mut self, enable: bool) -> Self {
        self.config.enable_adaptive_endgame = enable;
        self
    }

    /// Configures the straggler ECT multiplier threshold for endgame preemption.
    pub fn endgame_straggler_ratio(mut self, ratio: f64) -> Self {
        self.config.endgame_straggler_ratio = ratio;
        self
    }

    /// Configures the maximum redundant clone requests allowed per block in endgame mode.
    pub fn endgame_max_clones_per_block(mut self, max_clones: usize) -> Self {
        self.config.endgame_max_clones_per_block = max_clones;
        self
    }

    /// Enables or disables BEP 38 WebSeed health tracking and dynamic failover.
    pub fn enable_webseed_health_tracker(mut self, enable: bool) -> Self {
        self.config.enable_webseed_health_tracker = enable;
        self
    }

    /// Configures the consecutive failure threshold before a WebSeed mirror is penalized.
    pub fn webseed_failure_threshold(mut self, threshold: usize) -> Self {
        self.config.webseed_failure_threshold = threshold.max(1);
        self
    }

    /// Configures the base and maximum cooldown in seconds for WebSeed circuit-breaker backoff.
    pub fn webseed_cooldowns(mut self, base_secs: u64, max_secs: u64) -> Self {
        self.config.webseed_base_cooldown_secs = base_secs.max(1);
        self.config.webseed_max_cooldown_secs =
            max_secs.max(self.config.webseed_base_cooldown_secs);
        self
    }

    /// Configures the WebSeed HTTP request timeout in seconds.
    pub fn webseed_timeout(mut self, secs: u64) -> Self {
        self.config.webseed_timeout_secs = secs.max(1);
        self
    }

    /// Injects a custom [`MonotonicClock`](crate::io_traits::MonotonicClock) for deterministic tests or embedded targets.
    pub fn clock(mut self, clock: Arc<dyn crate::io_traits::MonotonicClock>) -> Self {
        self.config.clock = clock;
        self
    }

    /// Injects a custom [`EntropySource`](crate::io_traits::EntropySource) for hardware TRNG or deterministic tests.
    pub fn entropy(mut self, entropy: Arc<dyn crate::io_traits::EntropySource>) -> Self {
        self.config.entropy = entropy;
        self
    }

    /// Injects a custom per-session BEP-10 [`ExtensionRegistry`](crate::network::extension_handler::ExtensionRegistry).
    pub fn extension_registry(
        mut self,
        registry: Arc<crate::network::extension_handler::ExtensionRegistry>,
    ) -> Self {
        self.config.extension_registry = Some(registry);
        self
    }

    /// Consumes the builder and constructs the `TorrentSession`.
    ///
    /// # Errors
    /// Returns [`BitTorrentError`] if the torrent file or magnet link cannot be parsed,
    /// or if the download directory cannot be created.
    pub fn build(self) -> Result<TorrentSession, BitTorrentError> {
        let fast_resume = if let Some(data) = self.fast_resume {
            Some(data)
        } else if let Some(ref file_path) = self.fast_resume_file {
            FastResumeData::load_from_file(file_path).ok()
        } else {
            None
        };

        let mut session = match &self.source {
            TorrentSource::File(path) => {
                let mut sess = TorrentSession::new_with_options_internal(
                    path,
                    &self.download_path,
                    self.seeding,
                    self.config,
                    self.selector,
                    fast_resume,
                )?;
                if !self.web_seeds.is_empty() {
                    sess.inject_web_seeds(self.web_seeds);
                }
                if let Some(ref sel) = self.selected_files {
                    sess.context.lock_safe().set_selected_files(sel);
                }
                sess
            }
            TorrentSource::Magnet(link) => {
                let cached_torrent = if let Ok(magnet) = crate::MagnetLink::parse(link) {
                    let hash_hex = crate::util::info_hash_to_string(&magnet.info_hash);
                    let candidate = self.download_path.join(format!("{}.torrent", hash_hex));
                    if candidate.exists() {
                        Some(candidate)
                    } else {
                        None
                    }
                } else {
                    None
                };

                if let Some(torrent_file) = cached_torrent {
                    let mut sess = TorrentSession::new_with_options_internal(
                        &torrent_file,
                        &self.download_path,
                        self.seeding,
                        self.config,
                        self.selector,
                        fast_resume,
                    )?;
                    if let Ok(magnet) = crate::MagnetLink::parse(link) {
                        let mut ctx = sess.context.lock_safe();
                        for tr in magnet.trackers {
                            ctx.add_tracker_url(tr);
                        }
                        if let Some(ref dn) = magnet.display_name {
                            if ctx.file_name.is_empty()
                                || ctx.file_name.ends_with(".torrent")
                                || ctx.file_name.starts_with("Magnet (")
                            {
                                ctx.file_name = dn.clone();
                            }
                        }
                        drop(ctx);
                        if !magnet.web_seeds.is_empty() {
                            sess.inject_web_seeds(magnet.web_seeds);
                        }
                    }
                    if !self.web_seeds.is_empty() {
                        sess.inject_web_seeds(self.web_seeds);
                    }
                    if let Some(ref sel) = self.selected_files {
                        sess.context.lock_safe().set_selected_files(sel);
                    }
                    sess
                } else {
                    TorrentSession::new_magnet_with_options_internal(
                        link,
                        &self.download_path,
                        self.config,
                        self.selector,
                        self.web_seeds,
                        self.auto_inject_webtorrent,
                        self.selected_files,
                    )?
                }
            }
        };
        session.manager = self.manager;
        Ok(session)
    }

    /// Consumes the builder, constructs the `TorrentSession`, and immediately starts downloading
    /// in a single intuitive call.
    ///
    /// # Errors
    /// Returns [`BitTorrentError`] if session creation or startup fails.
    ///
    /// # Examples
    /// ```no_run
    /// use bittorrent_rs::TorrentSession;
    ///
    /// let mut session = TorrentSession::builder("file.torrent", "./downloads")
    ///     .start()
    ///     .unwrap();
    /// ```
    pub fn start(self) -> Result<TorrentSession, BitTorrentError> {
        let mut session = self.build()?;
        session.start()?;
        Ok(session)
    }
}
