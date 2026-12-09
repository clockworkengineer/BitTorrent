//! uTP UDP Socket Adapter & Pipelined Reassembly Engine (SRP).

use super::congestion::{LedbatCongestionController, LossRecoveryState};
use super::header::{
    UTP_EXT_SACK, UtpExtension, UtpHeader, UtpPacketType, UtpPipelineMetrics, build_sack_bitmask,
    detect_receive_gaps, is_seq_sacked, seq_acked,
};
use crate::error::BitTorrentError;
use crate::io_traits::AsyncSocket;
use crate::utils::util::LockExt;
use std::collections::{BTreeMap, VecDeque};
use std::net::UdpSocket;
use std::sync::{Arc, Mutex};

/// Adapts a UDP socket to the [`AsyncSocket`] trait using the uTP framing protocol and LEDBAT.
///
/// `UtpSocketAdapter` implements the uTP connection state machine:
/// - **`connect()`** â€” sends a `ST_SYN` packet to initiate the handshake.
/// - **`write()`** â€” wraps the payload in a `ST_DATA` packet with sequence tracking and LEDBAT window checks.
/// - **`read()`** â€” receives UDP datagrams, measures one-way delay, updates LEDBAT `cwnd`, and sends `ST_STATE` ACKs.
/// - **`close()`** â€” sends `ST_RESET` and marks the socket as closed.
/// A packet sent by the adapter that is tracked until acknowledged.
#[derive(Debug, Clone)]
pub struct SentPacket {
    /// Sequence number of the packet.
    pub seq: u16,
    /// Time when the packet was first transmitted.
    pub timestamp: std::time::Instant,
    /// Payload bytes.
    pub payload: Vec<u8>,
    /// Whether this packet has been selectively acknowledged via a SACK extension.
    pub sacked: bool,
    /// Number of times this packet has been retransmitted.
    pub retransmit_count: u32,
    /// Timestamp when this packet was most recently sent or retransmitted.
    pub last_sent_time: std::time::Instant,
}

/// Adapts a UDP socket to the [`AsyncSocket`] trait using the uTP framing protocol, LEDBAT,
/// dynamic SACK out-of-order reassembly, and fast loss recovery pipeline.
///
/// `UtpSocketAdapter` implements the uTP connection state machine and pipeline:
/// - **`connect()`** â€” sends a `ST_SYN` packet to initiate the handshake.
/// - **`write()`** â€” wraps the payload in a `ST_DATA` packet with sequence tracking and LEDBAT window checks.
/// - **`read()`** â€” receives UDP datagrams, measures one-way delay, updates LEDBAT `cwnd`, and sends `ST_STATE` ACKs.
/// - **`close()`** â€” sends `ST_RESET` and marks the socket as closed.
/// - **SACK (BEP 29)** â€” generates SACK extension headers when out-of-order packets arrive, stitches contiguous packets,
///   and detects gaps in the sender pipeline to trigger SACK-driven Fast Retransmit without waiting for RTO.
/// - **Burst Loss Recovery** â€” scales congestion window gracefully during burst drop events and avoids redundant window halving.
#[derive(Debug)]
pub struct UtpSocketAdapter {
    udp: Arc<UdpSocket>,
    connection_id: u16,
    seq_nr: Mutex<u16>,
    ack_nr: Mutex<u16>,
    closed: std::sync::atomic::AtomicBool,
    // LEDBAT Congestion Controller & delay tracking
    controller: Mutex<LedbatCongestionController>,
    last_remote_timestamp_us: Mutex<u32>,
    last_remote_recv_us: Mutex<u32>,
    sent_packets: Mutex<VecDeque<SentPacket>>,
    // Out-of-order packet reassembly & buffered incoming bytes
    out_of_order_received: Mutex<BTreeMap<u16, Vec<u8>>>,
    recv_buffer: Mutex<VecDeque<u8>>,
    metrics: Mutex<UtpPipelineMetrics>,
    max_out_of_order_packets: usize,
}

