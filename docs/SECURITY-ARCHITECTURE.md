# Security Architecture & Hardening Reference

This document is the authoritative security architecture reference for the **BitTorrent-rs** workspace (`bittorrent-rs`, `bt_daemon`, `bt_webui`, `torrent_client`, `torrent_client_shared`, and `sync_hub`). It defines the threat model, trust boundaries, CVE/vulnerability mitigation matrix, local service isolation controls, unsafe-code policy, and continuous security verification pipeline.

For vulnerability reporting instructions and supported versions, see [`SECURITY.md`](../SECURITY.md).

---

## 1. Threat Model & Trust Boundaries

A BitTorrent client processes adversarial inputs across multiple untrusted boundaries simultaneously:

| Trust Boundary | Untrusted Inputs | Primary Threats |
| :--- | :--- | :--- |
| **Metadata & Resume Parsers** | `.torrent` files, Magnet URIs (BEP 9 / BEP 53), `.fastresume` files, BEP 52 `.layers` caches | Path traversal / arbitrary file write, symlink escape, integer overflow, stack exhaustion via deep nesting, OOM via unbounded allocations |
| **Peer Wire & Transport Protocols** | TCP/uTP/WebRTC peer frames, BEP 3/6/9/10/11/52/55 messages, MSE/PE DH handshakes | OOM via oversized blocks/metadata/bitfields, out-of-bounds piece indexing, CPU/memory amplification, degenerate DH keys, protocol abuse |
| **Discovery & Network Edge** | HTTP/UDP/WebSocket trackers, WebSeeds, Kademlia DHT (BEP 5/32), LSD (BEP 14), UPnP/NAT-PMP | SSRF to RFC 1918/loopback/metadata IPs, UDP amplification/reflection, CRLF header injection, unbounded HTTP responses |
| **Local Control Plane & Media Services** | `bt_webui` HTTP/REST/SSE gateway, `bt_daemon` IPC socket/named pipe, embedded HTTP 206 streaming server | DNS rebinding, CSRF/clickjacking, unauthorized local/LAN control, cross-user IPC hijacking, directory escape during `delete_data` |

---

## 2. CVE & Vulnerability Mitigation Matrix

All 49 regression and hardening tests in [`library/tests/security_vulnerability_tests.rs`](../library/tests/security_vulnerability_tests.rs) (plus HTTP streaming security tests in [`clients/torrent_client_shared/src/stream.rs`](../clients/torrent_client_shared/src/stream.rs)) verify that the following vulnerability classes remain closed:

