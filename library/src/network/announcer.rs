//! Tracker announcer implementations
//!
//! Provides the `Announcer` trait and concrete implementations for HTTP (`HttpAnnouncer`)
//! and UDP (`UdpAnnouncer`) protocols to announce client status to trackers and receive peer lists.

use crate::error::BitTorrentError;
use crate::tracker::{AnnounceResponse, ScrapeResponse, Tracker, TrackerAnnounceContext};
#[cfg(feature = "http-tracker")]
use crate::tracker::{PeerDetails, TrackerEvent};
use crate::util::{pack_u32, pack_u64, unpack_u32, unpack_u64};
use crate::utils::util::RwLockExt;
use std::net::{ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};
#[cfg(feature = "http-tracker")]
use urlencoding::encode;
#[cfg(feature = "http-tracker")]
use urlencoding::encode_binary;

/// Trait defining the announcement interface to communicate with a BitTorrent tracker.
pub mod announcer_trait {
    use super::*;
    pub trait Announcer: Send {
        /// Performs an announcement request to the tracker using the given context and returns the response.
        fn announce(
            &mut self,
            tracker: &TrackerAnnounceContext,
        ) -> Result<AnnounceResponse, BitTorrentError>;

        /// Performs a scrape request to the tracker using the given context and returns the response.
        fn scrape(
            &mut self,
            _tracker: &TrackerAnnounceContext,
        ) -> Result<ScrapeResponse, BitTorrentError> {
            Err(BitTorrentError::Parse(
                "Scrape not supported by this announcer".into(),
            ))
        }
    }
}
pub use announcer_trait::Announcer;

/// An announcer that uses the HTTP/HTTPS protocol to communicate with trackers.
#[cfg(feature = "http-tracker")]
pub struct HttpAnnouncer;

#[cfg(feature = "http-tracker")]
impl HttpAnnouncer {
    /// Creates a new `HttpAnnouncer`.
    pub fn new() -> Self {
        HttpAnnouncer
    }

