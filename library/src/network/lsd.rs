//! Local Service Discovery (BEP 14) UDP multicast announcer and listener.
//!
//! Broadcasts and parses `BT-SEARCH` announcements over `239.192.152.143:6771`
//! to discover peers on the local area network without trackers or DHT.

use crate::tracker::PeerDetails;
use crate::utils::util::LockExt;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Parses and validates an incoming BEP 14 Local Service Discovery (LSD) UDP packet.
///
/// Requires a `BT-SEARCH * HTTP/1.1` request line, enforces a 1024-byte packet cap and
/// 32-line header cap, verifies a matching `Infohash:` header, and returns `Some(port)`
/// only when `port > 0`.
pub fn parse_lsd_announcement(packet: &[u8], expected_infohash_hex: &str) -> Option<u16> {
    const MAX_LSD_PACKET_BYTES: usize = 1024;
    const MAX_LSD_HEADER_LINES: usize = 32;
    if packet.is_empty() || packet.len() > MAX_LSD_PACKET_BYTES {
        return None;
    }
    let msg = std::str::from_utf8(packet).ok()?;
    let mut lines = msg.lines();
    let first_line = lines.next()?.trim();
    if !first_line.eq_ignore_ascii_case("BT-SEARCH * HTTP/1.1") {
        return None;
    }

    let mut port: Option<u16> = None;
    let mut infohash_found = false;
    for (idx, line) in lines.enumerate() {
        if idx >= MAX_LSD_HEADER_LINES {
            break;
        }
        let line_trimmed = line.trim();
        if line_trimmed.is_empty() {
            break;
        }
        if let Some((name, val)) = line_trimmed.split_once(':') {
            let name = name.trim();
            let val = val.trim();
            if name.eq_ignore_ascii_case("port") {
                if let Ok(p) = val.parse::<u16>() {
                    port = Some(p);
                }
            } else if name.eq_ignore_ascii_case("infohash")
                && val.len() == expected_infohash_hex.len()
                && val.eq_ignore_ascii_case(expected_infohash_hex)
            {
                infohash_found = true;
            }
        }
    }

    if infohash_found {
        port.filter(|&p| p > 0)
    } else {
        None
    }
}

pub struct LsdListener {
    info_hash: Vec<u8>,
    peer_tx: Sender<PeerDetails>,
}

impl LsdListener {
    pub fn new(info_hash: Vec<u8>, peer_tx: Sender<PeerDetails>) -> Self {
        LsdListener { info_hash, peer_tx }
    }

    pub fn start(self) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let multicast_ip = Ipv4Addr::new(239, 192, 152, 143);
            let port = 6771;

            // Allow multiple listeners on the same port for testing/running multiple clients
            let socket = match UdpSocket::bind(("0.0.0.0", port)) {
                Ok(s) => s,
                Err(e) => {
                    crate::log_debug!("LSD failed to bind UDP port 6771: {}", e);
                    return;
                }
            };

            if let Err(e) = socket.join_multicast_v4(&multicast_ip, &Ipv4Addr::new(0, 0, 0, 0)) {
                crate::log_debug!("LSD failed to join multicast group: {}", e);
                return;
            }

            let mut buf = [0u8; 1024];
            let expected_infohash_hex = crate::util::info_hash_to_string(&self.info_hash);

            loop {
                match socket.recv_from(&mut buf) {
                    Ok((n, src)) => {
                        if let Some(p) = parse_lsd_announcement(&buf[..n], &expected_infohash_hex) {
                            let peer_ip = src.ip().to_string();
                            let _ = self.peer_tx.send(PeerDetails {
                                info_hash: self.info_hash.clone(),
                                peer_id: None,
                                ip: peer_ip,
                                port: p,
                            });
                        }
                    }
                    Err(_) => break,
                }
            }
        })
    }
}

pub struct LsdAnnouncer {
    info_hash: Vec<u8>,
    local_port: u16,
}

impl LsdAnnouncer {
    pub fn new(info_hash: Vec<u8>, local_port: u16) -> Self {
        LsdAnnouncer {
            info_hash,
            local_port,
        }
    }

    pub fn start(
        self,
        context: Arc<Mutex<crate::core::torrent_context::TorrentContext>>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            let socket = match UdpSocket::bind("0.0.0.0:0") {
                Ok(s) => s,
                Err(_) => return,
            };
            let dest = SocketAddrV4::new(Ipv4Addr::new(239, 192, 152, 143), 6771);
            let infohash_hex = crate::util::info_hash_to_string(&self.info_hash);

            loop {
                {
                    let ctx = context.lock_safe();
                    if ctx.status == crate::core::torrent_context::TorrentStatus::Ended {
                        break;
                    }
                }

                let packet = format!(
                    "BT-SEARCH * HTTP/1.1\r\n\
                     Host: 239.192.152.143:6771\r\n\
                     Port: {}\r\n\
                     Infohash: {}\r\n\
                     \r\n",
                    self.local_port, infohash_hex
                );

                let _ = socket.send_to(packet.as_bytes(), dest);
                std::thread::sleep(Duration::from_secs(300));
            }
        })
    }
}
