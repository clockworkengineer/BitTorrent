# Privacy, Bandwidth Throttling & Network Hardening

This guide documents the privacy, egress control, and bandwidth management subsystems introduced in **BitTorrent-rs v0.4.0**.

---

## 1. IP Blocklist Engine (`IpFilter`)

[`library/src/network/ip_filter.rs`](../library/src/network/ip_filter.rs) implements an `O(log N)`, `#![no_std]`-compatible IPv4/IPv6 blocklist engine. Ranges are normalized into IPv6-mapped `u128` intervals, sorted, and coalesced upon load.

### Supported Input Formats
- **PeerGuardian (`.p2p`)**: `Description:192.0.2.10-192.0.2.25`
- **eMule (`ipfilter.dat`)**: `001.002.003.000 - 001.002.003.255 , 000 , Description` (including zero-padded octets)
- **CIDR**: `198.51.100.0/24`, `2001:db8::/32`
- **Bare single IPs**: `203.0.113.5`

### Usage
```rust
use bittorrent_rs::{IpFilter, SessionConfig};
use std::sync::Arc;

let filter = Arc::new(IpFilter::load_from_file("ipfilter.dat")?);
let mut config = SessionConfig::default();
config.ip_filter = Some(filter.clone());
// Inspect live hit metrics:
println!("Ranges: {}, Blocked hits: {}", filter.range_count(), filter.blocked_hits());
```

---

## 2. VPN Kill-Switch & Interface Binding (`InterfaceBindConfig`)

[`library/src/network/interface_bind.rs`](../library/src/network/interface_bind.rs) binds peer TCP/UDP traffic to a specific local IP address (such as a WireGuard `wg0` or OpenVPN `tun0` address).

When `kill_switch: true`:
1. Every outbound peer connection verifies `InterfaceBindConfig::is_interface_available()` before dialing.
2. If the bound IP disappears (tunnel drop), `BoundSocketFactory::connect` immediately returns `BitTorrentError::Protocol("VPN kill-switch active: ...")` rather than falling back to the default route.
3. Address-family mismatches (e.g., IPv6 peer while bound to IPv4 VPN) are rejected.

```rust
use bittorrent_rs::{BoundSocketFactory, InterfaceBindConfig, SessionConfig};
use std::sync::Arc;
use std::time::Duration;

let bind = InterfaceBindConfig {
    interface_name: Some("wg0".into()),
    bind_ip: Some("10.64.0.2".parse()?),
    kill_switch: true,
};
let mut cfg = SessionConfig::default();
cfg.interface_bind = bind.clone();
cfg.socket_factory = Arc::new(BoundSocketFactory {
    bind,
    connect_timeout: Duration::from_secs(10),
    read_timeout: Duration::from_secs(5),
    write_timeout: Duration::from_secs(5),
});
```

---

## 3. SOCKS5 & HTTP `CONNECT` Proxy (`ProxySocketFactory`)

[`library/src/network/proxy.rs`](../library/src/network/proxy.rs) provides a pure-Rust `SocketFactory` supporting:
- **SOCKS5** (RFC 1928) with optional username/password authentication (RFC 1929), IPv4, IPv6, and domain name targets.
- **HTTP `CONNECT`** tunneling with optional `Proxy-Authorization: Basic` credentials.

Combine with `SessionConfig::anonymous_mode = true` to suppress local IP reporting, LSD broadcasts, and UPnP/NAT-PMP mappings.

---

## 4. MSE / PE Encryption Policy (`EncryptionMode`)

`SessionConfig::encryption_mode` controls Message Stream Encryption behavior:

| Mode | Behavior |
| :--- | :--- |
| `EncryptionMode::Disabled` | Plaintext BitTorrent peer wire only. |
| `EncryptionMode::Preferred` *(default)* | Negotiates MSE/PE when supported; falls back to plaintext. |
| `EncryptionMode::Required` | Rejects plaintext peers; requires encrypted MSE/PE handshakes. |

---

## 5. Token-Bucket Rate Limiter & Bandwidth Scheduler

[`library/src/network/rate_limiter.rs`](../library/src/network/rate_limiter.rs) implements a lock-free, `#![no_std]`-compatible atomic token bucket (`RateLimiter`) enforced on:
- Outbound block requests (`worker.rs`),
- Outbound piece uploads (`peer.rs`), and
- HTTP WebSeed downloads (`webseed.rs`).

A limit of `0` bytes/sec disables throttling with zero overhead. Global limiters (`SessionConfig::global_download_limiter` / `global_upload_limiter`) can be updated live via `RateLimiter::set_limit(bps)` (powering Desktop GUI & Daemon **Turtle Mode**).

[`clients/torrent_client_shared/src/scheduler.rs`](../clients/torrent_client_shared/src/scheduler.rs) adds `BandwidthSchedule`, supporting day-of-week bitmasks (`DAY_MON..DAY_SUN`, `DAYS_WEEKDAYS`, `DAYS_WEEKEND`) and overnight windows (e.g., `23:00` → `07:00`).

See [`examples/privacy_security_example`](../examples/privacy_security_example/src/main.rs) for a complete runnable demonstration.