    /// Parses and decodes the HTTP Bencoded tracker announce response.
    pub fn decode_announce_response(
        tracker: &TrackerAnnounceContext,
        announce_response: &[u8],
    ) -> Result<AnnounceResponse, BitTorrentError> {
        let mut response = AnnounceResponse::default();
        if !announce_response.is_empty() {
            let decoded = crate::bencode::Bencode::decode(announce_response)?;
            response.status_message =
                crate::bencode::Bencode::get_dictionary_entry_string(&decoded, "failure reason")
                    .unwrap_or_default();
            if !response.status_message.is_empty() {
                response.failure = true;
                return Ok(response);
            }
            response.complete =
                crate::bencode::Bencode::get_dictionary_entry_string(&decoded, "complete")
                    .unwrap_or_default()
                    .parse()
                    .unwrap_or(0);
            response.incomplete =
                crate::bencode::Bencode::get_dictionary_entry_string(&decoded, "incomplete")
                    .unwrap_or_default()
                    .parse()
                    .unwrap_or(0);
            if let Some(field) =
                crate::bencode::Bencode::get_dictionary_entry(&decoded, "peers".as_bytes())
            {
                match field {
                    crate::bencode::BNode::String(bytes) => {
                        response.peer_list = tracker.get_compact_peer_list(bytes, 0);
                    }
                    crate::bencode::BNode::List(list) => {
                        for item in list {
                            if let crate::bencode::BNode::Dictionary(_peer_dict) = item {
                                let mut peer = PeerDetails {
                                    info_hash: tracker.info_hash.clone(),
                                    peer_id: None,
                                    ip: String::new(),
                                    port: 0,
                                };
                                if let Some(peer_field) =
                                    crate::bencode::Bencode::get_dictionary_entry(
                                        item,
                                        "ip".as_bytes(),
                                    )
                                {
                                    if let Some(ip_bytes) = peer_field.as_string() {
                                        peer.ip = String::from_utf8_lossy(ip_bytes).to_string();
                                    }
                                }
                                let clean_ip = peer.ip.trim().trim_matches('[').trim_matches(']');
                                if let Ok(v6) = clean_ip.parse::<std::net::Ipv6Addr>() {
                                    if let Some(v4) = v6.to_ipv4_mapped() {
                                        peer.ip = v4.to_string();
                                    } else {
                                        peer.ip = clean_ip.to_string();
                                    }
                                } else if clean_ip.parse::<std::net::Ipv4Addr>().is_ok() {
                                    peer.ip = clean_ip.to_string();
                                } else if peer.ip.contains(':') {
                                    if let Some((_, tail)) = peer.ip.rsplit_once(':') {
                                        peer.ip = tail.to_string();
                                    }
                                }
                                if let Some(peer_field) =
                                    crate::bencode::Bencode::get_dictionary_entry(
                                        item,
                                        "port".as_bytes(),
                                    )
                                {
                                    if let Some(port_bytes) = peer_field.as_number_bytes() {
                                        peer.port = String::from_utf8_lossy(port_bytes)
                                            .parse()
                                            .unwrap_or(0);
                                    }
                                }
                                if !peer.ip.is_empty()
                                    && peer.port > 0
                                    && peer.ip != tracker.ip
                                    && tracker.ipv6.as_deref() != Some(&peer.ip)
                                {
                                    response.peer_list.push(peer);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            if let Some(field) =
                crate::bencode::Bencode::get_dictionary_entry(&decoded, "peers6".as_bytes())
            {
                if let crate::bencode::BNode::String(bytes) = field {
                    let mut peers6 = tracker.get_compact_ipv6_peer_list(bytes, 0);
                    response.peer_list.append(&mut peers6);
                }
            }
            // Bound tracker peer list and filter invalid port-0 / empty-IP entries (CWE-770 / CWE-20)
            const MAX_TRACKER_PEERS: usize = 1000;
            response
                .peer_list
                .retain(|p| p.port > 0 && !p.ip.is_empty());
            response.peer_list.truncate(MAX_TRACKER_PEERS);
            response.interval =
                crate::bencode::Bencode::get_dictionary_entry_string(&decoded, "interval")
                    .unwrap_or_default()
                    .parse()
                    .unwrap_or(response.interval);
            response.min_interval =
                crate::bencode::Bencode::get_dictionary_entry_string(&decoded, "min interval")
                    .unwrap_or_default()
                    .parse()
                    .unwrap_or(response.min_interval);
            response.tracker_id =
                crate::bencode::Bencode::get_dictionary_entry_string(&decoded, "tracker id");
            response.status_message =
                crate::bencode::Bencode::get_dictionary_entry_string(&decoded, "warning message")
                    .unwrap_or_default();
            response.announce_count += 1;
        }
        Ok(response)
    }

    /// Constructs the full HTTP request URL including the query parameters for the tracker announce.
    pub fn build_announce_url(&self, tracker: &TrackerAnnounceContext) -> String {
        let info_hash = encode_binary(&tracker.info_hash);
        let peer_id = encode(&tracker.peer_id);
        let sep = if tracker.tracker_url.contains('?') {
            '&'
        } else {
            '?'
        };
        let mut announce_url = format!(
            "{}{}info_hash={}&peer_id={}&port={}&compact={}&no_peer_id={}&uploaded={}&downloaded={}&left={}&ip={}&key={}&numwant={}",
            tracker.tracker_url,
            sep,
            info_hash,
            peer_id,
            tracker.port,
            if tracker.compact { 1 } else { 0 },
            if tracker.no_peer_id { 1 } else { 0 },
            tracker.uploaded,
            tracker.downloaded,
            tracker.left,
            encode(&tracker.ip),
            encode(tracker.key.as_deref().unwrap_or("")),
            tracker.num_wanted,
        );
        if tracker.event != TrackerEvent::None {
            announce_url.push_str(&format!("&event={}", tracker.event.as_str()));
        }
        if let Some(tracker_id) = &tracker.tracker_id {
            if !tracker_id.is_empty() {
                announce_url.push_str(&format!("&trackerid={}", encode(tracker_id)));
            }
        }
        if let Some(ipv6) = &tracker.ipv6 {
            if !ipv6.is_empty() {
                announce_url.push_str(&format!("&ipv6={}", encode(ipv6)));
            }
        }
        announce_url
    }
}

#[cfg(feature = "http-tracker")]
fn derive_scrape_url(announce_url: &str) -> Result<String, BitTorrentError> {
    let mut parsed =
        url::Url::parse(announce_url).map_err(|e| BitTorrentError::Parse(e.to_string()))?;

    let path = parsed.path().to_string();
    if let Some(idx) = path.rfind("announce") {
        let mut new_path = path[..idx].to_string();
        new_path.push_str("scrape");
        new_path.push_str(&path[idx + "announce".len()..]);
        parsed.set_path(&new_path);
        Ok(parsed.into())
    } else {
        Err(BitTorrentError::Parse(
            "Announce URL does not contain 'announce'".into(),
        ))
    }
}

#[cfg(feature = "http-tracker")]
fn validate_http_tracker_url(url: &str) -> Result<(), BitTorrentError> {
    if url.contains('\r') || url.contains('\n') || url.contains('\0') {
        return Err(BitTorrentError::Parse(
            "HTTP tracker URL contains disallowed control characters (CRLF/NUL)".into(),
        ));
    }
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err(BitTorrentError::Parse(
            "HTTP tracker URL must use http:// or https:// scheme".into(),
        ));
    }
    Ok(())
}

#[cfg(feature = "http-tracker")]
impl Announcer for HttpAnnouncer {
    /// Executes the HTTP GET request to the tracker and decodes the response.
    fn announce(
        &mut self,
        tracker: &TrackerAnnounceContext,
    ) -> Result<AnnounceResponse, BitTorrentError> {
        validate_http_tracker_url(&tracker.tracker_url)?;
        Tracker::log_announce(tracker);
        let url = self.build_announce_url(tracker);
        let body = tracker.http_client.get(&url)?;
        Self::decode_announce_response(tracker, &body)
    }

    fn scrape(
        &mut self,
        tracker: &TrackerAnnounceContext,
    ) -> Result<ScrapeResponse, BitTorrentError> {
        validate_http_tracker_url(&tracker.tracker_url)?;
        let base_url = derive_scrape_url(&tracker.tracker_url)?;
        let info_hash = encode_binary(&tracker.info_hash);
        let url = if base_url.contains('?') {
            format!("{}&info_hash={}", base_url, info_hash)
        } else {
            format!("{}?info_hash={}", base_url, info_hash)
        };
        let body = tracker.http_client.get(&url)?;
        let decoded = crate::bencode::Bencode::decode(&body)?;
        let files = decoded
            .dict_get(b"files")
            .ok_or_else(|| BitTorrentError::Parse("Scrape response missing 'files'".into()))?;
        let torrent_data = files.dict_get(&tracker.info_hash).ok_or_else(|| {
            BitTorrentError::Parse("Scrape response missing this info_hash".into())
        })?;

        let complete = torrent_data
            .dict_get(b"complete")
            .and_then(|n| n.as_number_bytes())
            .and_then(|b| String::from_utf8_lossy(b).parse::<usize>().ok())
            .unwrap_or(0);
        let downloaded = torrent_data
            .dict_get(b"downloaded")
            .and_then(|n| n.as_number_bytes())
            .and_then(|b| String::from_utf8_lossy(b).parse::<usize>().ok())
            .unwrap_or(0);
        let incomplete = torrent_data
            .dict_get(b"incomplete")
            .and_then(|n| n.as_number_bytes())
            .and_then(|b| String::from_utf8_lossy(b).parse::<usize>().ok())
            .unwrap_or(0);

        Ok(ScrapeResponse {
            complete,
            downloaded,
            incomplete,
        })
    }
}

/// An announcer that uses the UDP protocol to communicate with trackers.
pub struct UdpAnnouncer {
    host_port: String,
    socket: Option<UdpSocket>,
    connected: bool,
    connected_at: Option<Instant>,
    connection_id: u64,
}

impl UdpAnnouncer {
    /// Resolves the host name and port from the UDP tracker URL and creates a `UdpAnnouncer`.
    pub fn new(url: &str) -> Result<Self, BitTorrentError> {
        let parsed = url::Url::parse(url).map_err(|err| BitTorrentError::Parse(err.to_string()))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| BitTorrentError::Parse("Invalid UDP tracker URL".to_string()))?;
        let port = parsed
            .port_or_known_default()
            .ok_or_else(|| BitTorrentError::Parse("UDP tracker port missing".to_string()))?;
        Ok(UdpAnnouncer {
            host_port: crate::util::format_socket_addr(host, port),
            socket: None,
            connected: false,
            connected_at: None,
            connection_id: 0,
        })
    }

    /// Instantiates and binds the `UdpSocket` if it hasn't been created yet.
    fn ensure_socket(&mut self) -> Result<(), BitTorrentError> {
        if self.socket.is_some() {
            return Ok(());
        }
        let mut addrs = self
            .host_port
            .to_socket_addrs()
            .map_err(|err| BitTorrentError::Parse(err.to_string()))?;
        let remote_addr = addrs
            .next()
            .ok_or_else(|| BitTorrentError::Parse("Failed to resolve tracker host".to_string()))?;
        let bind_addr = if remote_addr.is_ipv6() {
            "[::]:0"
        } else {
            "0.0.0.0:0"
        };
        let socket = UdpSocket::bind(bind_addr).map_err(BitTorrentError::Io)?;
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .map_err(BitTorrentError::Io)?;
        socket.connect(remote_addr).map_err(BitTorrentError::Io)?;
        self.socket = Some(socket);
        Ok(())
    }

    /// Sends a command payload over the UDP socket and waits for a response (supporting up to 1 retry on timeout).
    fn send_command(&self, command: &[u8]) -> Result<Vec<u8>, BitTorrentError> {
        let socket = self
            .socket
            .as_ref()
            .ok_or_else(|| BitTorrentError::Parse("UDP socket not initialised".to_string()))?;
        let mut retries = 0;
        loop {
            socket.send(command).map_err(BitTorrentError::Io)?;
            let mut buf = vec![0u8; 1500];
            match socket.recv(&mut buf) {
                Ok(n) => {
                    buf.truncate(n);
                    return Ok(buf);
                }
                Err(err) => {
                    if err.kind() == std::io::ErrorKind::WouldBlock
                        || err.kind() == std::io::ErrorKind::TimedOut
                    {
                        if retries < 1 {
                            retries += 1;
                            continue;
                        }
                    }
                    return Err(BitTorrentError::Io(err));
                }
            }
        }
    }

    /// Builds the 16-byte UDP connect packet.
    fn build_connect_packet(&self, transaction_id: u32) -> Vec<u8> {
        let mut packet = Vec::new();
        packet.extend_from_slice(&pack_u64(0x41727101980));
        packet.extend_from_slice(&pack_u32(0));
        packet.extend_from_slice(&pack_u32(transaction_id));
        packet
    }

    /// Builds the 98-byte UDP announce packet.
    fn build_announce_packet(
        &self,
        tracker: &TrackerAnnounceContext,
        transaction_id: u32,
    ) -> Vec<u8> {
        let mut packet = Vec::new();
        packet.extend_from_slice(&pack_u64(self.connection_id));
        packet.extend_from_slice(&pack_u32(1));
        packet.extend_from_slice(&pack_u32(transaction_id));
        packet.extend_from_slice(&tracker.info_hash);
        packet.extend_from_slice(tracker.peer_id.as_bytes());
        packet.extend_from_slice(&pack_u64(tracker.downloaded));
        packet.extend_from_slice(&pack_u64(tracker.left));
        packet.extend_from_slice(&pack_u64(tracker.uploaded));
        packet.extend_from_slice(&pack_u32(tracker.event as u32));
        packet.extend_from_slice(&pack_u32(0));
        packet.extend_from_slice(&pack_u32(0));
        packet.extend_from_slice(&pack_u32(tracker.num_wanted as u32));
        packet.extend_from_slice(&tracker.port.to_be_bytes());
        packet
    }

    /// Builds the 36-byte UDP scrape packet.
    fn build_scrape_packet(&self, info_hash: &[u8], transaction_id: u32) -> Vec<u8> {
        let mut packet = Vec::new();
        packet.extend_from_slice(&pack_u64(self.connection_id));
        packet.extend_from_slice(&pack_u32(2)); // action 2 = scrape
        packet.extend_from_slice(&pack_u32(transaction_id));
        packet.extend_from_slice(info_hash);
        packet
    }

    /// Performs the initial UDP connection handshake with the tracker to acquire a connection ID.
    fn connect(&mut self) -> Result<(), BitTorrentError> {
        let transaction_id: u32 = rand::random();
        let reply = self.send_command(&self.build_connect_packet(transaction_id))?;
        if reply.len() < 8 {
            return Err(BitTorrentError::Parse(
                "UDP connect response too short".into(),
            ));
        }
        if transaction_id != unpack_u32(&reply, 4) {
            return Err(BitTorrentError::Parse(
                "UDP tracker transaction ID mismatch".into(),
            ));
        }
        let action = unpack_u32(&reply, 0);
        if action == 0 {
            if reply.len() < 16 {
                return Err(BitTorrentError::Parse(
                    "UDP connect response missing connection ID".into(),
                ));
            }
            self.connection_id = unpack_u64(&reply, 8);
            self.connected = true;
            self.connected_at = Some(Instant::now());
            Ok(())
        } else if action == 3 {
            let message = String::from_utf8_lossy(&reply[8..]).into_owned();
            Err(BitTorrentError::Parse(format!(
                "UDP connect error: {}",
                message
            )))
        } else {
            Err(BitTorrentError::Parse(
                "Invalid UDP connect response".into(),
            ))
        }
    }
    /// Ensures the UDP socket is bound and holds a valid (< 60s old) tracker connection ID.
    fn ensure_connected(&mut self) -> Result<(), BitTorrentError> {
        if self.connected {
            if let Some(at) = self.connected_at {
                if at.elapsed() > Duration::from_secs(60) {
                    self.connected = false;
                    self.connection_id = 0;
                }
            }
        }
        self.ensure_socket()?;
        if !self.connected {
            if let Err(e) = self.connect() {
                self.socket = None;
                return Err(e);
            }
        }
        Ok(())
    }
}

impl Announcer for UdpAnnouncer {
    /// Executes the UDP announce process by ensuring connection, transmitting announce command, and parsing the response.
    fn announce(
        &mut self,
        tracker: &TrackerAnnounceContext,
    ) -> Result<AnnounceResponse, BitTorrentError> {
        Tracker::log_announce(tracker);
        self.ensure_connected()?;
        let transaction_id: u32 = rand::random();
        let reply = match self.send_command(&self.build_announce_packet(tracker, transaction_id)) {
            Ok(r) => r,
            Err(e) => {
                self.socket = None;
                self.connected = false;
                return Err(e);
            }
        };
        if reply.len() < 8 {
            return Err(BitTorrentError::Parse(
                "UDP announce response too short".into(),
            ));
        }
        if transaction_id != unpack_u32(&reply, 4) {
            return Err(BitTorrentError::Parse(
                "UDP announce transaction ID mismatch".into(),
            ));
        }
        let mut response = AnnounceResponse::default();
        let action = unpack_u32(&reply, 0);
        if action == 1 {
            if reply.len() < 20 {
                return Err(BitTorrentError::Parse(
                    "UDP announce response header too short".into(),
                ));
            }
            response.interval = unpack_u32(&reply, 8) as usize;
            response.incomplete = unpack_u32(&reply, 12) as usize;
            response.complete = unpack_u32(&reply, 16) as usize;
            let peers_bytes_len = reply.len().saturating_sub(20);
            let is_ipv6_socket = self
                .socket
                .as_ref()
                .map(|s| s.peer_addr().map(|a| a.is_ipv6()).unwrap_or(false))
                .unwrap_or(false);
            if (is_ipv6_socket && peers_bytes_len % 18 == 0)
                || (peers_bytes_len > 0 && peers_bytes_len % 18 == 0 && peers_bytes_len % 6 != 0)
            {
                response.peer_list = tracker.get_compact_ipv6_peer_list(&reply, 20);
            } else {
                response.peer_list = tracker.get_compact_peer_list(&reply, 20);
            }
        } else if action == 3 {
            response.failure = true;
            response.status_message = String::from_utf8_lossy(&reply[8..]).into_owned();
        } else {
            return Err(BitTorrentError::Parse(
                "Invalid UDP announce response action".into(),
            ));
        }
        Ok(response)
    }

    /// Executes the UDP scrape process by ensuring connection, transmitting scrape command, and parsing the response.
    fn scrape(
        &mut self,
        tracker: &TrackerAnnounceContext,
    ) -> Result<ScrapeResponse, BitTorrentError> {
        self.ensure_connected()?;
        let transaction_id: u32 = rand::random();
        let reply = match self
            .send_command(&self.build_scrape_packet(&tracker.info_hash, transaction_id))
        {
            Ok(r) => r,
            Err(e) => {
                self.socket = None;
                self.connected = false;
                return Err(e);
            }
        };
        if reply.len() < 8 {
            return Err(BitTorrentError::Parse(
                "UDP scrape response too short".into(),
            ));
        }
        if transaction_id != unpack_u32(&reply, 4) {
            return Err(BitTorrentError::Parse(
                "UDP scrape transaction ID mismatch".into(),
            ));
        }
        let action = unpack_u32(&reply, 0);
        if action == 2 {
            if reply.len() < 20 {
                return Err(BitTorrentError::Parse(
                    "UDP scrape response too short".into(),
                ));
            }
            let complete = unpack_u32(&reply, 8) as usize;
            let downloaded = unpack_u32(&reply, 12) as usize;
            let incomplete = unpack_u32(&reply, 16) as usize;
            Ok(ScrapeResponse {
                complete,
                downloaded,
                incomplete,
            })
        } else if action == 3 {
            let status_message = String::from_utf8_lossy(&reply[8..]).into_owned();
            Err(BitTorrentError::Parse(status_message))
        } else {
            Err(BitTorrentError::Parse(
                "Invalid UDP scrape response action".into(),
            ))
        }
    }
}

/// An enum dispatcher for different announcer implementations to avoid dynamic dispatch.
pub enum AnnouncerEnum {
    #[cfg(feature = "http-tracker")]
    Http(HttpAnnouncer),
    Udp(UdpAnnouncer),
    #[cfg(feature = "webrtc")]
    WebTorrent(crate::network::webrtc::WebTorrentAnnouncer),
    Custom(Box<dyn Announcer>),
}

impl Announcer for AnnouncerEnum {
    fn announce(
        &mut self,
        tracker: &TrackerAnnounceContext,
    ) -> Result<AnnounceResponse, BitTorrentError> {
        match self {
            #[cfg(feature = "http-tracker")]
            AnnouncerEnum::Http(a) => a.announce(tracker),
            AnnouncerEnum::Udp(a) => a.announce(tracker),
            #[cfg(feature = "webrtc")]
            AnnouncerEnum::WebTorrent(a) => a.announce(tracker),
            AnnouncerEnum::Custom(a) => a.announce(tracker),
        }
    }

    fn scrape(
        &mut self,
        tracker: &TrackerAnnounceContext,
    ) -> Result<ScrapeResponse, BitTorrentError> {
        match self {
            #[cfg(feature = "http-tracker")]
            AnnouncerEnum::Http(a) => a.scrape(tracker),
            AnnouncerEnum::Udp(a) => a.scrape(tracker),
            #[cfg(feature = "webrtc")]
            AnnouncerEnum::WebTorrent(a) => a.scrape(tracker),
            AnnouncerEnum::Custom(a) => a.scrape(tracker),
        }
    }
}

/// Factory helper to build `Announcer` instances or `AnnouncerEnum` variants based on the tracker URL protocol schema.
///
/// Refactored under the Open/Closed Principle (OCP) to delegate to an extensible `AnnouncerRegistry`.
pub struct AnnouncerFactory;

impl AnnouncerFactory {
    /// Instantiates the appropriate `Announcer` trait object for a given URL using the open protocol registry.
    pub fn create_announcer(url: &str) -> Result<Box<dyn Announcer>, BitTorrentError> {
        let registry = crate::network::announcer_registry::global_registry().read_safe();
        registry.create_announcer(url)
    }

    /// Instantiates the appropriate `AnnouncerEnum` variant for a given URL using the open protocol registry.
    pub fn create(url: &str) -> Result<AnnouncerEnum, BitTorrentError> {
        let registry = crate::network::announcer_registry::global_registry().read_safe();
        registry.create(url)
    }

    /// Registers a custom protocol scheme prefix and builder into the global registry (OCP).
    pub fn register(
        prefix: impl Into<alloc::string::String>,
        builder: impl crate::network::announcer_registry::AnnouncerBuilder + 'static,
    ) {
        crate::network::announcer_registry::register_global(prefix, builder);
    }
}