| Vulnerability Class / Reference | Enforcing Module(s) | Mitigation Summary | Regression Test(s) |
| :--- | :--- | :--- | :--- |
| **Path Traversal & Null-Byte Injection** (CVE-2009-1760, CVE-2015-5224) | `library/src/core/metainfo.rs`, `library/src/storage/fast_resume.rs` | Rejects `..`, root/drive prefixes, backslashes, control chars, and `\0` in `.torrent` file paths and `.fastresume` paths; rejects absolute segments rather than silently stripping them. | `test_vuln_metainfo_null_byte_delimiter_injection_rejected`, `test_vuln_metainfo_absolute_path_segment_not_silently_stripped`, `test_hardening_fast_resume_rejects_absolute_and_traversal_paths` |
| **Symlink & Root Directory Confinement** (CWE-59, CWE-674) | `library/src/storage/file_allocation.rs`, `library/src/storage/disk_block_storage.rs`, `library/src/core/torrent_builder.rs`, `clients/bt_daemon/src/session_pool.rs`, `clients/torrent_client/src/engine.rs` | Canonicalizes download roots and every target path before allocation, disk I/O, or `delete_data`; `TorrentBuilder::add_dir` skips symlinks (`file_type().is_symlink()`) and caps directory nesting at 64 levels. | `test_hardening_file_allocation_confinement_rejects_escape`, `test_vuln_torrent_builder_add_dir_bounds_depth_and_skips_symlinks` |
| **Deep Bencode / v2 File-Tree Recursion** | `library/src/utils/bencode.rs`, `library/src/core/metainfo.rs` | Enforces bounded recursion depth in zero-copy Bencode parsing and BEP 52 `file tree` traversal to prevent stack overflow. | `test_vuln_v2_file_tree_excessive_nesting_rejected` |
| **Integer Overflow in File Sizes & Storage Capacity** | `library/src/core/metainfo.rs`, `library/src/storage/disk_block_storage.rs`, `library/src/core/torrent_upgrader.rs` | Uses checked arithmetic (`checked_add`, `checked_mul`, `saturating_*`) for total torrent length, disk storage capacity, and `TorrentUpgrader` piece lengths. | `test_vuln_metainfo_total_size_integer_overflow_rejected`, `test_vuln_disk_block_storage_total_capacity_no_overflow`, `test_vuln_torrent_upgrader_excessive_piece_length_rejected` |
| **Invalid Tracker URL Schemes, CRLF, HTTP Redirect & DNS-Rebinding SSRF** (CWE-918, CWE-93) | `library/src/core/metainfo.rs`, `library/src/network/announcer.rs`, `library/src/network/tracker.rs`, `library/src/utils/io_traits.rs`, `library/src/utils/util.rs`, `library/src/session/webseed.rs`, `library/src/session/config.rs` | Restricts tracker schemes to `http`, `https`, `udp`, `ws`, `wss`; disables automatic HTTP 30x redirects in `UreqHttpClient` (`redirects(0)`); provides connect-time DNS-validating `PublicOnlyHttpClient`; enforces `SessionConfig::block_private_tracker_ips` in `Tracker` and `WebSeed`. | `test_vuln_metainfo_invalid_tracker_url_schemes_rejected`, `test_hardening_ssrf_private_ip_egress_filter`, `test_vuln_http_announcer_crlf_and_invalid_scheme_rejected`, `test_vuln_http_client_302_redirect_ssrf_blocked`, `test_hardening_public_only_http_client_blocks_loopback_and_private_targets` |
| **Peer Wire Request / Bitfield / Have / BEP-6 Fast Extension Bounds** (CVE-2008-0646, BEP 6) | `library/src/network/peer.rs`, `library/src/network/peer_message.rs` | Caps `Request` length (`<= 128 KiB`), enforces exact `Bitfield` length with zeroed spare bits, masks spare bits on `HaveAll`, rejects OOB `Have`/`Suggest`/`AllowedFast` indices (incrementing `protocol_strikes`), and caps `suggested_pieces`/`allowed_fast_pieces` at 64 entries. | `test_vuln_peer_request_oversized_or_oob_length_rejected`, `test_vuln_peer_bitfield_spare_bits_and_wrong_length_rejected`, `test_vuln_peer_have_out_of_bounds_index_rejected`, `test_vuln_peer_fast_extension_suggest_and_allowed_fast_bounded_and_in_bounds`, `test_vuln_peer_have_all_masks_spare_trailing_bits` |
| **BEP 9 / BEP 10 Metadata & Extension Exhaustion** | `library/src/network/metadata_fetcher.rs`, `library/src/network/metadata_manager.rs`, `library/src/network/extension_handler.rs`, `library/src/network/peer.rs` | Bounds `metadata_size` (`MAX_METADATA_SIZE = 10 MiB`), validates piece indices with checked offsets, and caps `Peer.extension_ids` map entries. | `test_vuln_peer_extended_oversized_metadata_size_rejected`, `test_hardening_peer_extension_ids_capped`, `test_vuln_partial_metadata_manifest_overflow_no_panic`, `test_vuln_metadata_manager_unbounded_size_and_overflow_rejected` |
| **BEP 53 Magnet Range Explosion, URL Schemes & List Flood** (CWE-918, CWE-770) | `library/src/core/magnet.rs` | Bounds `so=` range expansion, filters `tr=` to `http`/`https`/`udp`/`ws`/`wss` and `ws=`/`xs=`/`as=` to `http`/`https` without CR/LF/NUL, and caps each URL list at 64 entries. | `test_vuln_magnet_bep53_range_explosion_bounded`, `test_vuln_magnet_invalid_url_schemes_and_tracker_flood_rejected` |
| **BEP 47 Fast-Resume OOM** | `library/src/storage/fast_resume.rs` | Rejects negative or oversized `num_pieces` before allocating bitfields. | `test_vuln_fast_resume_negative_and_oversized_num_pieces_rejected` |
| **BEP 52 Merkle Proof, `.layers` Cache & Layer OOM** (CWE-770, CWE-190) | `library/src/core/merkle.rs`, `library/src/storage/piece_layers_cache.rs` | Bounds `proof_layers` and uncle counts; rejects incomplete proofs; caps `.layers` `num_layers <= 64` before allocating and uses checked arithmetic for `hash_count * 32`. | `test_vuln_merkle_generate_hashes_proof_layers_oom_bounded`, `test_vuln_merkle_verify_hashes_rejects_incomplete_proof_and_excessive_uncles`, `test_vuln_piece_layers_decode_excessive_num_layers_and_overflow_rejected` |
| **BEP 15 UDP Tracker Truncation** | `library/src/network/announcer.rs` | Validates minimum packet lengths and transaction IDs before unpacking UDP tracker replies. | `test_vuln_udp_tracker_truncated_response_no_panic` |
| **BEP 29 uTP Header, Extension Flood & SACK Validation** | `library/src/network/utp/header.rs`, `library/src/network/utp/socket.rs` | Requires `version == 1`, caps chained extensions at `MAX_UTP_EXTENSIONS = 16`, validates SACK lengths (`>= 4` and multiple of 4), and bounds out-of-order buffers (`128` packets). | `test_vuln_utp_header_version_extension_flood_and_malformed_sack_rejected` |
| **MSE / PE Degenerate DH, RC4-drop1024 & Empty RC4 Key** (CWE-327) | `library/src/network/mse.rs`, `library/src/session/worker.rs` | Enforces `2 <= remote_pub <= PRIME - 2` via `validate_public_key` / `compute_shared_secret_checked`, discards initial 1024 keystream bytes (`Rc4::new_drop1024`), handles empty RC4 keys without panicking, and zeroizes key material on `Drop`. | `test_vuln_mse_rc4_empty_key_no_panic`, `test_hardening_mse_dh_rejects_degenerate_public_keys`, `test_hardening_mse_rc4_drop1024_discards_initial_keystream` |
| **DHT Reflection, Flood, Compact Nodes & BEP 42 Sybil Hardening** (CVE-2018-25044, BEP 42) | `library/src/network/dht.rs` | Rejects oversized transaction IDs (`t`), applies per-IP `DhtRateLimiter`, filters port-0/unspecified/multicast/broadcast compact nodes and caps decoded nodes at `64`, and provides BEP 42 CRC32C IP-bound node IDs (`generate_bep42_node_id`, `verify_bep42_node_id`). | `test_vuln_dht_oversized_tid_reflection_rejected`, `test_hardening_dht_per_ip_rate_limiter`, `test_vuln_dht_compact_nodes_filter_port_zero_invalid_ips_and_cap_flood`, `test_hardening_dht_bep42_node_id_generation_and_verification` |
| **BEP 14 LSD Forged & Oversized Packets** (CWE-20) | `library/src/network/lsd.rs` | Requires `BT-SEARCH * HTTP/1.1` request line, enforces 1024-byte and 32-line caps, and rejects port-0 announcements (`parse_lsd_announcement`). | `test_vuln_lsd_forged_non_bt_search_and_oversized_packets_rejected` |
| **UPnP HTTP & SOAP CRLF Injection & Unbounded Response** (CVE-2025-54310, CWE-93, CWE-770) | `library/src/network/nat.rs` | Rejects `\r`/`\n`/`\0` in UPnP control URLs, paths, hosts, service types, and SOAP actions; caps both HTTP description and SOAP response reads at 256 KiB. | `test_vuln_upnp_url_crlf_injection_rejected`, `test_vuln_upnp_fetch_http_resource_response_bounded`, `test_vuln_upnp_soap_crlf_injection_and_unbounded_response_rejected` |
| **PEX & HTTP Tracker Peer Flood / Port 0** | `library/src/network/pex.rs`, `library/src/network/announcer.rs` | Drops port-0 peers, caps decoded peer counts, and limits HTTP tracker response body size. | `test_vuln_pex_port_zero_and_peer_flood_bounded`, `test_vuln_http_tracker_client_oversized_response_rejected`, `test_vuln_http_tracker_decode_port_zero_and_peer_flood_bounded` |
| **BEP 55 Holepunch Invalid Endpoints** | `library/src/network/holepunch.rs` | Rejects unspecified, loopback, multicast, and port-0 endpoints in `ut_holepunch` messages. | `test_hardening_holepunch_rejects_invalid_endpoints` |
| **WebRTC Buffer Exhaustion & Signaling Parser DoS** (CWE-125, CWE-190, CWE-770) | `library/src/network/webrtc.rs` | Caps inbound WebRTC read buffer at 4 MiB, uses UTF-8-safe char slicing for `peer_id`, saturating arithmetic in scrape totals, and a 256 KiB JSON payload cap. | `test_hardening_webrtc_read_buffer_bounded`, `test_vuln_webtorrent_utf8_peer_id_panic_scrape_overflow_and_oversized_json` |
| **Swarm IP Auto-Banning** | `library/src/core/swarm_manager.rs` | Automatically bans abusive peer IPs (`ban_ip`, `is_ip_banned`) when protocol strike thresholds are exceeded. | `test_hardening_swarm_manager_ip_auto_ban_and_rejection` |
| **DNS Rebinding, CSRF & HTTP Streaming Hardening** (Transmission DNS Rebinding, CVE-2026-38978) | `clients/bt_webui/src/lib.rs`, `clients/torrent_client_shared/src/stream.rs`, `clients/bt_daemon/src/stream_server.rs` | Loopback-only defaults, strict `Host`/`Origin` validation, `X-Frame-Options: DENY`, Bearer token auth, 16 KiB / 128-header request caps, inverted-range `416`, and 32-stream concurrency limit. | Unit tests in `clients/torrent_client_shared/src/stream.rs` and `clients/bt_webui/src/lib.rs` |

