# Changelog

All notable changes to this project will be documented in this file.

## [0.4.0] - 2026-12-14

### Added
- **Workspace Version Bump**: Bumped workspace crates, clients, examples, packaging manifests, and UI dialogs from `0.3.0` to `0.4.0`.
- **Bandwidth Throttling, Scheduler & Queue/Ratio Manager**:
  - Added lock-free `#![no_std]`-compatible token-bucket `RateLimiter` (`library/src/network/rate_limiter.rs`) enforcing global & per-session download/upload caps across peer wire and WebSeed transfers, wired into `torrent_client` Turtle Mode and `bt_daemon`.
  - Added `BandwidthSchedule` (day-of-week bitmasks + overnight windows), `QueuePolicy`, `SeedLimitPolicy` (`Pause`/`Remove`/`RemoveWithData`), and `move_completed_files` in `torrent_client_shared`.
- **Desktop UX, Torrent Creator & Single-Instance Forwarding**:
  - Added `EdgePrioritySelector` ("Download First & Last Pieces First") in `library/src/core/selector.rs`.
  - Added authenticated loopback `single_instance.rs` so clicking a 2nd `magnet:` link forwards directly to the running `torrent_client` window.
  - Added the interactive **Create Torrent Wizard** (`creator.rs`, supporting v1, v2 BEP 52, and Hybrid), interactive Add/Remove Trackers and Manual Add Peer (`ip:port`) controls in `details.rs`, `RemoteDaemonBackend`, and cross-platform Unix disk-space detection.
- **Privacy & Network Hardening**:
  - Added `O(log N)` IPv4/IPv6 `IpFilter` (`.p2p`, eMule `.dat`, CIDR), pure-Rust SOCKS5 (RFC 1928/1929) & HTTP `CONNECT` `ProxySocketFactory`, VPN Kill-Switch `InterfaceBindConfig` / `BoundSocketFactory`, `EncryptionMode` (`Disabled`/`Preferred`/`Required`), and `anonymous_mode`.
- **Organization, Automation & Arr-Stack Ecosystem**:
  - Added `MetadataStore` (Categories, Tags, Watch Folders), shell-free `hooks.rs` (`%N/%F/%D/%I/%L/%T`), zero-dependency RSS 2.0/Atom parser & rule engine (`rss.rs`), Torznab/Jackett/Prowlarr search (`search.rs`), and SRT→WebVTT sibling subtitle auto-discovery (`subtitles.rs`).
  - Added **qBittorrent Web API v2 Compatibility Shim** (`/api/v2/*` in `clients/bt_webui/src/qbit_compat.rs`) for drop-in Sonarr/Radarr/Prowlarr/mobile app compatibility.
- **Embedded `#![no_std]` & Attributes Architecture**:
  - Unlocked `#![no_std]` `embedded = ["utp", "mse", "v2"]` feature profile with `MonotonicClock`, `EntropySource`, `const SpinLock`, `CancellationToken`, supervised peer workers (`catch_unwind`), `VirtualSwarm`, `#![no_std]` `parse_peer_client`, and `bt_daemon --allowed-root` confinement.
- **Examples & Scripts Organization**:
  - Added 5 new self-contained runnable showcase examples (`privacy_security_example`, `v2_merkle_upgrade_example`, `super_seeding_events_example`, `webtorrent_virtual_swarm_example`, `utp_transport_example`), bringing the workspace to 13 examples, moved `install.ps1` / `install.sh` into `scripts/`, and added one-step Web UI launchers (`scripts/run_webui.bat`, `scripts/run_webui.sh`), `HttpOnly; SameSite=Strict` WebUI cookie auth, and **Upload Torrent File** (`POST /api/torrents/upload`).

### Performance
- **Size & Speed Refactor**: Hybrid release profile (`opt-level = "z"` workspace + `opt-level = 3` on `bittorrent-rs`) reduced total 5-binary release size by 17% (Windows installer down from 7.15 MB → 6.72 MB), plus LRU file-handle cache & `O(log F)` lookup in `DiskBlockStorage`, `BTreeMap::range` lock-free flushes in `CachedBlockStorage`, and stack wire encoding (`PeerMessage::encode_to_stack`).

