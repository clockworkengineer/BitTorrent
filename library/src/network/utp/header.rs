//! uTP Packet Header Framing & SACK Codec (BEP 29) (SRP).

use crate::error::BitTorrentError;
use alloc::vec;
use alloc::vec::Vec;

/// The uTP extension types defined by BEP 29.
pub const UTP_EXT_SACK: u8 = 1;
pub const UTP_EXT_EXTENSION_BITS: u8 = 2;

/// A uTP extension header (BEP 29).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UtpExtension {
    /// Selective Acknowledgement (BEP 29).
    ///
    /// Contains a bitmask indicating received out-of-order packets starting at `ack_nr + 2`.
    /// The bitmask length is always a multiple of 4 bytes (minimum 4 bytes).
    SelectiveAck(Vec<u8>),
    /// Other extension header with type and raw data.
    Unknown { extension_type: u8, data: Vec<u8> },
}

impl UtpExtension {
    /// Returns the type identifier byte for this extension.
    pub fn extension_type(&self) -> u8 {
        match self {
            UtpExtension::SelectiveAck(_) => UTP_EXT_SACK,
            UtpExtension::Unknown { extension_type, .. } => *extension_type,
        }
    }

    /// Returns the extension payload data bytes.
    pub fn data(&self) -> &[u8] {
        match self {
            UtpExtension::SelectiveAck(data) => data,
            UtpExtension::Unknown { data, .. } => data,
        }
    }
}

/// Constructs a SACK bitmask from a set or slice of out-of-order received sequence numbers.
///
/// In BEP 29, the bitmask has reverse byte order:
/// - Byte 0: bits 0..7 represent `[ack_nr + 2 .. ack_nr + 9]` (bit 0 = `ack_nr + 2`).
/// - Byte 1: bits 0..7 represent `[ack_nr + 10 .. ack_nr + 17]`, and so on.
/// - `ack_nr + 1` is omitted because it represents the missing packet.
/// - The length must be at least 4 bytes and in multiples of 4.
pub fn build_sack_bitmask(ack_nr: u16, received_seqs: &[u16]) -> Vec<u8> {
    let mut max_bit_offset: Option<usize> = None;
    for &seq in received_seqs {
        let diff = seq.wrapping_sub(ack_nr);
        if diff >= 2 && diff < 32768 {
            let bit_offset = (diff - 2) as usize;
            max_bit_offset = Some(max_bit_offset.map_or(bit_offset, |m| m.max(bit_offset)));
        }
    }

    let Some(max_offset) = max_bit_offset else {
        return Vec::new();
    };

    let min_bytes = (max_offset / 8) + 1;
    // SACK length must be at least 4 bytes and in multiples of 4
    let num_bytes = ((min_bytes + 3) / 4).max(1) * 4;

    fn fill_sack_bits(ack_nr: u16, received_seqs: &[u16], out: &mut [u8]) {
        for &seq in received_seqs {
            let diff = seq.wrapping_sub(ack_nr);
            if diff >= 2 && diff < 32768 {
                let bit_offset = (diff - 2) as usize;
                let byte_idx = bit_offset / 8;
                let bit_idx = bit_offset % 8;
                if byte_idx < out.len() {
                    out[byte_idx] |= 1 << bit_idx;
                }
            }
        }
    }

    if num_bytes <= 32 {
        let mut stack_mask = [0u8; 32];
        fill_sack_bits(ack_nr, received_seqs, &mut stack_mask[..num_bytes]);
        return stack_mask[..num_bytes].to_vec();
    }

    let mut bitmask = vec![0u8; num_bytes];
    fill_sack_bits(ack_nr, received_seqs, &mut bitmask);
    bitmask
}

/// Returns true if the sequence number `seq` is indicated as received in the SACK bitmask.
pub fn is_seq_sacked(ack_nr: u16, bitmask: &[u8], seq: u16) -> bool {
    let diff = seq.wrapping_sub(ack_nr);
    if diff < 2 || diff >= 32768 {
        return false;
    }
    let bit_offset = (diff - 2) as usize;
    let byte_idx = bit_offset / 8;
    let bit_idx = bit_offset % 8;
    if byte_idx < bitmask.len() {
        (bitmask[byte_idx] & (1 << bit_idx)) != 0
    } else {
        false
    }
}