---

## 3. Local Service & IPC Isolation

### 3.1 `bt_webui` Gateway
- **Default Loopback Binding**: Binds to `127.0.0.1:8080` unless `--host` / `-H` is explicitly supplied.
- **Default Bearer & `SameSite=Strict` Cookie Authentication**: Generates a cryptographically random 64-hex-character token at startup (printed to stdout) unless overridden via `BT_WEBUI_TOKEN`, `--auth-token <token>`, or explicitly disabled with `--no-auth`. `GET /` sets `Set-Cookie: bt_webui_token=<token>; HttpOnly; SameSite=Strict; Path=/` with `Cache-Control: no-store` for seamless local browser sessions. Token verification uses constant-time comparison (`constant_time_eq`) across `Authorization: Bearer <token>`, `?token=<token>`, and the `bt_webui_token` cookie.
- **Upload Validation (`POST /api/torrents/upload`)**: Caps uploaded `.torrent` payloads at 10 MiB and sanitizes filenames (`file_name()` + ASCII allowlist + `.torrent` suffix) before writing to an isolated temp upload directory.
- **DNS Rebinding, CSRF & Clickjacking Guards**: Middleware validates `Host` and `Origin` headers against loopback/expected origins, attaches `X-Frame-Options: DENY` and `X-Content-Type-Options: nosniff`, and validates hex-encoded `info_hash` route parameters (40 or 64 hex characters).
- **Privacy & Egress Hardening (v0.4.0)**: See [`PRIVACY-AND-NETWORKING.md`](PRIVACY-AND-NETWORKING.md) for `IpFilter` blocklists, VPN Kill-Switch (`BoundSocketFactory`), SOCKS5/HTTP proxy (`ProxySocketFactory`), `EncryptionMode::Required`, and shell-free post-download hooks (`hooks.rs`).