### Fixed
- **Desktop Client (`torrent_client`)**: Fixed browser `magnet:` link and OS `.torrent` file association launches not opening the Add Torrent modal on single-argument startup, and resolved relative `download_dir` paths against the user's `Downloads` folder to prevent `Access is denied (os error 5)` when launched from read-only install directories.
- **Sync Hub (`sync_hub`)**: Canonicalized watched root path in `DirectoryWatcher` to fix macOS FSEvents `/var` → `/private/var` symlink prefix mismatches.

### Security
- **CVE & Protocol Vulnerability Remediation (49-Test Security Suite)**:
  - Hardened `.torrent` and `.fastresume` path parsers against path traversal, null-byte delimiter injection, and absolute path segments (CVE-2009-1760, CVE-2015-5224).
  - Enforced canonicalized root/symlink confinement across `file_allocation.rs`, `disk_block_storage.rs`, `torrent_builder.rs` (`add_dir` skips symlinks & caps nesting depth at 64), `bt_daemon` `delete_data`, and `torrent_client` removal flows.
  - Bounded Bencode and BEP 52 `file tree` recursion depth, BEP 53 `so=` range expansion, Magnet URL schemes (`tr=`/`ws=`/`xs=`/`as=`) & list counts, BEP 47 `num_pieces`, BEP 9 `metadata_size`, BEP 52 Merkle `proof_layers`/uncles & `.layers` binary decoder (`num_layers <= 64`, checked arithmetic), `TorrentUpgrader` piece lengths, and checked arithmetic for total sizes and storage capacities.
  - Hardened peer wire (`Request` length/bounds, `Bitfield` spare bits, `HaveAll` spare-bit masking, `Have`/`Suggest`/`AllowedFast` bounds & 64-entry caps, `Peer.extension_ids` cap, `protocol_strikes`), uTP (`version == 1`, `MAX_UTP_EXTENSIONS = 16`, SACK length validation), UDP/HTTP tracker decoders (truncation, response cap, port-0/peer-flood filtering, CRLF/scheme checks), PEX, BEP 14 LSD (`parse_lsd_announcement` request-line/size/port checks), UPnP HTTP & SOAP (CRLF injection & 256 KiB bounded reads), DHT (transaction ID cap, `DhtRateLimiter`, compact node filtering/64-node cap, BEP 42 CRC32C IP-bound node IDs), Holepunch (invalid endpoint rejection), WebRTC/WebTorrent (4 MiB read buffer cap, UTF-8-safe `peer_id` slicing, saturating scrape totals, 256 KiB JSON cap), and MSE/PE (`crypto-bigint 0.7`, `DiffieHellman::validate_public_key`, `compute_shared_secret_checked`, `Rc4::new_drop1024`, empty-key `Rc4` safety, `Drop` zeroization).
  - Added `SwarmManager` IP auto-banning (`ban_ip`, `is_ip_banned`), disabled automatic HTTP 30x redirects in `UreqHttpClient`, added connect-time DNS-validating `PublicOnlyHttpClient`, wired `SessionConfig::block_private_tracker_ips` across `Tracker` and `WebSeed`, enabled `#![deny(unsafe_code)]` on `bittorrent-rs`, expanded protocol fuzzing (`library/tests/fuzz_protocol_tests.rs`), and added automated `cargo audit` CI workflow (`.github/workflows/security.yml`).
- **Local Service & IPC Hardening**:
  - `bt_webui`: Enabled default startup 64-hex-character Bearer authentication token (`--auth-token`, `BT_WEBUI_TOKEN`, `--no-auth`, `?token=`) with constant-time verification, `Host`/`Origin` DNS-rebinding & CSRF checks, `X-Frame-Options: DENY`, and canonical hex `info_hash` validation.
  - `bt_daemon` & `StreamServer`: Enforced Windows Named Pipe owner-only SDDL DACL + `PIPE_REJECT_REMOTE_CLIENTS`, Unix `0o600` socket permissions, 64 KiB IPC frame cap, 32-client IPC/stream concurrency caps, loopback-only streaming defaults, 16 KiB / 128-header caps, inverted-range `416`, and non-wildcard CORS.

