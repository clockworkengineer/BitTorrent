//! uTorrent Transport Protocol (uTP â€” BEP 29) & LEDBAT Congestion Control (RFC 6817)
//!
//! Provides uTP packet framing, 20-byte header encode/decode, one-way delay tracking,
//! dynamic congestion window (`cwnd`) scaling via LEDBAT, and a [`UtpSocketAdapter`]
//! that wraps a UDP socket as an [`crate::utils::io_traits::AsyncSocket`]-compatible peer transport.
//!
//! ## Protocol Overview
//!
//! - **Framing**: Fixed 20-byte header (big-endian) carrying sequence numbers, ACKs,
//!   receive window advertisement, and microsecond timestamps.
//! - **Delay Measurement**: Measures one-way propagation delay via `timestamp_us` and
//!   `timestamp_difference_us` headers without requiring synchronized clocks.
//! - **LEDBAT Congestion Control**: Target queuing delay threshold (100 ms), linear
//!   `cwnd` adjustment `(TARGET - queuing_delay) / TARGET`, and fast retransmit /
//!   multiplicative decrease (`cwnd = max(cwnd / 2, MIN_CWND)`) on packet loss or
//!   3 duplicate ACKs.
//! - **Connection State Machine**: `ST_SYN` (initiate) â†’ `ST_DATA` / `ST_STATE` (transfer)
//!   â†’ `ST_RESET` (abort) / `ST_FIN` (graceful close).

pub mod congestion;
pub mod header;
#[cfg(feature = "std")]
pub mod socket;

pub use congestion::*;
pub use header::*;
#[cfg(feature = "std")]
pub use socket::*;