/// Parses a SACK bitmask and returns all selectively acknowledged sequence numbers in order.
pub fn parse_sacked_seqs(ack_nr: u16, bitmask: &[u8]) -> Vec<u16> {
    let mut seqs = Vec::new();
    for (byte_idx, &byte) in bitmask.iter().enumerate() {
        if byte == 0 {
            continue;
        }
        for bit_idx in 0..8 {
            if (byte & (1 << bit_idx)) != 0 {
                let bit_offset = byte_idx * 8 + bit_idx;
                let seq = ack_nr.wrapping_add((bit_offset + 2) as u16);
                seqs.push(seq);
            }
        }
    }
    seqs
}

/// Identifies missing sequence number ranges between `ack_nr + 1` and the highest out-of-order packet.
///
/// Returns a list of `(start_seq, end_seq)` inclusive tuples representing missing holes.
pub fn detect_receive_gaps(ack_nr: u16, ooo_seqs: &[u16]) -> Vec<(u16, u16)> {
    if ooo_seqs.is_empty() {
        return Vec::new();
    }
    let mut sorted = ooo_seqs.to_vec();
    sorted.sort_by(|&a, &b| a.wrapping_sub(ack_nr).cmp(&b.wrapping_sub(ack_nr)));

    let mut gaps = Vec::new();
    let mut expected = ack_nr.wrapping_add(1);

    for &seq in &sorted {
        let diff = seq.wrapping_sub(expected);
        if diff > 0 && diff < 32768 {
            // Gap from expected to seq - 1 inclusive
            gaps.push((expected, seq.wrapping_sub(1)));
        }
        expected = seq.wrapping_add(1);
    }

    gaps
}

/// Telemetry metrics for the uTP packet pipeline, out-of-order reassembly, and SACK loss recovery.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UtpPipelineMetrics {
    /// Total data and control packets transmitted.
    pub packets_sent: u64,
    /// Total data and control packets received.
    pub packets_recv: u64,
    /// Total payload bytes successfully sent.
    pub bytes_sent: u64,
    /// Total payload bytes received and assembled.
    pub bytes_recv: u64,
    /// Number of fast retransmissions triggered by SACK or 3 duplicate ACKs.
    pub retransmits_fast: u64,
    /// Number of retransmissions triggered by RTO timeout.
    pub retransmits_timeout: u64,
    /// Total duplicate ACKs received.
    pub duplicate_acks_count: u64,
    /// SACK packets sent by the receiver.
    pub sack_packets_sent: u64,
    /// SACK packets received by the sender.
    pub sack_packets_recv: u64,
    /// Number of distinct packet loss recovery events entered.
    pub loss_recovery_events: u64,
    /// Number of burst loss events detected (>= 2 concurrent gaps).
    pub burst_loss_events: u64,
    /// Current number of out-of-order packets buffered awaiting reassembly.
    pub out_of_order_buffered: usize,
    /// Highest number of out-of-order packets held in the reassembly buffer concurrently.
    pub max_out_of_order_depth: usize,
    /// Current Retransmission Timeout in microseconds.
    pub rto_us: u32,
    /// Smoothed Round-Trip Time in microseconds.
    pub srtt_us: u32,
    /// Round-Trip Time variation in microseconds.
    pub rttvar_us: u32,
    /// Current congestion window (`cwnd`) in bytes.
    pub cwnd_bytes: u32,
}

/// The five packet types defined by the uTP protocol (BEP 29).
///
/// The type is encoded in the upper 4 bits of the first header byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UtpPacketType {
    /// `ST_DATA (0)` â€” carries payload bytes.
    Data = 0,
    /// `ST_FIN (1)` â€” graceful connection close (no payload).
    Ack = 1,
    /// `ST_SYN (2)` â€” initiates a new connection.
    Syn = 2,
    /// `ST_RESET (3)` â€” immediately aborts the connection.
    Reset = 3,
    /// `ST_STATE (4)` â€” pure acknowledgement packet (no payload).
    State = 4,
}

impl UtpPacketType {
    /// Converts a raw 4-bit value into a `UtpPacketType`, or `None` if the value is unknown.
    pub fn from_u8(val: u8) -> Option<Self> {
        match val {
            0 => Some(UtpPacketType::Data),
            1 => Some(UtpPacketType::Ack),
            2 => Some(UtpPacketType::Syn),
            3 => Some(UtpPacketType::Reset),
            4 => Some(UtpPacketType::State),
            _ => None,
        }
    }
}