### Refactored
- **DRY Consolidation**: Backed `Bencode` with `BencodeTokenizer`, added `BNode::dict_get_int`/`dict_get_str`, consolidated shared Bencode encoders, Merkle hashing (`hash_pair`, `reduce_layer`), DHT/UDP announcer/uTP SACK helpers, `torrent_client_shared::{extract_file_infos, ConcurrencyGuard}`, and `bt_daemon` `with_engine`.
- **SOLID Architecture**: Added `HttpClient::get_range` and `WebSeedDownloadParams` (DIP), `DaemonClient`/`IpcDaemonClient` (DIP), `StateRepository`/`InMemoryStateRepository` (DIP/ISP), `ExtensionHandler`/`ExtensionRegistry` (`UtMetadataHandler`, `UtPexHandler`, `UtHolepunchHandler`) (OCP), decomposed `utp.rs` into `utp/{mod,header,congestion,socket}.rs` (SRP), and extracted `clients/bt_webui/src/lib.rs` for testability.

### Documentation
- Added `docs/SECURITY-ARCHITECTURE.md` (49-test CVE mitigation matrix), `docs/PRIVACY-AND-NETWORKING.md`, `docs/AUTOMATION-AND-INTEGRATIONS.md`, and `examples/README.md` (13 examples).
- Updated `SECURITY.md`, `docs/DAEMON-AND-WEBUI.md`, `docs/ARCHITECTURE.md`, `docs/API-REFERENCE.md`, `docs/USER-GUIDE.md`, `docs/UTP.md`, `docs/ENCRYPTION.md`, `docs/STREAMING.md`, `docs/PACKAGING-AND-DISTRIBUTION.md`, `docs/README.md`, and `README.md`.
- Added `//!` module-level documentation headers across all workspace Rust source files.

## [0.3.0] - 2026-10-27

### Added
- **Cross-Platform Packaging & Distribution Suite**:
  - Universal Python release dispatcher (`packaging/package.py`) supporting automatic platform detection and configurable target builds.
  - Windows release packaging automation (`packaging/windows/package_release.ps1`, `packaging/windows/installer.iss`) producing Inno Setup 6 installers and portable `.zip` archives.
  - Linux release packaging (`packaging/linux/package_release.sh`, `packaging/linux/build_deb.sh`) generating Debian `.deb` packages, portable `.tar.gz` archives, Freedesktop `.desktop` entries, and `systemd` service units.
  - macOS application bundle packaging (`packaging/macos/package_release.sh`, `packaging/macos/Info.plist`) creating `.app` bundles, `.dmg` disk images, and `launchd` service agents.
  - Single-command scripted installers: POSIX `install.sh` (Linux, macOS, BSD) and PowerShell `install.ps1` (Windows) with service configuration and desktop launcher generation.
  - Comprehensive documentation in `docs/PACKAGING-AND-DISTRIBUTION.md`.
- **Workspace Version Bump**:
  - Bumped workspace crates, client suites, examples, packaging manifests, and UI dialogs from `0.2.0` to `0.3.0`.

## [0.2.0] - 2026-10-19

### Added
- **Release Automation & CI/CD Pipeline**:
  - Implemented multi-OS GitHub Actions CI workflow (`.github/workflows/ci.yml`) testing Linux, Windows, and macOS with strict formatting (`cargo fmt --check`), clippy (`-D warnings`), `#![no_std]` compilation (`cargo check -p bittorrent-rs --no-default-features`), and all workspace tests.
  - Implemented automated cross-platform release workflow (`.github/workflows/release.yml`) producing pre-compiled archive bundles (`.zip` for Windows, `.tar.gz` for Linux/macOS) with SHA-256 checksums (`SHA256SUMS.txt`) and automatic GitHub Release drafting on version tags.
- **Desktop Client Polish (`torrent_client`)**:
  - Native application window & taskbar icon dynamically generated at 64x64 RGBA.
  - Interactive sortable columns (`Name`, `Progress`, `Size`, `Status`, `↓ Speed`, `↑ Speed`, `Peers`) with ascending/descending toggle indicators.
  - Preferences & Settings modal (`AppSettings`) with storage configuration, listening port adjustments, DHT/LSD/uTP protocol toggles, and Message Stream Encryption (MSE).
  - Safe removal confirmation modal with optional permanent file deletion from disk.
  - Global keyboard shortcuts (`Ctrl+O`/`Cmd+O` for opening files, `Ctrl+,`/`Cmd+,` for Settings, `Space` for pause/resume, `Delete` for removing torrents).
