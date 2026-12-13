//! Pure-Rust SOCKS5 (RFC 1928 / RFC 1929) and HTTP `CONNECT` proxy client.
//!
//! Implements [`SocketFactory`] so peer connections can be transparently routed
//! through a configured SOCKS5 or HTTP proxy without external dependencies.

use crate::error::BitTorrentError;
use crate::network::peer_network::TcpSocket;
use crate::utils::io_traits::{Socket, SocketFactory};
use std::io::{Read, Write};
use std::net::{IpAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

/// Supported proxy transport protocols.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProxyKind {
    #[default]
    Socks5,
    HttpConnect,
}

/// Configuration for routing peer and/or tracker traffic through a proxy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyConfig {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<String>,
    /// Route peer wire TCP connections through this proxy.
    pub proxy_peers: bool,
    /// Route tracker HTTP announces through this proxy.
    pub proxy_trackers: bool,
}

/// [`SocketFactory`] that tunnels outbound TCP peer connections through a SOCKS5 or HTTP proxy.
#[derive(Debug, Clone)]
pub struct ProxySocketFactory {
    pub proxy: ProxyConfig,
    pub connect_timeout: Duration,
    pub read_timeout: Duration,
    pub write_timeout: Duration,
}

impl ProxySocketFactory {
    /// Connects to `target_host:target_port` via the configured proxy and returns the tunneled `TcpStream`.
    pub fn connect_stream(
        &self,
        target_host: &str,
        target_port: u16,
    ) -> Result<TcpStream, BitTorrentError> {
        let proxy_addr = format!("{}:{}", self.proxy.host, self.proxy.port)
            .to_socket_addrs()
            .map_err(|e| BitTorrentError::Protocol(format!("Proxy DNS resolve failed: {}", e)))?
            .next()
            .ok_or_else(|| {
                BitTorrentError::Protocol("Proxy hostname resolved to no addresses".into())
            })?;

        let mut stream = TcpStream::connect_timeout(&proxy_addr, self.connect_timeout)
            .map_err(|e| BitTorrentError::Protocol(format!("Proxy connect failed: {}", e)))?;
        let _ = stream.set_read_timeout(Some(self.connect_timeout));
        let _ = stream.set_write_timeout(Some(self.connect_timeout));

        match self.proxy.kind {
            ProxyKind::Socks5 => self.handshake_socks5(&mut stream, target_host, target_port)?,
            ProxyKind::HttpConnect => {
                self.handshake_http_connect(&mut stream, target_host, target_port)?
            }
        }

        let _ = stream.set_read_timeout(Some(self.read_timeout));
        let _ = stream.set_write_timeout(Some(self.write_timeout));
        let _ = stream.set_nonblocking(true);
        Ok(stream)
    }