impl UtpSocketAdapter {
    /// Connects to a remote peer and returns a ready `UtpSocketAdapter`.
    ///
    /// Binds a local UDP socket on an ephemeral port, connects it to `ip:port`,
    /// and sends an initial `ST_SYN` packet to begin the uTP handshake.
    ///
    /// Returns an error if the UDP socket cannot be bound or the `ST_SYN` cannot be sent.
    pub fn connect(ip: &str, port: u16) -> Result<Self, BitTorrentError> {
        let is_ipv6 = ip.contains(':');
        let bind_addr = if is_ipv6 { "[::]:0" } else { "0.0.0.0:0" };
        let udp = UdpSocket::bind(bind_addr).map_err(BitTorrentError::Io)?;
        let remote_addr = crate::util::format_socket_addr(ip, port);
        udp.connect(remote_addr).map_err(BitTorrentError::Io)?;

        let connection_id = rand::random::<u16>();
        let adapter = Self::from_raw_socket(udp, connection_id);

        // Send ST_SYN handshake packet
        adapter.send_packet(UtpPacketType::Syn, &[])?;

        Ok(adapter)
    }

    /// Wraps an already bound and connected `UdpSocket` into a `UtpSocketAdapter`.
    pub fn from_raw_socket(udp: UdpSocket, connection_id: u16) -> Self {
        let _ = udp.set_read_timeout(Some(std::time::Duration::from_millis(200)));
        UtpSocketAdapter {
            udp: Arc::new(udp),
            connection_id,
            seq_nr: Mutex::new(1),
            ack_nr: Mutex::new(0),
            closed: std::sync::atomic::AtomicBool::new(false),
            controller: Mutex::new(LedbatCongestionController::new()),
            last_remote_timestamp_us: Mutex::new(0),
            last_remote_recv_us: Mutex::new(0),
            sent_packets: Mutex::new(VecDeque::new()),
            out_of_order_received: Mutex::new(BTreeMap::new()),
            recv_buffer: Mutex::new(VecDeque::new()),
            metrics: Mutex::new(UtpPipelineMetrics::default()),
            max_out_of_order_packets: 512,
        }
    }

    /// Returns a snapshot of the pipeline telemetry metrics.
    pub fn pipeline_metrics(&self) -> UtpPipelineMetrics {
        let mut m = self.metrics.lock_safe().clone();
        let ctrl = self.controller.lock_safe();
        m.cwnd_bytes = ctrl.cwnd();
        m.rto_us = ctrl.rto_us();
        m.srtt_us = ctrl.srtt_us().unwrap_or(0);
        m.rttvar_us = ctrl.rttvar_us();
        m.out_of_order_buffered = self.out_of_order_received.lock_safe().len();
        m
    }

    /// Returns the current loss recovery state of the congestion controller.
    pub fn loss_recovery_state(&self) -> LossRecoveryState {
        self.controller.lock_safe().loss_recovery_state()
    }

    /// Returns true if the adapter is currently inside an active fast recovery epoch.
    pub fn is_in_loss_recovery(&self) -> bool {
        self.controller.lock_safe().is_in_recovery()
    }

    /// Returns all sequence numbers currently buffered out-of-order on the receiver.
    pub fn out_of_order_sequences(&self) -> Vec<u16> {
        self.out_of_order_received
            .lock_safe()
            .keys()
            .cloned()
            .collect()
    }

    /// Detects missing sequence ranges currently unreceived between `ack_nr + 1` and buffered packets.
    pub fn detect_receive_gaps(&self) -> Vec<(u16, u16)> {
        let ooo = self.out_of_order_sequences();
        let ack = *self.ack_nr.lock_safe();
        detect_receive_gaps(ack, &ooo)
    }

    /// Sets the maximum capacity of the out-of-order reassembly buffer.
    pub fn set_max_out_of_order_packets(&mut self, max: usize) {
        self.max_out_of_order_packets = max;
    }

    /// Returns the current congestion window (`cwnd`) of the adapter in bytes.
    pub fn cwnd(&self) -> u32 {
        self.controller.lock_safe().cwnd()
    }

    /// Sets the next outgoing sequence number (primarily for testing out-of-order delivery).
    pub fn set_seq_nr(&self, seq: u16) {
        *self.seq_nr.lock_safe() = seq;
    }

    /// Returns the estimated base delay in microseconds.
    pub fn base_delay(&self) -> u32 {
        self.controller.lock_safe().base_delay()
    }