- **Daemon & WebUI Hardening**:
  - Added Linux `systemd` service unit template (`clients/bt_daemon/bt-daemon.service`) with sandboxing protections (`NoNewPrivileges`, `ProtectSystem=strict`).
  - Added `/api/health` JSON endpoint and `--host` / `-H` custom IPv4 address binding support to `bt_webui`.
- **Project Governance & Legal Assets**:
  - Dual open-source licensing: `LICENSE-MIT` and `LICENSE-APACHE`.
  - Added `SECURITY.md` vulnerability reporting guidelines, `CONTRIBUTING.md` developer workflow, and `CODE_OF_CONDUCT.md` Contributor Covenant v2.1.
  - Created comprehensive `docs/USER-GUIDE.md` covering CLI, daemon, web dashboard, and desktop GUI client.
- **Code Hygiene & #![no_std] Hardening**:
  - Extracted `PeerDetails` into dedicated `library/src/network/peer_details.rs` module, resolving all `#![no_std]` compilation errors.
  - Standardized workspace clippy lints in root `Cargo.toml` and fixed all clippy warnings across all 14 crates in the workspace.
- Implemented BEP 38 / WebTorrent Dynamic WebSeed Failover & Mirror Health Tracker (`WebSeedMirrorTracker`, `MirrorHealthProfile`, `MirrorHealthSummary`), providing multi-source HTTP fallback routing, exponential circuit-breaker cooldown backoff, real-time EMA latency smoothing, and dynamic health-based mirror ranking across WebSeed endpoints.
- Integrated dynamic mirror selection and runtime fallback in `webseed::start_webseed_loop`, automatically routing requests to fastest healthy mirrors, bypassing failing endpoints, and probing recovering endpoints.
- Added WebSeed health tracker configuration in `SessionConfig` and `TorrentSessionBuilder` (`enable_webseed_health_tracker`, `webseed_failure_threshold`, `webseed_base_cooldown_secs`, `webseed_max_cooldown_secs`, `webseed_timeout_secs`) and runtime management APIs in `TorrentSession` (`webseed_mirror_summary`, `add_webseed`, `remove_webseed`).
- Created dedicated integration test suite `library/tests/webseed_failover_tests.rs` (6/6 tests passing).
- Implemented Endgame Mode Multi-Source Adaptive Erasure Caching (`AdaptiveErasureStaging`, `StagedBlock`, `BlockArrivalOutcome`, `EndgameStagingMetrics`, `SwarmLatencyProfiler`, `PeerLatencyProfile`, `PeerLatencySummary`) providing predictive erasure block staging, RFC 6298 EMA RTT/jitter latency profiling, and Expected Completion Time (ECT) tracking to eliminate tail completion stalls on slow peer pipelines.
- Integrated straggler detection and predictive preemption in `TorrentContext::next_block_request_for_peer`, proactively detecting in-flight blocks exceeding their completion window and cloning them to faster peers.
- Added in-memory redundant duplicate block absorption in `TorrentContext::process_piece_block` and targeted `Cancel` broadcasting, preventing redundant disk writes and hash verifications when late duplicate blocks arrive from preempted peers.
- Added configuration options in `SessionConfig` and `TorrentSessionBuilder` (`enable_adaptive_endgame`, `endgame_straggler_ratio`, `endgame_max_clones_per_block`) and runtime telemetry APIs in `TorrentSession` (`endgame_metrics`, `swarm_latency_summary`).
- Created dedicated integration test suite `library/tests/endgame_erasure_tests.rs` (6/6 tests passing).
- Implemented BEP 53 Selective Magnet Download & Range-Based Metadata Fetching (`MagnetLink::select_only`, `parse_bep53_select_only`, `format_bep53_select_only`, `MetadataRangeFetcher`, `PartialMetadataManifest`, `BEP53SelectionEvaluation`), enabling selective downloading via `so=` query parameters, canonical contiguous range compression serialization, multi-peer metadata range pipelining, expedited partial file manifest parsing, and comprehensive byte/piece savings evaluation.
- Added selective download configuration and runtime methods in `TorrentSessionBuilder` (`select_files`, `select_file_range`, `metadata_pipeline_depth`, `metadata_request_timeout`) and `TorrentSession` (`selected_files`, `select_files`, `bep53_evaluation`).
- Integrated BEP 53 selection filtering into `TorrentContext` (`selected_file_indices`, `set_selected_files`, `apply_bep53_file_selection`), ensuring unselected files are marked `FilePriority::Skip` and non-overlapping pieces are skipped in piece selectors (`RarestFirstSelector`, `SequentialSelector`, `StreamingPieceSelector`).
- Extended CLI companion command `bt-cli magnet-info <magnet-uri> [--select <indices>]` to inspect BEP 53 file selection and rewrite updated Magnet URIs.
- Implemented Asynchronous Piece Hash Verification Worker Pool (`HashVerificationPool`, `PieceVerificationJob`, `PieceVerificationResult`, `VerificationPoolMetrics`, `RecheckProgress`) providing multi-threaded background SHA-1 and v2 SHA-256 Merkle root verification offloaded from the cooperative async event loop, bounded queue depth tracking, telemetry counters, and thread-safe worker shutdown.
- Added parallel whole-torrent piece rechecking (`recheck_pieces_parallel`, `recheck_pieces_blocking`, `create_torrent_bitfield_parallel`) with real-time atomic progress monitoring and throughput reporting.
- Integrated in-flight piece verification guard set (`pieces_verifying`, `is_piece_verifying`, `mark_piece_verifying`) in `TorrentContext` and piece selectors (`RarestFirstSelector`, `SequentialSelector`, `StreamingPieceSelector`) to prevent redundant duplicate block requests and downloads while pieces are in-flight in verification worker threads.
- Added verification pool configuration options in `SessionConfig` and `TorrentSessionBuilder` (`enable_async_verification`, `verification_workers`, `verification_queue_capacity`) and session APIs in `TorrentSession` (`drain_verification_results`, `verification_metrics`, `recheck_pieces`).
- Added CLI companion command `bt-cli recheck <torrent-path> <data-dir> [--workers <N>]` with parallel hashing, real-time progress bars, and throughput reporting.
- Implemented BitTorrent v2 Piece Layers Disk Cache & Peer Wire Serving (`PieceLayersDiskCache`, `PieceLayersCacheMetrics`, `encode_layers`, `decode_layers`, `reconstruct_tree_from_piece_layer`) providing two-tier LRU memory and disk-backed caching with binary `.layers` format and SHA-256 integrity checksums, automatic ancestor layer reconstruction from piece layers, and direct BEP 52 `hash_request` peer wire serving.
- Extended `SessionConfig` and `TorrentSessionBuilder` with `v2_piece_layers_cache_enabled`, `v2_piece_layers_cache_dir`, and `v2_piece_layers_cache_max_mb`.
- Integrated `handle_hash_request`, `register_file_merkle_tree`, and `register_piece_layer` into `TorrentContext`.
- Added layer disk cache inspection and summary telemetry to `bt-cli v2-info`.
- Implemented WebTorrent Magnet URI Web-Seed & WebSocket Tracker Injector (`WebTorrentMagnetInjector`, `MagnetUriBuilder`, `TrackerExtractionReport`, `InjectionSummary`) supporting automated extraction of BEP 19 WebSeeds (`ws=`), exact sources (`xs=`), and WebSocket trackers (`wss://`/`ws://`), canonical RFC 3986 percent-encoding serialization, BEP 52 v1/v2 dual-hash parsing in hybrid swarms, and automatic public WebTorrent signaling injection with instant bridge pre-offer generation.
- Added CLI companion command `bt-cli magnet-info <magnet-uri> [--inject-webtorrent] [--web-seed <url>]` for inspecting, analyzing, and rewriting Magnet URIs with injected WebSeeds and WebSocket trackers.
- Implemented uTP SACK Dynamic Out-of-Order Packet Pipeline & Burst Loss Recovery (`UtpSocketAdapter`, `LedbatCongestionController`, `UtpPipelineMetrics`, `LossRecoveryState`, `detect_receive_gaps`) featuring SACK-driven fast loss detection without RTO delay, RFC 6298 microsecond RTT/RTO tracking with exponential backoff, burst loss scaling (`0.65 * cwnd`), and bounded out-of-order reassembly buffers protecting against memory exhaustion attacks.
- Implemented BitTorrent v2 Hash-Tree Torrent Exporter & Infohash Upgrade Tool (`TorrentUpgrader`, `TorrentExportFormat`, `TorrentUpgradeReport`) with BEP 52 Merkle tree generation, piece layers calculation, dual Magnet URI generation, and `TorrentSession::export_torrent` direct session export.
- Added CLI companion commands `bt-cli upgrade <input.torrent> <data-dir>` and `bt-cli v2-info <torrent-path>` for inspecting and upgrading torrent files offline.
- Implemented full WebTorrent WebSocket tracker signaling (`wss://`/`ws://`) and cross-swarm bridge mode (`WebTorrentBridge`) connecting desktop BitTorrent swarms with browser WebRTC Data Channels.
- Added Holepunch Extension (BEP 55: `ut_holepunch`) for peer-to-peer NAT traversal via intermediate rendezvous relay peers.
- Created `docs/API-STABILITY.md` to document the stable public API versus internal API surfaces.
- Comprehensive inline Rustdoc comments across `TorrentSession`, `TorrentSessionBuilder`, `TorrentContext`, and `Tracker`, including `# Examples`, `# Errors`, and `# Panics` sections.

