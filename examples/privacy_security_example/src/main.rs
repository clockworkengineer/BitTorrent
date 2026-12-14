//! Privacy, Bandwidth Throttling & Network Hardening Example
//!
//! Demonstrates:
//! - IPv4/IPv6 IP blocklist filtering (`IpFilter` with `.p2p`, `.dat`, and CIDR rules)
//! - Global & per-session token-bucket bandwidth throttling (`RateLimiter`)
//! - VPN Kill-Switch interface binding (`InterfaceBindConfig`, `BoundSocketFactory`)
//! - SOCKS5 / HTTP CONNECT proxy configuration (`ProxyConfig`, `ProxySocketFactory`)
//! - Hardened `SessionConfig` with `EncryptionMode::Required`, `anonymous_mode`, and SSRF guard

use bittorrent_rs::{
    BoundSocketFactory, EncryptionMode, InterfaceBindConfig, IpFilter, ProxyConfig, ProxyKind,
    ProxySocketFactory, RateLimiter, SessionConfig, SocketFactory,
};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

fn main() {
    println!("=== BitTorrent-rs Privacy & Security Stack Example ===\n");

    // 1. IP Blocklist Engine (PeerGuardian .p2p, eMule .dat, and CIDR)
    let blocklist_text = "\
# Example mixed IP blocklist
KnownTrackerSpy:192.0.2.10-192.0.2.25
001.002.003.000 - 001.002.003.255 , 000 , eMule Range
198.51.100.0/24
2001:db8::/32
";
    let ip_filter = Arc::new(IpFilter::parse(blocklist_text));
    println!(
        "[1] Loaded IpFilter with {} coalesced IPv4/IPv6 ranges:",
        ip_filter.range_count()
    );
    for ip_str in ["192.0.2.15", "1.2.3.42", "2001:db8::99", "8.8.8.8"] {
        let ip: IpAddr = ip_str.parse().expect("valid IP");
        println!(
            "    {:16} -> {}",
            ip_str,
            if ip_filter.is_blocked(ip) {
                "BLOCKED"
            } else {
                "ALLOWED"
            }
        );
    }
    println!("    Total blocked hits: {}\n", ip_filter.blocked_hits());

    // 2. Token-Bucket Bandwidth Rate Limiter (Global + Per-Session)
    let global_dl = Arc::new(RateLimiter::new(512 * 1024)); // 512 KiB/s
    let global_ul = Arc::new(RateLimiter::new(128 * 1024)); // 128 KiB/s
    println!(
        "[2] Global RateLimiter configured: down={} KiB/s, up={} KiB/s",
        global_dl.limit() / 1024,
        global_ul.limit() / 1024
    );
    println!(
        "    Consume 16 KiB block immediately: {}",
        global_dl.try_consume(16_384)
    );
    // Live Turtle Mode update without restarting sessions:
    global_dl.set_limit(64 * 1024);
    println!(
        "    Switched to Turtle Mode live: down={} KiB/s\n",
        global_dl.limit() / 1024
    );

    // 3. VPN Kill-Switch Interface Binding
    let vpn_bind = InterfaceBindConfig {
        interface_name: Some("wg0".into()),
        bind_ip: Some("198.51.100.254".parse().expect("valid IP")),
        kill_switch: true,
    };
    let bound_factory = BoundSocketFactory {
        bind: vpn_bind.clone(),
        connect_timeout: Duration::from_secs(2),
        read_timeout: Duration::from_secs(5),
        write_timeout: Duration::from_secs(5),
    };
    println!(
        "[3] VPN Kill-Switch active for {:?} (available={}):",
        vpn_bind.interface_name,
        vpn_bind.is_interface_available()
    );
    if let Err(err) = bound_factory.connect("127.0.0.1", 6881) {
        println!("    Outbound connection refused as expected: {}\n", err);
    }

    // 4. SOCKS5 / HTTP CONNECT Proxy Configuration
    let proxy_cfg = ProxyConfig {
        kind: ProxyKind::Socks5,
        host: "127.0.0.1".into(),
        port: 1080,
        username: Some("bt-user".into()),
        password: Some("bt-pass".into()),
        proxy_peers: true,
        proxy_trackers: true,
    };
    let proxy_factory = Arc::new(ProxySocketFactory {
        proxy: proxy_cfg.clone(),
        connect_timeout: Duration::from_secs(5),
        read_timeout: Duration::from_secs(5),
        write_timeout: Duration::from_secs(5),
    });
    println!(
        "[4] Configured {:?} proxy at {}:{} (peers={}, trackers={})\n",
        proxy_cfg.kind,
        proxy_cfg.host,
        proxy_cfg.port,
        proxy_cfg.proxy_peers,
        proxy_cfg.proxy_trackers
    );

    // 5. Assemble a hardened SessionConfig ready for TorrentSession::builder(...).config(cfg)
    let mut cfg = SessionConfig::default();
    cfg.encryption_mode = EncryptionMode::Required;
    cfg.mse_enabled = true;
    cfg.anonymous_mode = true;
    cfg.block_private_tracker_ips = true;
    cfg.ip_filter = Some(ip_filter);
    cfg.global_download_limiter = Some(global_dl);
    cfg.global_upload_limiter = Some(global_ul);
    cfg.interface_bind = vpn_bind;
    cfg.proxy = Some(proxy_cfg);
    cfg.socket_factory = proxy_factory;

    println!("[5] Hardened SessionConfig assembled:");
    println!("    encryption_mode          : {:?}", cfg.encryption_mode);
    println!("    anonymous_mode           : {}", cfg.anonymous_mode);
    println!(
        "    block_private_tracker_ips: {}",
        cfg.block_private_tracker_ips
    );
    println!("    ip_filter attached       : {}", cfg.ip_filter.is_some());
    println!(
        "    global_download_limiter  : {} KiB/s",
        cfg.global_download_limiter
            .as_ref()
            .map(|r| r.limit() / 1024)
            .unwrap_or(0)
    );
}
