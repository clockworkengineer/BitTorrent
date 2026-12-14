//! WebTorrent / WebRTC Data Channel & Offline `MemStorage` Wire Protocol Example
//!
//! Demonstrates:
//! - Creating a loopback WebRTC Data Channel pair (`WebRtcSocketAdapter::create_pair`)
//! - Generating WebTorrent SDP offer/answer signaling payloads
//! - Writing & reading blocks with zero-disk `MemStorage` (`BlockWriter` / `BlockReader`)
//! - Sending & decoding BitTorrent wire messages (`PeerMessage`) over WebRTC without touching network or disk

use bittorrent_rs::{
    AsyncSocket, BlockReader, BlockWriter, MemStorage, PeerMessage, WebRtcSocketAdapter,
    create_webtorrent_answer, create_webtorrent_offer,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("=== WebTorrent / WebRTC & MemStorage Virtual Swarm Example ===\n");

    // 1. WebTorrent SDP offer / answer signaling
    let offer = create_webtorrent_offer("offer-001");
    let answer = create_webtorrent_answer("offer-001", "203.0.113.20");
    println!("[1] WebTorrent SDP signaling created:");
    println!(
        "    Offer  id={} ({} bytes SDP)",
        offer.offer_id,
        offer.offer.sdp.len()
    );
    println!(
        "    Answer id={} ({} bytes SDP)\n",
        answer.offer_id,
        answer.answer.sdp.len()
    );

    // 2. Zero-disk in-memory block storage (ideal for embedded / simulation / streaming)
    let storage = MemStorage::new(65_536);
    let payload = b"BitTorrent-rs WebRTC block payload!";
    storage.write_block(0, payload)?;
    let mut read_back = vec![0u8; payload.len()];
    storage.read_block(0, &mut read_back)?;
    println!(
        "[2] MemStorage roundtrip verified: \"{}\"\n",
        String::from_utf8_lossy(&read_back)
    );

    // 3. Exchange a BitTorrent wire `PeerMessage::Piece` over a loopback WebRTC Data Channel
    let (seeder_ch, leecher_ch) = WebRtcSocketAdapter::create_pair("webtorrent");
    let msg = PeerMessage::Piece {
        index: 0,
        begin: 0,
        block: &read_back,
    };
    let wire_bytes = msg.encode();
    let (n, decoded_str) = futures::executor::block_on(async {
        seeder_ch.write(&wire_bytes).await?;
        let mut recv_buf = vec![0u8; wire_bytes.len()];
        let n = leecher_ch.read(&mut recv_buf).await?;
        let decoded = PeerMessage::decode(&recv_buf[4..n])?;
        Ok::<_, bittorrent_rs::BitTorrentError>((n, format!("{:?}", decoded)))
    })?;
    println!("[3] WebRTC Data Channel wire exchange ({} bytes):", n);
    println!("    Decoded message : {}", decoded_str);
    println!("    Seeder stats    : {:?}", seeder_ch.get_stats());
    println!("    Leecher stats   : {:?}", leecher_ch.get_stats());

    Ok(())
}