### Refactored
- Added segregated `BlockReader` and `BlockWriter` traits to `io_traits.rs` to adhere to the Interface Segregation Principle (ISP).
- Introduced `SwarmReadAccess`, `PieceWriteAccess`, and `SessionStatusQuery` trait views on `TorrentContext`.
- Extracted `Announcer` trait to support extensible tracker announcer implementations (OCP).
- Added comprehensive SOLID refactoring plan in `docs/solid-refactor-plan.md`.

### Fixed
- Fixed transfer rate flickering to 0 B/s in `TorrentContext` by applying Exponential Moving Average (EMA) smoothing (70% previous, 30% sample) and graceful rate decay rather than instantaneous resets when no block completed in an update interval.
- Fixed peer discovery staying at 0 peers:
  - Fixed premature state check in `Tracker::queue_new_peers` that was silently discarding all peers discovered on initial announce because `TorrentSession::start_download` had not yet transitioned `TorrentContext` status from `Initialised` to `Downloading`.
  - Moved `context.start_downloading()` to the start of `TorrentSession::start_download()` so the session is in active downloading state before peer worker receivers, DHT, and tracker announcers start.
  - Relaxed worker candidate receiver in `session.rs` to accept peers unless the session is explicitly paused or ended.
  - Enhanced `Tracker::announce_with_fallback` to accumulate and deduplicate peer candidates across all configured tier trackers instead of stopping prematurely at the first tracker if it returned 0 peers.
  - Fixed `TorrentContext::add_peer` return value when inserting into `peer_swarm` and added handshake read retries in `peer_network.rs`.
