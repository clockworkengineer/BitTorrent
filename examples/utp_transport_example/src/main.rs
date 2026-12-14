//! uTP (BEP 29) Framing, LEDBAT Congestion Control (RFC 6817) & SACK Recovery Example
//!
//! Demonstrates:
//! - Encoding and decoding 20-byte BEP 29 `UtpHeader` packets
//! - Building and parsing BEP 29 Selective Acknowledgement (SACK) bitmasks for out-of-order packets
//! - Driving `LedbatCongestionController` across low-delay ramp-up, queuing-delay backoff, and packet loss

use bittorrent_rs::{
    LedbatCongestionController, UtpHeader, UtpPacketType, build_sack_bitmask, is_seq_sacked,
    parse_sacked_seqs,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== uTP (BEP 29) Framing, SACK & LEDBAT Congestion Control Example ===\n");

    // 1. Encode & decode a 20-byte uTP DATA header
    let hdr = UtpHeader {
        packet_type: UtpPacketType::Data,
        version: 1,
        extension: 0,
        connection_id: 4242,
        timestamp_us: 1_234_567,
        timestamp_difference_us: 15_000,
        wnd_size: 65_536,
        seq_nr: 100,
        ack_nr: 99,
        extensions: Vec::new(),
    };
    let encoded = hdr.encode();
    let decoded = UtpHeader::decode(&encoded)?;
    println!(
        "[1] UtpHeader roundtrip ({} bytes): type={:?}, conn_id={}, seq={}, ack={}\n",
        encoded.len(),
        decoded.packet_type,
        decoded.connection_id,
        decoded.seq_nr,
        decoded.ack_nr
    );

    // 2. BEP 29 SACK bitmask arithmetic (ack_nr = 100, missing 101, received 102, 103, 105)
    let ack_nr = 100u16;
    let out_of_order = [102u16, 103, 105];
    let sack_mask = build_sack_bitmask(ack_nr, &out_of_order);
    let parsed = parse_sacked_seqs(ack_nr, &sack_mask);
    println!(
        "[2] BEP 29 SACK bitmask for ack_nr={}, OOO={:?}:",
        ack_nr, out_of_order
    );
    println!("    Bitmask bytes : {:02x?}", sack_mask);
    println!("    Parsed seqs   : {:?}", parsed);
    println!(
        "    seq 102 sacked={}, seq 104 sacked={}\n",
        is_seq_sacked(ack_nr, &sack_mask, 102),
        is_seq_sacked(ack_nr, &sack_mask, 104)
    );

    // 3. RFC 6817 LEDBAT Congestion Control simulation
    let mut cc = LedbatCongestionController::new();
    println!("[3] LEDBAT congestion window simulation:");
    println!("    Initial cwnd                     : {} B", cc.cwnd());
    // Low queuing delay (5 ms << 100 ms target) -> ramps cwnd up
    cc.on_ack(1_400, 5_000, 1_000_000);
    println!("    After low-delay ACK (5 ms)       : {} B", cc.cwnd());
    // High queuing delay (180 ms > 100 ms target) -> yields gracefully to foreground traffic
    cc.on_ack(1_400, 180_000, 1_050_000);
    println!("    After congested ACK (180 ms)     : {} B", cc.cwnd());
    // Packet loss -> multiplicative decrease (halves cwnd)
    cc.on_packet_loss();
    println!("    After packet loss                : {} B", cc.cwnd());

    Ok(())
}