### 3.2 `bt_daemon` IPC & Streaming
- **Windows Named Pipes**: Created with `PIPE_REJECT_REMOTE_CLIENTS` and an owner-only SDDL DACL (`D:P(A;;GA;;;OW)(A;;GA;;;SY)`), blocking remote network clients and other local Windows accounts.
- **Unix Domain Sockets**: Socket file permissions are restricted to `0o600` (owner read/write only).
- **Resource Caps**: IPC frames are capped at **64 KiB** and concurrent IPC clients are capped at **32** (enforced via `ConcurrencyGuard`).
- **Embedded Media Stream Server**: Binds to `127.0.0.1` by default, caps concurrent HTTP streams at **32**, enforces 16 KiB / 128-header limits, validates `Host` headers against DNS rebinding, returns `416 Range Not Satisfiable` on inverted byte ranges, and avoids wildcard CORS headers.
- **Confined `delete_data` & Optional `--allowed-root`**: Removing a torrent with data deletion verifies that every target file resolves strictly inside the session's canonicalized download root before unlinking. Passing `--allowed-root <dir>` to `bt_daemon` also confines all `IpcMessage::Add` `.torrent` reads and `download_dir` writes to the configured canonicalized root (rejecting `..` traversals and external paths).

---

## 4. Unsafe Code Policy & CI Auditing