- Fixed peer connections dropping and resetting:
  - Expanded `worker.rs` peer message buffer from 16 KiB to 128 KiB to support large bitfields and extended handshakes without parse errors.
  - Increased block request timeout from 2s to 15s to prevent premature cancellations and choking.
  - Fixed premature peer loop breakout in `worker.rs` when downloads complete, allowing seed connections to remain active.
  - Added partial-frame retry in `peer_network.rs` (`read_exact` and `read_message`) on `WouldBlock`/`TimedOut` to prevent stream framing desynchronization.
  - Added peer count retention grace period in `SessionState` and stabilized UI status bar speed aggregation in `app.rs`.
- Fixed 15-second delay when adding or restoring torrent connections:
  - Offloaded initial tracker announcement from `TorrentSession::start_download` into the background asynchronous executor task spawned by `start_reannounce_loop`, allowing session creation and UI addition to return instantly in < 1ms without blocking on external tracker network round-trips.
  - Streamlined `Tracker::announce_with_fallback` failover by avoiding redundant multi-attempt retry delays per tracker endpoint, failing over immediately to secondary tiers when a tracker is unreachable.
- Fixed 10-second hang when closing the client application window:
  - Replaced `Arc<Mutex<TcpStream>>` in `TcpSocket` with `Arc<TcpStream>`, allowing `close()` to trigger an immediate `shutdown(Shutdown::Both)` on the underlying OS socket. This unblocks active peer worker `read` calls immediately without waiting for mutex locks or 5-second socket read timeouts.
  - Added clean termination (`std::process::exit(0)`) in desktop client `on_exit` handler after stopping active sessions and saving application configuration, instantly halting daemon UDP/DHT listeners without delaying window closure.
