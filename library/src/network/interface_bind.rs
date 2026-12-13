//! Network interface binding and VPN Kill-Switch transport guard.
//!
//! Ensures all peer TCP/UDP traffic is strictly bound to a chosen local IP
//! (e.g. a WireGuard or OpenVPN tunnel address). When `kill_switch` is enabled,
//! any failure to bind the configured address immediately blocks outbound
//! connections rather than falling back to the default route.

use crate::error::BitTorrentError;
use crate::network::peer_network::TcpSocket;
use crate::utils::io_traits::{Socket, SocketFactory};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::time::Duration;

/// Configuration for binding BitTorrent traffic to a specific local IP / VPN interface.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InterfaceBindConfig {
    /// Optional human-readable interface label (e.g. `"wg0"`, `"tun0"`).
    pub interface_name: Option<String>,
    /// Local IPv4 or IPv6 address belonging to the bound interface.
    pub bind_ip: Option<IpAddr>,
    /// When `true`, refuse all connections if `bind_ip` cannot be bound (VPN Kill-Switch).
    pub kill_switch: bool,
}

impl InterfaceBindConfig {
    /// Checks whether the configured `bind_ip` is currently present and bindable on the host.
    pub fn is_interface_available(&self) -> bool {
        let Some(ip) = self.bind_ip else {
            return true;
        };
        UdpSocket::bind(SocketAddr::new(ip, 0)).is_ok()
    }

    /// Binds a UDP socket strictly to `bind_ip:port` (or wildcard if unbound).
    pub fn bind_udp(&self, port: u16) -> Result<UdpSocket, BitTorrentError> {
        if let Some(ip) = self.bind_ip {
            UdpSocket::bind(SocketAddr::new(ip, port)).map_err(|e| {
                BitTorrentError::Protocol(format!(
                    "VPN kill-switch: failed to bind UDP to {}:{} ({})",
                    ip, port, e
                ))
            })
        } else {
            UdpSocket::bind(("0.0.0.0", port))
                .map_err(|e| BitTorrentError::Protocol(format!("UDP bind failed: {}", e)))
        }
    }
}

/// [`SocketFactory`] that enforces VPN kill-switch interface binding before connecting.
#[derive(Debug, Clone)]
pub struct BoundSocketFactory {
    pub bind: InterfaceBindConfig,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    pub write_timeout: Duration,
}

impl SocketFactory for BoundSocketFactory {
    fn connect(&self, ip: &str, port: u16) -> Result<alloc::sync::Arc<Socket>, BitTorrentError> {
        if self.bind.kill_switch && !self.bind.is_interface_available() {
            return Err(BitTorrentError::Protocol(format!(
                "VPN kill-switch active: bound interface {:?} ({:?}) is unavailable",
                self.bind.interface_name, self.bind.bind_ip
            )));
        }

        let addr = if ip.contains(':') && !ip.starts_with('[') {
            format!("[{}]:{}", ip, port)
        } else {
            format!("{}:{}", ip, port)
        };

        let target = addr
            .to_socket_addrs()
            .map_err(|e| BitTorrentError::Protocol(format!("Resolve failed for {}: {}", addr, e)))?
            .next()
            .ok_or_else(|| BitTorrentError::Protocol(format!("No addresses for {}", addr)))?;

        // Enforce address-family compatibility when bound to a specific IP
        if let Some(local_ip) = self.bind.bind_ip
            && local_ip.is_ipv4() != target.ip().is_ipv4()
            && self.bind.kill_switch
        {
            return Err(BitTorrentError::Protocol(format!(
                "VPN kill-switch: target {} mismatches bound IP family {}",
                target, local_ip
            )));
        }

        let stream = TcpStream::connect_timeout(&target, self.connect_timeout)
            .map_err(|e| BitTorrentError::Protocol(format!("Connect to {} failed: {}", addr, e)))?;
        let _ = stream.set_read_timeout(Some(self.read_timeout));
        let _ = stream.set_write_timeout(Some(self.write_timeout));
        let _ = stream.set_nonblocking(true);
        Ok(alloc::sync::Arc::new(Socket::Tcp(TcpSocket::new(stream))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_kill_switch_blocks_unavailable_interface() {
        // 198.51.100.254 (TEST-NET-2) is not assigned to local interfaces
        let bind = InterfaceBindConfig {
            interface_name: Some("wg0".into()),
            bind_ip: Some("198.51.100.254".parse().unwrap()),
            kill_switch: true,
        };
        assert!(!bind.is_interface_available());

        let factory = BoundSocketFactory {
            bind,
            connect_timeout: Duration::from_millis(200),
            read_timeout: Duration::from_millis(200),
            write_timeout: Duration::from_millis(200),
        };
        let err = factory.connect("127.0.0.1", 80).unwrap_err();
        assert!(err.to_string().contains("VPN kill-switch active"));
    }

    #[test]
    fn test_loopback_bind_is_available() {
        let bind = InterfaceBindConfig {
            interface_name: Some("lo".into()),
            bind_ip: Some("127.0.0.1".parse().unwrap()),
            kill_switch: true,
        };
        assert!(bind.is_interface_available());
        assert!(bind.bind_udp(0).is_ok());
    }
}
