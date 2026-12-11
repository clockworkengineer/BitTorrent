//! Verification tests for the Size & Performance Refactor Plan:
//! - `DiskBlockStorage` O(log F) binary-search range resolution & LRU handle cache (>32 files)
//! - `CachedBlockStorage` BTreeMap::range filtered flush & lock-free disk write accuracy
//! - `PeerMessage::encode_to_stack` byte-for-byte parity with `PeerMessage::encode`

use bittorrent_rs::BitTorrentError;
use bittorrent_rs::io_traits::{BlockReader, BlockWriter};
use bittorrent_rs::metainfo::{FileDetails, FilePriority};
use bittorrent_rs::network::peer_message::PeerMessage;
use bittorrent_rs::storage::disk_block_storage::DiskBlockStorage;
use bittorrent_rs::storage::disk_cache::CachedBlockStorage;
use std::sync::{Arc, Mutex};

struct InMemStorage(Mutex<Vec<u8>>);

impl InMemStorage {
    fn new(size: usize) -> Self {
        Self(Mutex::new(vec![0u8; size]))
    }
}

impl BlockWriter for InMemStorage {
    fn write_block(&self, offset: u64, data: &[u8]) -> Result<(), BitTorrentError> {
        let mut guard = self.0.lock().unwrap();
        let s = offset as usize;
        guard[s..s + data.len()].copy_from_slice(data);
        Ok(())
    }
}

impl BlockReader for InMemStorage {
    fn read_block(&self, offset: u64, buffer: &mut [u8]) -> Result<usize, BitTorrentError> {
        let guard = self.0.lock().unwrap();
        let s = offset as usize;
        buffer.copy_from_slice(&guard[s..s + buffer.len()]);
        Ok(buffer.len())
    }
}

#[test]
fn test_disk_block_storage_binary_search_and_lru_handle_cache() {
    let dir = std::env::temp_dir().join(format!("bt_perf_disk_lru_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // Create 40 small files (> MAX_CACHED_FILE_HANDLES = 32) to exercise LRU eviction and binary search
    let mut files = Vec::new();
    for i in 0..40usize {
        let p = dir.join(format!("f{:02}.bin", i));
        std::fs::write(&p, vec![0u8; 1024]).unwrap();
        files.push(FileDetails {
            name: p.to_string_lossy().to_string(),
            length: 1024,
            offset: (i * 1024) as u64,
            md5sum: None,
            priority: FilePriority::Normal,
            torrent_path: format!("f{:02}.bin", i),
            pieces_root: None,
        });
    }

    let storage = DiskBlockStorage::new(files);
    assert_eq!(storage.total_capacity(), 40 * 1024);

    // Write a block spanning file 34 and file 35 boundary (offset 34*1024 + 512, len 1024)
    let payload: Vec<u8> = (0..1024).map(|b| (b % 251) as u8).collect();
    let span_offset = 34 * 1024 + 512;
    storage.write_block(span_offset, &payload).unwrap();

    // Touch all 40 files to trigger LRU evictions past 32 handles
    let mut tmp = [0u8; 16];
    for i in 0..40u64 {
        storage.read_block(i * 1024, &mut tmp).unwrap();
    }

    // Read back the boundary-spanning payload and verify exact match
    let mut read_back = vec![0u8; 1024];
    storage.read_block(span_offset, &mut read_back).unwrap();
    assert_eq!(read_back, payload);

    storage.close_cached_handles();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_cached_block_storage_range_flush_only_flushes_target_range() {
    let mem = Arc::new(InMemStorage::new(128 * 1024));
    let cache = CachedBlockStorage::new(mem.clone(), 1024 * 1024);

    // Write 3 non-adjacent dirty blocks: [0..16K), [32K..48K), [64K..80K)
    cache.write_block(0, &vec![0x11u8; 16384]).unwrap();
    cache.write_block(32768, &vec![0x22u8; 16384]).unwrap();
    cache.write_block(65536, &vec![0x33u8; 16384]).unwrap();

    // Flush only [32K..48K)
    cache.flush_range(32768, 16384).unwrap();

    // Underlying storage must have 0x22 at [32K..48K), and still zeros at [0..16K) and [64K..80K)
    let mut b0 = vec![0u8; 16];
    let mut b1 = vec![0u8; 16];
    let mut b2 = vec![0u8; 16];
    mem.read_block(0, &mut b0).unwrap();
    mem.read_block(32768, &mut b1).unwrap();
    mem.read_block(65536, &mut b2).unwrap();
    assert_eq!(b0, vec![0x00u8; 16]);
    assert_eq!(b1, vec![0x22u8; 16]);
    assert_eq!(b2, vec![0x00u8; 16]);

    // Overlapping predecessor: flush [1000..2000) should flush the [0..16K) block that overlaps it
    cache.flush_range(1000, 1000).unwrap();
    mem.read_block(0, &mut b0).unwrap();
    assert_eq!(b0, vec![0x11u8; 16]);
}

#[test]
fn test_peer_message_encode_to_stack_matches_encode_for_all_control_variants() {
    let root = [0xABu8; 32];
    let fixed_msgs = [
        PeerMessage::KeepAlive,
        PeerMessage::Choke,
        PeerMessage::Unchoke,
        PeerMessage::Interested,
        PeerMessage::NotInterested,
        PeerMessage::Have(42),
        PeerMessage::Request {
            index: 1,
            begin: 16384,
            length: 16384,
        },
        PeerMessage::Cancel {
            index: 2,
            begin: 0,
            length: 8192,
        },
        PeerMessage::Port(6881),
        PeerMessage::Suggest(7),
        PeerMessage::HaveAll,
        PeerMessage::HaveNone,
        PeerMessage::Reject {
            index: 3,
            begin: 32768,
            length: 16384,
        },
        PeerMessage::AllowedFast(99),
        PeerMessage::HashRequest {
            pieces_root: root,
            base_layer: 0,
            index: 4,
            length: 512,
            proof_layers: 3,
        },
        PeerMessage::HashReject {
            pieces_root: root,
            base_layer: 1,
            index: 8,
            length: 256,
            proof_layers: 2,
        },
    ];

    for msg in &fixed_msgs {
        let mut buf = [0u8; 64];
        let len = msg
            .encode_to_stack(&mut buf)
            .expect("fixed-size PeerMessage must encode to stack");
        assert_eq!(&buf[..len], msg.encode().as_slice());
    }

    // Variable-length variants return None
    let mut buf = [0u8; 64];
    assert!(
        PeerMessage::Bitfield(&[0xFF])
            .encode_to_stack(&mut buf)
            .is_none()
    );
    assert!(
        PeerMessage::Piece {
            index: 0,
            begin: 0,
            block: &[1, 2, 3],
        }
        .encode_to_stack(&mut buf)
        .is_none()
    );
    assert!(
        PeerMessage::Extended {
            ext_id: 1,
            payload: b"d1:ai1ee",
        }
        .encode_to_stack(&mut buf)
        .is_none()
    );
    assert!(
        PeerMessage::Hashes {
            pieces_root: root,
            base_layer: 0,
            index: 0,
            length: 1,
            proof_layers: 0,
            hashes: &[0u8; 32],
        }
        .encode_to_stack(&mut buf)
        .is_none()
    );
}
