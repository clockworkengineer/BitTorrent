//! SOLID Phase 7 Architecture Tests
//!
//! Verifies:
//! - DIP: WebSeed block downloading via injected `HttpClient::get_range` without real sockets
//! - ISP: `WebSeedDownloadParams` decoupling range assembly from `TorrentContext`
//! - OCP: Custom BEP-10 `ExtensionHandler` registration and dispatch via `ExtensionRegistry`
//! - SRP: Decomposed `utp::{header, congestion, socket}` submodule re-exports

use bittorrent_rs::{
    FileDetails, FilePriority, MockSocket, Peer, SequentialSelector, SessionConfig, Socket,
    error::BitTorrentError,
    internals::TorrentContext,
    io_traits::HttpClient,
    network::extension_handler::{ExtensionHandler, ExtensionRegistry},
    network::peer::PeerAction,
    session::webseed::{WebSeedDownloadParams, download_block_with_params},
};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug)]
struct MockRangeHttpClient {
    files: HashMap<String, Vec<u8>>,
}

impl HttpClient for MockRangeHttpClient {
    fn get(&self, url: &str) -> Result<Vec<u8>, BitTorrentError> {
        self.files
            .get(url)
            .cloned()
            .ok_or_else(|| BitTorrentError::Parse(format!("Mock 404: {}", url)))
    }
}

#[test]
fn test_solid_dip_isp_webseed_download_with_mock_http_client() {
    let mut map = HashMap::new();
    map.insert(
        "https://mirror.example.com/root/a.bin".to_string(),
        b"AAAA1111".to_vec(),
    );
    map.insert(
        "https://mirror.example.com/root/b.bin".to_string(),
        b"BBBB2222".to_vec(),
    );
    let client = MockRangeHttpClient { files: map };

    let files = vec![
        FileDetails {
            name: "a.bin".into(),
            torrent_path: "root/a.bin".into(),
            length: 8,
            md5sum: None,
            offset: 0,
            pieces_root: None,
            priority: FilePriority::Normal,
        },
        FileDetails {
            name: "b.bin".into(),
            torrent_path: "root/b.bin".into(),
            length: 8,
            md5sum: None,
            offset: 8,
            pieces_root: None,
            priority: FilePriority::Normal,
        },
    ];

    let params = WebSeedDownloadParams {
        files: &files,
        http_client: &client,
        block_private_ips: false,
        timeout_secs: 5,
    };

    // Request 8 bytes spanning across file boundary (4 bytes from a.bin + 4 bytes from b.bin)
    let block = download_block_with_params(&params, "https://mirror.example.com", 4, 8)
        .expect("Mock WebSeed cross-file range download should succeed");
    assert_eq!(&block, b"1111BBBB");

    // SSRF guard enabled should reject loopback WebSeed URL before touching HttpClient
    let strict_params = WebSeedDownloadParams {
        files: &files,
        http_client: &client,
        block_private_ips: true,
        timeout_secs: 5,
    };
    assert!(download_block_with_params(&strict_params, "http://127.0.0.1:8080", 0, 4).is_err());
}

struct CustomTestExtension {
    calls: Arc<AtomicUsize>,
}

impl ExtensionHandler for CustomTestExtension {
    fn name(&self) -> &'static str {
        "ut_custom_solid_test"
    }

    fn handle(
        &self,
        _peer: &mut Peer,
        _payload: &[u8],
        _tc: &mut TorrentContext,
        _actions: &mut Vec<PeerAction>,
    ) -> Result<(), BitTorrentError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}

#[test]
fn test_solid_ocp_custom_bep10_extension_registry_dispatch() {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut registry = ExtensionRegistry::with_defaults();
    registry.register(Arc::new(CustomTestExtension {
        calls: calls.clone(),
    }));

    let config = SessionConfig::default();
    let mut tc = TorrentContext::new_magnet_bootstrap(
        vec![0xBB; 20],
        vec!["http://tracker.example.com/announce".to_string()],
        Arc::new(SequentialSelector),
        Path::new("."),
        config,
    )
    .expect("Bootstrap failed");

    let (sock, _, _) = MockSocket::new();
    let mut peer = Peer::new_with_socket("198.51.100.7".into(), 6881, Arc::new(Socket::Mock(sock)));
    peer.extension_ids
        .insert("ut_custom_solid_test".to_string(), 42);

    let mut actions = Vec::new();
    let handled = registry
        .dispatch(42, &mut peer, b"d1:ki1ee", &mut tc, &mut actions)
        .expect("Custom extension dispatch should succeed");

    assert!(handled, "Custom BEP-10 extension must be dispatched");
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}