/// The uTP packet header with optional BEP 29 extension headers (e.g. SACK).
///
/// All multi-byte fields are big-endian. The `packet_type` and `version` share
/// the first byte (type in the upper 4 bits, version in the lower 4 bits).
///
/// | Field                    | Size | Description |
/// |--------------------------|------|-------------|
/// | `packet_type` + `version`| 1 B  | Upper nibble = type, lower nibble = version |
/// | `extension`              | 1 B  | Extension header type (`0` = none) |
/// | `connection_id`          | 2 B  | Connection identifier shared by both peers |
/// | `timestamp_us`           | 4 B  | Sender's wall clock in microseconds |
/// | `timestamp_difference_us`| 4 B  | One-way delay: `remote_ts - local_ts` |
/// | `wnd_size`               | 4 B  | Receive window advertised by the sender |
/// | `seq_nr`                 | 2 B  | Sequence number of this packet |
/// | `ack_nr`                 | 2 B  | Last sequence number acknowledged |
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UtpHeader {
    /// Packet type (upper 4 bits of byte 0).
    pub packet_type: UtpPacketType,
    /// Protocol version (lower 4 bits of byte 0). Always `1`.
    pub version: u8,
    /// Extension header indicator. `0` means no extension headers follow.
    pub extension: u8,
    /// Identifies the logical connection; shared by both sender and receiver.
    pub connection_id: u16,
    /// Sender's current timestamp in microseconds (used for delay measurement).
    pub timestamp_us: u32,
    /// Estimated one-way propagation delay reflected back to remote peer.
    pub timestamp_difference_us: u32,
    /// Number of bytes the sender is willing to buffer (receive window).
    pub wnd_size: u32,
    /// Sequence number of this packet.
    pub seq_nr: u16,
    /// The last sequence number the sender has acknowledged from the remote peer.
    pub ack_nr: u16,
    /// Any extension headers (e.g. SACK) appended to the 20-byte base header.
    pub extensions: Vec<UtpExtension>,
}

impl Default for UtpHeader {
    fn default() -> Self {
        Self {
            packet_type: UtpPacketType::Data,
            version: 1,
            extension: 0,
            connection_id: 0,
            timestamp_us: 0,
            timestamp_difference_us: 0,
            wnd_size: 1_048_576,
            seq_nr: 0,
            ack_nr: 0,
            extensions: Vec::new(),
        }
    }
}

impl UtpHeader {
    /// Decodes a uTP header and any attached extension headers from a buffer.
    ///
    /// Returns an error if `buf` is shorter than 20 bytes or if any extension header
    /// is truncated or malformed.
    pub fn decode(buf: &[u8]) -> Result<Self, BitTorrentError> {
        if buf.len() < 20 {
            return Err(BitTorrentError::Parse("uTP header too short".into()));
        }
        let type_ver = buf[0];
        let packet_type = UtpPacketType::from_u8(type_ver >> 4)
            .ok_or_else(|| BitTorrentError::Parse("Invalid uTP packet type".into()))?;
        let version = type_ver & 0x0F;
        if version != 1 {
            return Err(BitTorrentError::Parse(
                "Invalid uTP protocol version (expected 1)".into(),
            ));
        }
        let extension = buf[1];
        let connection_id = u16::from_be_bytes([buf[2], buf[3]]);
        let timestamp_us = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let timestamp_difference_us = u32::from_be_bytes([buf[8], buf[9], buf[10], buf[11]]);
        let wnd_size = u32::from_be_bytes([buf[12], buf[13], buf[14], buf[15]]);
        let seq_nr = u16::from_be_bytes([buf[16], buf[17]]);
        let ack_nr = u16::from_be_bytes([buf[18], buf[19]]);

        const MAX_UTP_EXTENSIONS: usize = 16;
        let mut extensions = Vec::new();
        let mut ext_type = extension;
        let mut offset = 20;

        while ext_type != 0 {
            if extensions.len() >= MAX_UTP_EXTENSIONS {
                return Err(BitTorrentError::Parse(
                    "uTP extension chain length limit exceeded".into(),
                ));
            }
            if buf.len() < offset + 2 {
                return Err(BitTorrentError::Parse(
                    "uTP extension header truncated".into(),
                ));
            }
            let next_ext = buf[offset];
            let ext_len = buf[offset + 1] as usize;
            offset += 2;
            if buf.len() < offset + ext_len {
                return Err(BitTorrentError::Parse(
                    "uTP extension data truncated".into(),
                ));
            }
            let ext_data = &buf[offset..offset + ext_len];
            match ext_type {
                UTP_EXT_SACK => {
                    if ext_len < 4 || ext_len % 4 != 0 {
                        return Err(BitTorrentError::Parse(
                            "Invalid uTP SACK bitmask length (must be >= 4 and multiple of 4)"
                                .into(),
                        ));
                    }
                    extensions.push(UtpExtension::SelectiveAck(ext_data.to_vec()));
                }
                _ => {
                    extensions.push(UtpExtension::Unknown {
                        extension_type: ext_type,
                        data: ext_data.to_vec(),
                    });
                }
            }
            offset += ext_len;
            ext_type = next_ext;
        }

        Ok(UtpHeader {
            packet_type,
            version,
            extension,
            connection_id,
            timestamp_us,
            timestamp_difference_us,
            wnd_size,
            seq_nr,
            ack_nr,
            extensions,
        })
    }