    /// Returns the latest estimated queuing delay in microseconds.
    pub fn queuing_delay(&self) -> u32 {
        self.controller.lock_safe().queuing_delay()
    }

    /// Returns the number of bytes currently in flight (excluding SACKed packets).
    pub fn bytes_in_flight(&self) -> u32 {
        self.sent_packets
            .lock_safe()
            .iter()
            .filter(|p| !p.sacked)
            .map(|p| p.payload.len() as u32)
            .sum()
    }

    /// Returns the number of sent packets currently marked as SACKed by the peer.
    pub fn sacked_packets_count(&self) -> usize {
        self.sent_packets
            .lock_safe()
            .iter()
            .filter(|p| p.sacked)
            .count()
    }

    /// Returns the number of out-of-order packets currently buffered awaiting reassembly.
    pub fn out_of_order_count(&self) -> usize {
        self.out_of_order_received.lock_safe().len()
    }

    /// Manually records a sent packet into the unacknowledged queue (for testing loss and pipeline simulation).
    pub fn record_sent_packet(&self, seq: u16, payload: &[u8]) {
        let mut sent = self.sent_packets.lock_safe();
        sent.push_back(SentPacket {
            seq,
            timestamp: std::time::Instant::now(),
            payload: payload.to_vec(),
            sacked: false,
            retransmit_count: 0,
            last_sent_time: std::time::Instant::now(),
        });
    }

    /// Retransmits an unacknowledged data packet without advancing `seq_nr`.
    pub fn retransmit_data_packet(&self, seq: u16, payload: &[u8]) -> Result<(), BitTorrentError> {
        let ack = *self.ack_nr.lock_safe();

        let now_us = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros()
            & 0xFFFFFFFF) as u32;

        let last_ts = *self.last_remote_timestamp_us.lock_safe();
        let last_recv = *self.last_remote_recv_us.lock_safe();
        let timestamp_difference_us = if last_ts > 0 {
            last_recv.wrapping_sub(last_ts)
        } else {
            0
        };

        let header = UtpHeader {
            packet_type: UtpPacketType::Data,
            version: 1,
            extension: 0,
            connection_id: self.connection_id,
            timestamp_us: now_us,
            timestamp_difference_us,
            wnd_size: 1_048_576,
            seq_nr: seq,
            ack_nr: ack,
            extensions: Vec::new(),
        };

        let mut packet = header.encode();
        packet.extend_from_slice(payload);

        self.udp.send(&packet).map_err(BitTorrentError::Io)?;
        let mut m = self.metrics.lock_safe();
        m.packets_sent += 1;
        m.bytes_sent += payload.len() as u64;
        Ok(())
    }

    /// Checks inflight packets for Retransmission Timeouts (RTO) and retransmits the earliest expired packet.
    pub fn check_timeouts(&self) {
        let rto = { self.controller.lock_safe().current_rto_duration() };
        let mut timeout_pkt = None;
        {
            let mut sent = self.sent_packets.lock_safe();
            for pkt in sent.iter_mut() {
                if !pkt.sacked && pkt.last_sent_time.elapsed() >= rto {
                    timeout_pkt = Some((pkt.seq, pkt.payload.clone()));
                    pkt.last_sent_time = std::time::Instant::now();
                    pkt.retransmit_count += 1;
                    break; // Retransmit earliest timed-out packet per RFC 6298
                }
            }
        }

        if let Some((seq, payload)) = timeout_pkt {
            let _ = self.retransmit_data_packet(seq, &payload);
            let mut ctrl = self.controller.lock_safe();
            ctrl.on_rto_timeout();
            let mut m = self.metrics.lock_safe();
            m.retransmits_timeout += 1;
            m.loss_recovery_events += 1;
        }
    }

    /// Builds and sends a uTP packet of the given type with optional extension headers and payload.
    pub fn send_packet_with_extensions(
        &self,
        packet_type: UtpPacketType,
        payload: &[u8],
        extensions: Vec<UtpExtension>,
    ) -> Result<(), BitTorrentError> {
        let mut seq = self.seq_nr.lock_safe();
        let ack = self.ack_nr.lock_safe();

        let now_us = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_micros()
            & 0xFFFFFFFF) as u32;

        let last_ts = *self.last_remote_timestamp_us.lock_safe();
        let last_recv = *self.last_remote_recv_us.lock_safe();
        let timestamp_difference_us = if last_ts > 0 {
            last_recv.wrapping_sub(last_ts)
        } else {
            0
        };

        let first_ext = extensions.first().map(|e| e.extension_type()).unwrap_or(0);
        let header = UtpHeader {
            packet_type,
            version: 1,
            extension: first_ext,
            connection_id: self.connection_id,
            timestamp_us: now_us,
            timestamp_difference_us,
            wnd_size: 1_048_576,
            seq_nr: *seq,
            ack_nr: *ack,
            extensions: extensions.clone(),
        };

        let mut packet = header.encode();
        packet.extend_from_slice(payload);

        self.udp.send(&packet).map_err(BitTorrentError::Io)?;

        {
            let mut m = self.metrics.lock_safe();
            m.packets_sent += 1;
            if packet_type == UtpPacketType::Data {
                m.bytes_sent += payload.len() as u64;
            }
            if extensions
                .iter()
                .any(|e| e.extension_type() == UTP_EXT_SACK)
            {
                m.sack_packets_sent += 1;
            }
        }

        if packet_type == UtpPacketType::Data {
            let mut sent = self.sent_packets.lock_safe();
            sent.push_back(SentPacket {
                seq: *seq,
                timestamp: std::time::Instant::now(),
                payload: payload.to_vec(),
                sacked: false,
                retransmit_count: 0,
                last_sent_time: std::time::Instant::now(),
            });
            if sent.len() > 256 {
                sent.pop_front();
            }
        }

        *seq = seq.wrapping_add(1);
        Ok(())
    }

    /// Builds and sends a uTP packet of the given type with the supplied payload.
    pub fn send_packet(
        &self,
        packet_type: UtpPacketType,
        payload: &[u8],
    ) -> Result<(), BitTorrentError> {
        self.send_packet_with_extensions(packet_type, payload, Vec::new())
    }
}

