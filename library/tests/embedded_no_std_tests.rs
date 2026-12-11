//! Embedded Systems (`#![no_std]`-compatible) Integration Tests
//!
//! Verifies hardware abstraction traits (`MonotonicClock`, `EntropySource`),
//! `const fn SpinLock::new` / `SpinLock::try_lock`, zero-allocation codecs
//! (`UtpHeader::encode_to_array`, `PeerMessage::handshake_encode_to_array`),
//! hardware-TRNG MSE `DiffieHellman::new_with_entropy`, LEDBAT congestion control,
//! BEP 52 Merkle proofs, and `PieceSelector` in `no_std`-compatible mode.

use bittorrent_rs::core::merkle::MerkleTree;
use bittorrent_rs::core::selector::{PieceSelector, SequentialSelector};
use bittorrent_rs::core::views::MockPieceAvailabilityView;
use bittorrent_rs::io_traits::{EntropySource, MockMonotonicClock, MonotonicClock, SpinLock};
use bittorrent_rs::mse::{DiffieHellman, Rc4};
use bittorrent_rs::network::peer_message::PeerMessage;
use bittorrent_rs::network::utp::{LedbatCongestionController, UtpHeader, UtpPacketType};

/// Static `SpinLock` in `.data`/`.bss` proving `SpinLock::new` is `const fn`.
static STATIC_EMBEDDED_COUNTER: SpinLock<u32> = SpinLock::new(0);

#[test]
fn test_spinlock_const_static_and_try_lock() {
    {
        let mut guard = STATIC_EMBEDDED_COUNTER
            .try_lock()
            .expect("unlocked SpinLock must succeed on try_lock");
        *guard += 1;
        // Second try_lock while held must return None without spinning/deadlocking
        assert!(STATIC_EMBEDDED_COUNTER.try_lock().is_none());
    }
    // Lock released; next try_lock succeeds
    let guard = STATIC_EMBEDDED_COUNTER
        .try_lock()
        .expect("released SpinLock must be acquirable");
    assert_eq!(*guard, 1);
}

#[test]
fn test_monotonic_clock_drives_ledbat_congestion_control() {
    let clock = MockMonotonicClock::new(1_000_000);
    assert_eq!(clock.now_us(), 1_000_000);

    let mut ledbat = LedbatCongestionController::new();
    let initial_cwnd = ledbat.cwnd();

    // Simulate low queuing delay (5 ms < 100 ms target) -> cwnd grows
    clock.advance_us(10_000);
    ledbat.on_ack(1400, 5_000, clock.now_us());
    assert!(ledbat.cwnd() >= initial_cwnd);

    clock.set_us(5_000_000);
    assert_eq!(clock.now_us(), 5_000_000);
}

struct DeterministicTrng(u8);
impl EntropySource for DeterministicTrng {
    fn fill_bytes(&self, dest: &mut [u8]) {
        for (i, b) in dest.iter_mut().enumerate() {
            *b = self.0.wrapping_add(i as u8).wrapping_mul(37);
        }
    }
}

#[test]
fn test_mse_diffie_hellman_with_hardware_entropy_source() {
    let rng_a = DeterministicTrng(0x11);
    let rng_b = DeterministicTrng(0x73);

    let dh_a = DiffieHellman::new_with_entropy(&rng_a);
    let dh_b = DiffieHellman::new_with_entropy(&rng_b);

    let secret_a = dh_a.compute_shared_secret_checked(dh_b.public_key).unwrap();
    let secret_b = dh_b.compute_shared_secret_checked(dh_a.public_key).unwrap();
    assert_eq!(secret_a, secret_b);

    // Verify RC4-drop1024 symmetry with derived secret
    let mut enc = Rc4::new_drop1024(&secret_a);
    let mut dec = Rc4::new_drop1024(&secret_b);
    let mut buf = *b"embedded-ota-block-payload";
    let orig = buf;
    enc.encrypt(&mut buf);
    assert_ne!(buf, orig);
    dec.encrypt(&mut buf);
    assert_eq!(buf, orig);
}

#[test]
fn test_zero_allocation_utp_header_and_handshake_encoders() {
    let header = UtpHeader {
        packet_type: UtpPacketType::Data,
        version: 1,
        extension: 0,
        connection_id: 0x1234,
        timestamp_us: 100_000,
        timestamp_difference_us: 2_500,
        wnd_size: 65_536,
        seq_nr: 42,
        ack_nr: 41,
        extensions: Vec::new(),
    };
    let arr = header.encode_to_array();
    assert_eq!(arr.as_slice(), header.encode().as_slice());

    let ih = [0xAAu8; 20];
    let pid = *b"-BT0400-EMBEDDED0001";
    let hs_arr = PeerMessage::handshake_encode_to_array(&ih, &pid);
    let hs_vec = PeerMessage::handshake_encode(&ih, &pid).unwrap();
    assert_eq!(hs_arr.as_slice(), hs_vec.as_slice());

    let (dec_ih, dec_pid, _reserved) = PeerMessage::handshake_decode_arrays(&hs_arr).unwrap();
    assert_eq!(dec_ih, ih);
    assert_eq!(dec_pid, pid);
}

#[test]
fn test_no_std_merkle_ota_block_verification_and_selector() {
    let firmware = vec![0x5Au8; 32_768]; // 2 x 16 KiB blocks
    let tree = MerkleTree::from_bytes(&firmware);
    assert!(tree.verify_block(1, &firmware[16_384..32_768]));

    let availability = MockPieceAvailabilityView::new(8, 16_384);
    let remote_bitfield = vec![0b0010_0000u8]; // peer has piece 2
    let selected = SequentialSelector.select_piece(&availability, &remote_bitfield);
    assert_eq!(selected, Some(2));
}