    fn handshake_socks5(
        &self,
        stream: &mut TcpStream,
        target_host: &str,
        target_port: u16,
    ) -> Result<(), BitTorrentError> {
        let has_auth = self.proxy.username.is_some();
        if has_auth {
            stream
                .write_all(&[0x05, 0x02, 0x00, 0x02])
                .map_err(|e| BitTorrentError::Protocol(format!("SOCKS5 greeting failed: {}", e)))?;
        } else {
            stream
                .write_all(&[0x05, 0x01, 0x00])
                .map_err(|e| BitTorrentError::Protocol(format!("SOCKS5 greeting failed: {}", e)))?;
        }
        stream.flush().map_err(|e| {
            BitTorrentError::Protocol(format!("SOCKS5 greeting flush failed: {}", e))
        })?;

        let mut resp = [0u8; 2];
        stream.read_exact(&mut resp).map_err(|e| {
            BitTorrentError::Protocol(format!("SOCKS5 greeting read failed: {}", e))
        })?;
        if resp[0] != 0x05 {
            return Err(BitTorrentError::Protocol(
                "Invalid SOCKS5 version in server response".into(),
            ));
        }

        match resp[1] {
            0x00 => {} // No authentication required
            0x02 => {
                // RFC 1929 Username/Password auth
                let user = self.proxy.username.as_deref().unwrap_or("");
                let pass = self.proxy.password.as_deref().unwrap_or("");
                if user.len() > 255 || pass.len() > 255 {
                    return Err(BitTorrentError::Protocol(
                        "SOCKS5 credentials exceed 255 bytes".into(),
                    ));
                }
                let mut auth_buf = Vec::with_capacity(3 + user.len() + pass.len());
                auth_buf.push(0x01);
                auth_buf.push(user.len() as u8);
                auth_buf.extend_from_slice(user.as_bytes());
                auth_buf.push(pass.len() as u8);
                auth_buf.extend_from_slice(pass.as_bytes());
                stream.write_all(&auth_buf).map_err(|e| {
                    BitTorrentError::Protocol(format!("SOCKS5 auth write failed: {}", e))
                })?;
                stream.flush().map_err(|e| {
                    BitTorrentError::Protocol(format!("SOCKS5 auth flush failed: {}", e))
                })?;
                let mut auth_resp = [0u8; 2];
                stream.read_exact(&mut auth_resp).map_err(|e| {
                    BitTorrentError::Protocol(format!("SOCKS5 auth read failed: {}", e))
                })?;
                if auth_resp[1] != 0x00 {
                    return Err(BitTorrentError::Protocol(
                        "SOCKS5 username/password authentication rejected".into(),
                    ));
                }
            }
            _ => {
                return Err(BitTorrentError::Protocol(
                    "SOCKS5 server rejected all offered authentication methods".into(),
                ));
            }
        }

        // Send CONNECT request
        let mut req = Vec::with_capacity(32);
        req.extend_from_slice(&[0x05, 0x01, 0x00]); // VER=5, CMD=CONNECT, RSV=0
        if let Ok(ip) = target_host.parse::<IpAddr>() {
            match ip {
                IpAddr::V4(v4) => {
                    req.push(0x01);
                    req.extend_from_slice(&v4.octets());
                }
                IpAddr::V6(v6) => {
                    req.push(0x04);
                    req.extend_from_slice(&v6.octets());
                }
            }
        } else {
            if target_host.len() > 255 {
                return Err(BitTorrentError::Protocol("Target hostname too long".into()));
            }
            req.push(0x03);
            req.push(target_host.len() as u8);
            req.extend_from_slice(target_host.as_bytes());
        }
        req.extend_from_slice(&target_port.to_be_bytes());
        stream.write_all(&req).map_err(|e| {
            BitTorrentError::Protocol(format!("SOCKS5 CONNECT write failed: {}", e))
        })?;
        stream.flush().map_err(|e| {
            BitTorrentError::Protocol(format!("SOCKS5 CONNECT flush failed: {}", e))
        })?;

        // Read CONNECT reply header
        let mut hdr = [0u8; 4];
        stream
            .read_exact(&mut hdr)
            .map_err(|e| BitTorrentError::Protocol(format!("SOCKS5 reply read failed: {}", e)))?;
        if hdr[0] != 0x05 || hdr[1] != 0x00 {
            return Err(BitTorrentError::Protocol(format!(
                "SOCKS5 CONNECT failed with reply code 0x{:02x}",
                hdr[1]
            )));
        }
        // Drain bound address + port
        let drain_len = match hdr[3] {
            0x01 => 4 + 2,
            0x04 => 16 + 2,
            0x03 => {
                let mut len = [0u8; 1];
                stream.read_exact(&mut len).map_err(|e| {
                    BitTorrentError::Protocol(format!("SOCKS5 domain len read failed: {}", e))
                })?;
                len[0] as usize + 2
            }
            _ => {
                return Err(BitTorrentError::Protocol(
                    "SOCKS5 reply contained unknown ATYP".into(),
                ));
            }
        };
        let mut sink = vec![0u8; drain_len];
        stream
            .read_exact(&mut sink)
            .map_err(|e| BitTorrentError::Protocol(format!("SOCKS5 bind drain failed: {}", e)))?;
        Ok(())
    }