    /// Serializes the header and all attached extension headers into bytes (big-endian).
    ///
    /// If extensions are present, byte 1 is set to the first extension's type ID,
    /// and each extension header is serialized in sequence with `next_ext` linking.
    /// Encodes the fixed 20-byte uTP header into a stack array with zero heap allocation.
    pub fn encode_to_array(&self) -> [u8; 20] {
        let first_ext = self
            .extensions
            .first()
            .map(|e| e.extension_type())
            .unwrap_or(self.extension);
        let mut buf = [0u8; 20];
        buf[0] = ((self.packet_type as u8) << 4) | (self.version & 0x0F);
        buf[1] = first_ext;
        buf[2..4].copy_from_slice(&self.connection_id.to_be_bytes());
        buf[4..8].copy_from_slice(&self.timestamp_us.to_be_bytes());
        buf[8..12].copy_from_slice(&self.timestamp_difference_us.to_be_bytes());
        buf[12..16].copy_from_slice(&self.wnd_size.to_be_bytes());
        buf[16..18].copy_from_slice(&self.seq_nr.to_be_bytes());
        buf[18..20].copy_from_slice(&self.ack_nr.to_be_bytes());
        buf
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(
            20 + self
                .extensions
                .iter()
                .map(|e| 2 + e.data().len())
                .sum::<usize>(),
        );
        buf.extend_from_slice(&self.encode_to_array());

        for (i, ext) in self.extensions.iter().enumerate() {
            let next_ext = if i + 1 < self.extensions.len() {
                self.extensions[i + 1].extension_type()
            } else {
                0
            };
            buf.push(next_ext);
            buf.push(ext.data().len() as u8);
            buf.extend_from_slice(ext.data());
        }

        buf
    }

    /// Returns the total serialized size in bytes of this header including all extension headers.
    pub fn total_header_len(&self) -> usize {
        20 + self
            .extensions
            .iter()
            .map(|e| 2 + e.data().len())
            .sum::<usize>()
    }

    /// Returns the SACK bitmask slice if a SelectiveAck extension is present in the header.
    pub fn sack_bitmask(&self) -> Option<&[u8]> {
        self.extensions.iter().find_map(|ext| match ext {
            UtpExtension::SelectiveAck(mask) => Some(mask.as_slice()),
            _ => None,
        })
    }

    /// Returns true if the sequence number `seq` is selectively acknowledged by this header.
    pub fn is_seq_sacked(&self, seq: u16) -> bool {
        self.sack_bitmask()
            .map(|mask| is_seq_sacked(self.ack_nr, mask, seq))
            .unwrap_or(false)
    }

    /// Adds a SACK extension header with the given bitmask.
    pub fn with_sack(mut self, bitmask: Vec<u8>) -> Self {
        self.extension = UTP_EXT_SACK;
        self.extensions.push(UtpExtension::SelectiveAck(bitmask));
        self
    }
}

/// Helper function to determine if sequence number `seq` is acknowledged by `ack`
/// in 16-bit circular sequence space (`seq <= ack`).
#[inline]
pub fn seq_acked(seq: u16, ack: u16) -> bool {
    ack.wrapping_sub(seq) < 32768
}
