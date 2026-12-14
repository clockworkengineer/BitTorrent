# BitTorrent-rs Examples Catalog

This directory contains **13 runnable workspace examples** demonstrating every major subsystem of `bittorrent-rs`.

Run any example from the repository root with:
```bash
cargo run -p <example_name>
```

---

## Offline / Self-Contained Showcase Examples (No External Network Required)

| Example | Demonstrated APIs | Run Command |
| :--- | :--- | :--- |
| [`privacy_security_example`](privacy_security_example/src/main.rs) | `IpFilter` (`.p2p`/`.dat`/CIDR), `RateLimiter` (global + Turtle Mode), `InterfaceBindConfig` / `BoundSocketFactory` (VPN Kill-Switch), `ProxySocketFactory` (SOCKS5/HTTP CONNECT), `EncryptionMode::Required`, `anonymous_mode`, SSRF guard | `cargo run -p privacy_security_example` |
| [`v2_merkle_upgrade_example`](v2_merkle_upgrade_example/src/main.rs) | BEP 52 `MerkleTree`, `MerkleProof` verification & tamper rejection, v1/v2/Hybrid `TorrentBuilder`, `TorrentUpgrader` (v1 → Hybrid) | `cargo run -p v2_merkle_upgrade_example` |
| [`super_seeding_events_example`](super_seeding_events_example/src/main.rs) | `EdgePrioritySelector` ("First & Last Pieces First"), `EventBroadcaster` / `SessionEvent`, BEP 16 `super_seeding`, `PolicyChokingStrategy` (`BitTyrantPolicy` / `StandardTitForTatPolicy`), `parse_peer_client` | `cargo run -p super_seeding_events_example` |
| [`webtorrent_virtual_swarm_example`](webtorrent_virtual_swarm_example/src/main.rs) | WebTorrent SDP offer/answer (`create_webtorrent_offer` / `create_webtorrent_answer`), zero-disk `MemStorage`, loopback `WebRtcSocketAdapter::create_pair` wire exchange | `cargo run -p webtorrent_virtual_swarm_example` |
| [`utp_transport_example`](utp_transport_example/src/main.rs) | BEP 29 `UtpHeader` framing, SACK bitmask arithmetic (`build_sack_bitmask` / `parse_sacked_seqs` / `is_seq_sacked`), RFC 6817 `LedbatCongestionController` | `cargo run -p utp_transport_example` |

---

## Core Transfer, Storage & Network Examples

| Example | Demonstrated APIs | Run Command |
| :--- | :--- | :--- |
| [`torrent_session_example`](torrent_session_example/src/main.rs) | Full `TorrentSession` + `Tracker` download loop from a `.torrent` file | `cargo run -p torrent_session_example` |
| [`torrent_info_example`](torrent_info_example/src/main.rs) | Parsing and inspecting `.torrent` metainfo files (`MetaInfoFile`) | `cargo run -p torrent_info_example` |
| [`magnet_dht_example`](magnet_dht_example/src/main.rs) | Magnet URI resolution (`TorrentSession::from_magnet`) + Kademlia DHT (BEP 5) | `cargo run -p magnet_dht_example` |
| [`torrent_creator_example`](torrent_creator_example/src/main.rs) | Creating `.torrent` files and magnet links from local files/folders | `cargo run -p torrent_creator_example` |
| [`torrent_fast_resume_example`](torrent_fast_resume_example/src/main.rs) | BEP 47 `.fastresume` export, on-disk validation, and instant session resumption | `cargo run -p torrent_fast_resume_example` |
| [`selective_download_example`](selective_download_example/src/main.rs) | Per-file `FilePriority` (`Skip`, `Low`, `Normal`, `High`) selective downloading | `cargo run -p selective_download_example` |
| [`torrent_stream_example`](torrent_stream_example/src/main.rs) | Seekable `TorrentStream` (`Read + Seek`) + `StreamingPieceSelector` lookahead | `cargo run -p torrent_stream_example` |
| [`port_mapping_example`](port_mapping_example/src/main.rs) | Automated UPnP (SSDP/IGD SOAP) and NAT-PMP (RFC 6886) port forwarding | `cargo run -p port_mapping_example` |