    fn handshake_http_connect(
        &self,
        stream: &mut TcpStream,
        target_host: &str,
        target_port: u16,
    ) -> Result<(), BitTorrentError> {
        let host_fmt = if target_host.contains(':') && !target_host.starts_with('[') {
            format!("[{}]:{}", target_host, target_port)
        } else {
            format!("{}:{}", target_host, target_port)
        };
        let mut req = format!(
            "CONNECT {0} HTTP/1.1\r\nHost: {0}\r\nProxy-Connection: Keep-Alive\r\n",
            host_fmt
        );
        if let Some(ref user) = self.proxy.username {
            let pass = self.proxy.password.as_deref().unwrap_or("");
            let cred = format!("{}:{}", user, pass);
            req.push_str(&format!(
                "Proxy-Authorization: Basic {}\r\n",
                base64_encode(cred.as_bytes())
            ));
        }
        req.push_str("\r\n");

        stream
            .write_all(req.as_bytes())
            .map_err(|e| BitTorrentError::Protocol(format!("HTTP CONNECT write failed: {}", e)))?;
        stream
            .flush()
            .map_err(|e| BitTorrentError::Protocol(format!("HTTP CONNECT flush failed: {}", e)))?;

        // Read until \r\n\r\n (bounded at 8 KiB)
        let mut resp = Vec::with_capacity(256);
        let mut byte = [0u8; 1];
        while resp.len() < 8192 {
            stream.read_exact(&mut byte).map_err(|e| {
                BitTorrentError::Protocol(format!("HTTP CONNECT read failed: {}", e))
            })?;
            resp.push(byte[0]);
            if resp.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let header_str = String::from_utf8_lossy(&resp);
        let first_line = header_str.lines().next().unwrap_or("");
        if !first_line.contains(" 200") {
            return Err(BitTorrentError::Protocol(format!(
                "HTTP CONNECT proxy rejected tunnel: {}",
                first_line
            )));
        }
        Ok(())
    }
}

impl SocketFactory for ProxySocketFactory {
    fn connect(&self, ip: &str, port: u16) -> Result<alloc::sync::Arc<Socket>, BitTorrentError> {
        let host = ip.trim_matches(['[', ']']);
        let stream = self.connect_stream(host, port)?;
        Ok(alloc::sync::Arc::new(Socket::Tcp(TcpSocket::new(stream))))
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 63) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 63) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn test_socks5_no_auth_handshake() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let srv = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut greet = [0u8; 3];
            s.read_exact(&mut greet).unwrap();
            assert_eq!(greet, [0x05, 0x01, 0x00]);
            s.write_all(&[0x05, 0x00]).unwrap();

            let mut req = [0u8; 10];
            s.read_exact(&mut req).unwrap();
            assert_eq!(req[0..4], [0x05, 0x01, 0x00, 0x01]);
            s.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0x1a, 0xe1])
                .unwrap();
        });

        let factory = ProxySocketFactory {
            proxy: ProxyConfig {
                kind: ProxyKind::Socks5,
                host: "127.0.0.1".into(),
                port,
                username: None,
                password: None,
                proxy_peers: true,
                proxy_trackers: false,
            },
            connect_timeout: Duration::from_secs(2),
            read_timeout: Duration::from_secs(2),
            write_timeout: Duration::from_secs(2),
        };
        let stream = factory.connect_stream("203.0.113.5", 6881);
        assert!(stream.is_ok());
        srv.join().unwrap();
    }

    #[test]
    fn test_http_connect_handshake_with_auth() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        let srv = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 512];
            let n = s.read(&mut buf).unwrap();
            let text = String::from_utf8_lossy(&buf[..n]);
            assert!(text.starts_with("CONNECT 203.0.113.5:6881 HTTP/1.1"));
            assert!(text.contains("Proxy-Authorization: Basic dXNlcjpwYXNz"));
            s.write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .unwrap();
        });

        let factory = ProxySocketFactory {
            proxy: ProxyConfig {
                kind: ProxyKind::HttpConnect,
                host: "127.0.0.1".into(),
                port,
                username: Some("user".into()),
                password: Some("pass".into()),
                proxy_peers: true,
                proxy_trackers: true,
            },
            connect_timeout: Duration::from_secs(2),
            read_timeout: Duration::from_secs(2),
            write_timeout: Duration::from_secs(2),
        };
        let stream = factory.connect_stream("203.0.113.5", 6881);
        assert!(stream.is_ok());
        srv.join().unwrap();
    }
}