impl AsyncSocket for UtpSocketAdapter {
    /// Receives one uTP DATA packet and copies its payload into `buf`.
    ///
    /// Loops until data is available, handling out-of-order reassembly and SACK generation.
    /// Returns `Ok(0)` if a `ST_RESET` packet is received or the socket is closed.
    async fn read(&self, buf: &mut [u8]) -> Result<usize, BitTorrentError> {
        if self.closed.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(0);
        }

        // Drain any contiguous buffered payload from out-of-order reassembly first
        {
            let mut recv = self.recv_buffer.lock_safe();
            if !recv.is_empty() {
                let to_read = buf.len().min(recv.len());
                for (i, byte) in recv.drain(..to_read).enumerate() {
                    buf[i] = byte;
                }
                return Ok(to_read);
            }
        }

        let mut packet_buf = vec![0u8; 2048];
        loop {
            if self.closed.load(std::sync::atomic::Ordering::Relaxed) {
                return Ok(0);
            }
            let n = match self.udp.recv(&mut packet_buf) {
                Ok(n) => n,
                Err(ref e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    self.check_timeouts();
                    continue;
                }
                Err(ref e)
                    if e.raw_os_error() == Some(10054)
                        || e.kind() == std::io::ErrorKind::ConnectionReset =>
                {
                    // Windows WSAECONNRESET (10054) delivered when ICMP port unreachable is received
                    continue;
                }
                Err(e) => return Err(BitTorrentError::Io(e)),
            };
            if n < 20 {
                continue;
            }

            {
                let mut m = self.metrics.lock_safe();
                m.packets_recv += 1;
            }

            if let Ok(header) = UtpHeader::decode(&packet_buf[..n]) {
                let now_us = (std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_micros()
                    & 0xFFFFFFFF) as u32;

                // Track remote timestamps for our reflected timestamp_difference_us
                if header.timestamp_us > 0 {
                    *self.last_remote_timestamp_us.lock_safe() = header.timestamp_us;
                    *self.last_remote_recv_us.lock_safe() = now_us;
                }

                if header.sack_bitmask().is_some() {
                    let mut m = self.metrics.lock_safe();
                    m.sack_packets_recv += 1;
                }

                // Acknowledge sent packets, updating RTT and selective SACK bitmask
                let mut bytes_acked: u32 = 0;
                let mut packets_to_fast_retransmit = Vec::new();
                let mut highest_sacked_seq: Option<u16> = None;

                {
                    let mut sent = self.sent_packets.lock_safe();
                    let mut unacked = VecDeque::new();
                    while let Some(mut pkt) = sent.pop_front() {
                        if seq_acked(pkt.seq, header.ack_nr) {
                            if !pkt.sacked {
                                bytes_acked = bytes_acked.saturating_add(pkt.payload.len() as u32);
                                if pkt.retransmit_count == 0 {
                                    let sample_rtt_us = pkt.timestamp.elapsed().as_micros() as u32;
                                    self.controller.lock_safe().update_rtt(sample_rtt_us);
                                }
                            }
                        } else {
                            if let Some(mask) = header.sack_bitmask() {
                                if is_seq_sacked(header.ack_nr, mask, pkt.seq) && !pkt.sacked {
                                    pkt.sacked = true;
                                    bytes_acked =
                                        bytes_acked.saturating_add(pkt.payload.len() as u32);
                                    highest_sacked_seq =
                                        Some(highest_sacked_seq.map_or(pkt.seq, |m| {
                                            if seq_acked(m, pkt.seq) { pkt.seq } else { m }
                                        }));
                                }
                            }
                            unacked.push_back(pkt);
                        }
                    }

                    // SACK Fast Loss Detection (RFC 6675 / BEP 29):
                    // An unacknowledged packet is considered lost if at least 3 SACKed packets
                    // have arrived with sequence numbers ahead of it.
                    if let Some(highest_sacked) = highest_sacked_seq {
                        let sacked_seqs: Vec<u16> =
                            unacked.iter().filter(|p| p.sacked).map(|p| p.seq).collect();

                        for pkt in unacked.iter_mut() {
                            if !pkt.sacked
                                && seq_acked(pkt.seq, highest_sacked)
                                && pkt.seq != highest_sacked
                            {
                                let sacked_after = sacked_seqs
                                    .iter()
                                    .filter(|&&s| seq_acked(pkt.seq, s) && s != pkt.seq)
                                    .count();
                                if sacked_after >= 3
                                    && pkt.last_sent_time.elapsed()
                                        >= std::time::Duration::from_millis(15)
                                {
                                    packets_to_fast_retransmit.push((pkt.seq, pkt.payload.clone()));
                                    pkt.last_sent_time = std::time::Instant::now();
                                    pkt.retransmit_count += 1;
                                }
                            }
                        }
                    }

                    *sent = unacked;
                }

                // Update LEDBAT controller with ACK and delay sample
                let now_us_u64 = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_micros() as u64;

                {
                    let mut ctrl = self.controller.lock_safe();
                    ctrl.set_remote_window(header.wnd_size);
                    let triggered_dup = ctrl.handle_ack(
                        header.ack_nr,
                        bytes_acked,
                        header.timestamp_difference_us,
                        now_us_u64,
                    );
                    if triggered_dup {
                        let mut m = self.metrics.lock_safe();
                        m.duplicate_acks_count += 3;
                    }
                }

                // Execute any fast retransmissions triggered by SACK analysis
                if !packets_to_fast_retransmit.is_empty() {
                    let is_burst = packets_to_fast_retransmit.len() >= 2;
                    let highest_sent = *self.seq_nr.lock_safe();
                    {
                        let mut ctrl = self.controller.lock_safe();
                        if ctrl.enter_recovery(highest_sent, is_burst) {
                            let mut m = self.metrics.lock_safe();
                            m.loss_recovery_events += 1;
                            if is_burst {
                                m.burst_loss_events += 1;
                            }
                        }
                    }

                    for (seq, payload) in &packets_to_fast_retransmit {
                        let _ = self.retransmit_data_packet(*seq, payload);
                        let mut m = self.metrics.lock_safe();
                        m.retransmits_fast += 1;
                    }
                }

                if header.packet_type == UtpPacketType::Reset {
                    return Ok(0); // Connection aborted by remote
                }

                if header.packet_type == UtpPacketType::Data {
                    let total_hdr = header.total_header_len();
                    let payload = if n >= total_hdr {
                        &packet_buf[total_hdr..n]
                    } else {
                        &[]
                    };

                    {
                        let mut m = self.metrics.lock_safe();
                        m.bytes_recv += payload.len() as u64;
                    }

                    let cumulative_ack = {
                        let mut ack_guard = self.ack_nr.lock_safe();
                        let current_ack = *ack_guard;

                        if current_ack == 0 {
                            // First data packet received
                            *ack_guard = header.seq_nr;
                            let mut recv = self.recv_buffer.lock_safe();
                            recv.extend(payload);
                        } else if header.seq_nr == current_ack.wrapping_add(1) {
                            // In-order arrival
                            *ack_guard = header.seq_nr;
                            let mut recv = self.recv_buffer.lock_safe();
                            recv.extend(payload);

                            // Stitch any consecutive out-of-order packets buffered
                            let mut ooo = self.out_of_order_received.lock_safe();
                            while let Some(next_p) = ooo.remove(&ack_guard.wrapping_add(1)) {
                                *ack_guard = ack_guard.wrapping_add(1);
                                recv.extend(next_p);
                            }
                            let mut m = self.metrics.lock_safe();
                            m.out_of_order_buffered = ooo.len();
                        } else if !seq_acked(header.seq_nr, current_ack) {
                            // Out-of-order packet ahead of expected sequence
                            let mut ooo = self.out_of_order_received.lock_safe();
                            let distance = header.seq_nr.wrapping_sub(current_ack);
                            if distance < 32768 && ooo.len() < self.max_out_of_order_packets {
                                ooo.insert(header.seq_nr, payload.to_vec());
                                let mut m = self.metrics.lock_safe();
                                m.out_of_order_buffered = ooo.len();
                                m.max_out_of_order_depth = m.max_out_of_order_depth.max(ooo.len());
                            }
                        }

                        *ack_guard
                    }; // ack_guard dropped here to prevent reentrancy deadlock when calling send_packet below

                    // Acknowledge receipt with ST_STATE, attaching SACK if out-of-order packets exist
                    let ooo_keys: Vec<u16> = self
                        .out_of_order_received
                        .lock_safe()
                        .keys()
                        .cloned()
                        .collect();
                    if !ooo_keys.is_empty() {
                        let sack_mask = build_sack_bitmask(cumulative_ack, &ooo_keys);
                        if !sack_mask.is_empty() {
                            let _ = self.send_packet_with_extensions(
                                UtpPacketType::State,
                                &[],
                                vec![UtpExtension::SelectiveAck(sack_mask)],
                            );
                        } else {
                            let _ = self.send_packet(UtpPacketType::State, &[]);
                        }
                    } else {
                        let _ = self.send_packet(UtpPacketType::State, &[]);
                    }

                    let mut recv = self.recv_buffer.lock_safe();
                    if !recv.is_empty() {
                        let to_read = buf.len().min(recv.len());
                        for (i, byte) in recv.drain(..to_read).enumerate() {
                            buf[i] = byte;
                        }
                        return Ok(to_read);
                    }
                }
            }
        }
    }

    /// Wraps `buf` in a `ST_DATA` uTP packet and sends it over UDP, respecting LEDBAT congestion window.
    ///
    /// Returns an error if the socket is already closed.
    async fn write(&self, buf: &[u8]) -> Result<usize, BitTorrentError> {
        if self.closed.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(BitTorrentError::Io(std::io::Error::new(
                std::io::ErrorKind::ConnectionAborted,
                "Socket closed",
            )));
        }

        // Check for timeouts and retransmit if expired before writing new data
        self.check_timeouts();

        // Check congestion window before sending
        let start_wait = std::time::Instant::now();
        loop {
            let in_flight: u32 = self.bytes_in_flight();
            let can_send = self.controller.lock_safe().can_send(in_flight);
            if can_send || start_wait.elapsed() > std::time::Duration::from_millis(500) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        self.send_packet(UtpPacketType::Data, buf)?;
        Ok(buf.len())
    }

    /// Closes the connection by sending `ST_RESET` and marking the adapter as closed.
    ///
    /// Subsequent calls to `read()` or `write()` will return an error or `Ok(0)`.
    fn close(&self) {
        if !self.closed.swap(true, std::sync::atomic::Ordering::Relaxed) {
            // Notify the remote peer that we are aborting
            let _ = self.send_packet(UtpPacketType::Reset, &[]);
        }
    }
}