### 4.1 `#![deny(unsafe_code)]`
The core library crate (`bittorrent-rs`) enforces `#![deny(unsafe_code)]` at the crate root (`library/src/lib.rs`). Narrow, audited `#[allow(unsafe_code)]` exceptions are restricted strictly to:
- `SpinLock` (`library/src/utils/sync.rs`) — `#![no_std]` spinlock synchronization primitive.
- `StaticBufferPool` (`library/src/utils/buffer_pool.rs`) — `#![no_std]` fixed-size buffer pool.

No protocol parser, network handler, cryptographic helper, or storage module uses `unsafe` code.

### 4.2 Protocol Fuzzing & Continuous Security Auditing
- **Deterministic Protocol Fuzz Suite**: [`library/tests/fuzz_protocol_tests.rs`](../library/tests/fuzz_protocol_tests.rs) exercises Bencode, Peer Wire, uTP, DHT, PEX, Holepunch, Magnet, FastResume, and Merkle decoders against malformed, truncated, and boundary-condition inputs to ensure panic-freedom.
- **Automated CI Security Audit**: [`.github/workflows/security.yml`](../.github/workflows/security.yml) runs `cargo audit` against the RustSec Advisory Database on pushes, pull requests, and a scheduled cadence, alongside workspace tests in [`.github/workflows/ci.yml`](../.github/workflows/ci.yml).

---

## 5. Remaining Security Items to Address (Hardening Backlog)

The following defense-in-depth items are not yet implemented and remain tracked for future hardening:

| Priority | Area | Gap / Risk | Recommended Remediation |
| :--- | :--- | :--- | :--- |
| **Medium** | **MSE / PE Profile Negotiation Parity** (`library/src/network/mse.rs`) | MSE now uses 768-bit DH and RC4-drop1024, but omits full VC/crypto-method profile negotiation and is intended for DPI obfuscation rather than authenticated confidentiality. | Implement standard MSE VC/crypto-provide negotiation; document clearly that MSE does not replace TLS/VPN confidentiality. |
| **Low** | **Transitive Unmaintained GUI Crates** (`Cargo.lock`) | `cargo audit` reports 0 vulnerabilities, but 4 allowed `unmaintained` warnings remain from `egui`/`rfd` transitive dependencies (`ttf-parser`, `zbus_names`, `zvariant`, `zvariant_derive`). | Upgrade `egui`/`eframe` and `rfd` when upstream releases drop these transitive crates. |
