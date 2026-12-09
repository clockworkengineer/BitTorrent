//! LEDBAT Congestion Control & Delay Tracking (RFC 6817) (SRP).

use super::header::seq_acked;

/// A single delay measurement bucket for tracking historical minimum propagation delays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelayBucket {
    /// Minimum one-way delay observed during this bucket's time window in microseconds.
    pub min_delay: u32,
    /// Start timestamp of this bucket in microseconds.
    pub start_time_us: u64,
}

impl DelayBucket {
    /// Creates a new empty bucket starting at `start_time_us`.
    pub fn new(start_time_us: u64) -> Self {
        Self {
            min_delay: u32::MAX,
            start_time_us,
        }
    }
}

/// Tracks minimum base delays across a circular sliding window of time buckets.
///
/// Implements the base delay filter recommended by RFC 6817 (LEDBAT) Section 4.2.
/// Defaults to 4 buckets of 60 seconds each (4 minutes total history), ensuring
/// obsolete minimums caused by route changes or clock drift expire automatically.
#[derive(Debug, Clone)]
pub struct DelayTracker {
    buckets: [DelayBucket; 4],
    current_idx: usize,
    bucket_duration_us: u64,
    last_sample_us: u32,
}

impl Default for DelayTracker {
    fn default() -> Self {
        Self::new(60_000_000) // 60 seconds per bucket = 4 minutes history
    }
}

impl DelayTracker {
    /// Creates a new `DelayTracker` with the specified bucket duration in microseconds.
    pub fn new(bucket_duration_us: u64) -> Self {
        Self {
            buckets: [
                DelayBucket::new(0),
                DelayBucket::new(0),
                DelayBucket::new(0),
                DelayBucket::new(0),
            ],
            current_idx: 0,
            bucket_duration_us,
            last_sample_us: 0,
        }
    }

    /// Records a new one-way delay sample at timestamp `now_us`.
    pub fn add_sample(&mut self, delay_us: u32, now_us: u64) {
        if delay_us == 0 {
            return;
        }
        self.last_sample_us = delay_us;

        let cur = &mut self.buckets[self.current_idx];
        if cur.start_time_us == 0 {
            cur.start_time_us = now_us;
            cur.min_delay = delay_us;
        } else if now_us.saturating_sub(cur.start_time_us) >= self.bucket_duration_us {
            // Advance to the next bucket in the circular buffer
            self.current_idx = (self.current_idx + 1) % self.buckets.len();
            self.buckets[self.current_idx] = DelayBucket {
                min_delay: delay_us,
                start_time_us: now_us,
            };
        } else {
            cur.min_delay = cur.min_delay.min(delay_us);
        }
    }

    /// Computes the estimated base delay (minimum observed delay across non-expired buckets).
    ///
    /// If no valid samples have been recorded yet, returns `u32::MAX`.
    pub fn base_delay(&self) -> u32 {
        let mut min = u32::MAX;
        for b in &self.buckets {
            if b.start_time_us > 0 && b.min_delay < min {
                min = b.min_delay;
            }
        }
        min
    }

    /// Returns the latest delay sample received, or 0 if none has been received.
    pub fn last_sample(&self) -> u32 {
        self.last_sample_us
    }

    /// Returns the configured duration of a single bucket in microseconds.
    pub fn bucket_duration_us(&self) -> u64 {
        self.bucket_duration_us
    }
}

/// The loss recovery state of the congestion controller (RFC 6582 NewReno / RFC 6817).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LossRecoveryState {
    /// Normal operation: LEDBAT adjusts window linearly based on queuing delay.
    #[default]
    Normal,
    /// Fast recovery epoch: window has been scaled down; subsequent duplicate ACKs or SACKs
    /// covering sequence numbers at or below `recovery_seq` do not repeatedly halve the window.
    Recovery {
        /// Sequence number that must be cumulatively acknowledged to exit recovery.
        recovery_seq: u16,
        /// The reduced congestion window for this recovery period.
        loss_window: u32,
    },
}

/// LEDBAT (Low Extra Delay Background Transport â€” RFC 6817) Congestion Controller.
///
/// Implements delay-based congestion control:
/// - Target queuing delay: 100 ms (100,000 Âµs).
/// - Dynamic `cwnd` scaling proportional to `(TARGET - queuing_delay) / TARGET`.
/// - Fast Retransmit / Multiplicative Decrease on 3 duplicate ACKs or packet loss (`cwnd = max(cwnd / 2, MIN_CWND)`).
/// - SACK-driven Fast Recovery with bounded window reduction and burst loss scaling.
#[derive(Debug, Clone)]
pub struct LedbatCongestionController {
    target_delay_us: u32,
    cwnd: u32,
    cwnd_float: f64,
    min_cwnd: u32,
    max_cwnd: u32,
    mss: u32,
    delay_tracker: DelayTracker,
    last_queuing_delay_us: u32,
    last_ack_nr: u16,
    duplicate_acks: u32,
    remote_wnd_size: u32,
    loss_recovery: LossRecoveryState,
    srtt_us: Option<u32>,
    rttvar_us: u32,
    rto_us: u32,
}

impl Default for LedbatCongestionController {
    fn default() -> Self {
        Self::new()
    }
}

impl LedbatCongestionController {
    /// Default target queuing delay of 100 ms (100,000 microseconds) per RFC 6817 / BEP 29.
    pub const DEFAULT_TARGET_DELAY_US: u32 = 100_000;
    /// Maximum Segment Size (MSS) in bytes.
    pub const DEFAULT_MSS: u32 = 1460;
    /// Minimum congestion window (2 * MSS).
    pub const DEFAULT_MIN_CWND: u32 = 2 * 1460;
    /// Maximum allowable congestion window (1 MiB).
    pub const DEFAULT_MAX_CWND: u32 = 1_048_576;
    /// Default initial Retransmission Timeout (1,000,000 Âµs = 1 second) per RFC 6298.
    pub const DEFAULT_INITIAL_RTO_US: u32 = 1_000_000;
    /// Minimum Retransmission Timeout (500,000 Âµs = 500 ms).
    pub const MIN_RTO_US: u32 = 500_000;
    /// Maximum Retransmission Timeout (3,000,000 Âµs = 3 seconds).
    pub const MAX_RTO_US: u32 = 3_000_000;

    /// Creates a new `LedbatCongestionController` with default RFC 6817 parameters.
    pub fn new() -> Self {
        Self::with_target(Self::DEFAULT_TARGET_DELAY_US)
    }

    /// Creates a new `LedbatCongestionController` with a custom target queuing delay in microseconds.
    pub fn with_target(target_delay_us: u32) -> Self {
        Self {
            target_delay_us,
            cwnd: Self::DEFAULT_MIN_CWND,
            cwnd_float: Self::DEFAULT_MIN_CWND as f64,
            min_cwnd: Self::DEFAULT_MIN_CWND,
            max_cwnd: Self::DEFAULT_MAX_CWND,
            mss: Self::DEFAULT_MSS,
            delay_tracker: DelayTracker::default(),
            last_queuing_delay_us: 0,
            last_ack_nr: 0,
            duplicate_acks: 0,
            remote_wnd_size: Self::DEFAULT_MAX_CWND,
            loss_recovery: LossRecoveryState::Normal,
            srtt_us: None,
            rttvar_us: 250_000,
            rto_us: Self::DEFAULT_INITIAL_RTO_US,
        }
    }

    /// Updates the remote peer's advertised receive window (`wnd_size`).
    pub fn set_remote_window(&mut self, wnd_size: u32) {
        if wnd_size > 0 {
            self.remote_wnd_size = wnd_size;
        }
    }

    /// Returns the current loss recovery state.
    pub fn loss_recovery_state(&self) -> LossRecoveryState {
        self.loss_recovery
    }

    /// Returns true if currently in a fast recovery epoch.
    pub fn is_in_recovery(&self) -> bool {
        matches!(self.loss_recovery, LossRecoveryState::Recovery { .. })
    }

    /// Enters fast loss recovery for packet loss ending at `recovery_seq`.
    ///
    /// If `is_burst_loss` is true (e.g. multiple discontinuous dropped packets in a window),
    /// scales the window proportionally (`cwnd * 0.65`) instead of severe halving (`cwnd * 0.50`),
    /// preserving throughput in high-latency network conditions.
    ///
    /// Returns `true` if a new recovery epoch was initiated, or `false` if the loss
    /// was already covered by an active recovery epoch.
    pub fn enter_recovery(&mut self, recovery_seq: u16, is_burst_loss: bool) -> bool {
        if let LossRecoveryState::Recovery {
            recovery_seq: curr_seq,
            ..
        } = self.loss_recovery
        {
            if seq_acked(recovery_seq, curr_seq) {
                return false;
            }
        }

        let new_cwnd = if is_burst_loss {
            ((self.cwnd_float * 0.65).round() as u32).max(self.min_cwnd)
        } else {
            ((self.cwnd_float * 0.50).round() as u32).max(self.min_cwnd)
        };

        self.cwnd = new_cwnd;
        self.cwnd_float = new_cwnd as f64;
        self.loss_recovery = LossRecoveryState::Recovery {
            recovery_seq,
            loss_window: new_cwnd,
        };
        true
    }

    /// Exits fast loss recovery back to normal linear mode.
    pub fn exit_recovery(&mut self) {
        self.loss_recovery = LossRecoveryState::Normal;
    }

    /// Updates smoothed RTT and variance per RFC 6298 with microsecond precision.
    pub fn update_rtt(&mut self, rtt_sample_us: u32) {
        if rtt_sample_us == 0 {
            return;
        }
        match self.srtt_us {
            None => {
                self.srtt_us = Some(rtt_sample_us);
                self.rttvar_us = rtt_sample_us / 2;
                self.rto_us =
                    (rtt_sample_us + 4 * self.rttvar_us).clamp(Self::MIN_RTO_US, Self::MAX_RTO_US);
            }
            Some(srtt) => {
                let diff = (srtt as i64 - rtt_sample_us as i64).unsigned_abs() as u32;
                self.rttvar_us = (3 * self.rttvar_us + diff) / 4;
                let new_srtt = (7 * srtt + rtt_sample_us) / 8;
                self.srtt_us = Some(new_srtt);
                self.rto_us =
                    (new_srtt + 4 * self.rttvar_us).clamp(Self::MIN_RTO_US, Self::MAX_RTO_US);
            }
        }
    }

    /// Backs off RTO timer exponentially upon retransmission timeout (RFC 6298).
    pub fn on_rto_timeout(&mut self) {
        self.rto_us = self.rto_us.saturating_mul(2).min(Self::MAX_RTO_US);
        self.on_loss();
    }

    /// Returns the current Retransmission Timeout (RTO) in microseconds.
    pub fn rto_us(&self) -> u32 {
        self.rto_us
    }

    /// Returns the current Retransmission Timeout as a standard Duration.
    pub fn current_rto_duration(&self) -> std::time::Duration {
        std::time::Duration::from_micros(self.rto_us as u64)
    }

    /// Returns the smoothed RTT in microseconds, if estimated.
    pub fn srtt_us(&self) -> Option<u32> {
        self.srtt_us
    }

    /// Returns the RTT variance in microseconds.
    pub fn rttvar_us(&self) -> u32 {
        self.rttvar_us
    }

    /// Processes an incoming ACK and delay sample, updating the congestion window.
    ///
    /// Implements RFC 6817 linear window controller:
    /// `off_target = (TARGET - queuing_delay) / TARGET`
    /// `cwnd += (off_target * bytes_acked * MSS) / cwnd`
    pub fn on_ack(&mut self, bytes_acked: u32, delay_sample_us: u32, now_us: u64) -> u32 {
        if delay_sample_us > 0 {
            self.delay_tracker.add_sample(delay_sample_us, now_us);
            let base = self.delay_tracker.base_delay();
            let queuing_delay = delay_sample_us.saturating_sub(base);
            self.last_queuing_delay_us = queuing_delay;

            // RFC 6817 linear controller
            let off_target = (self.target_delay_us as f64 - queuing_delay as f64)
                / (self.target_delay_us as f64);
            // Bound off_target to [-1.0, 1.0] to prevent extreme fluctuations
            let off_target = off_target.clamp(-1.0, 1.0);

            let delta = (off_target * (bytes_acked as f64) * (self.mss as f64)) / self.cwnd_float;
            self.cwnd_float =
                (self.cwnd_float + delta).clamp(self.min_cwnd as f64, self.max_cwnd as f64);
            self.cwnd = self.cwnd_float.round() as u32;
        }

        self.cwnd
    }

    /// Multiplicative decrease upon packet loss or timeout.
    ///
    /// Halves `cwnd`, bounded from below by `MIN_CWND`.
    pub fn on_loss(&mut self) -> u32 {
        self.cwnd_float = (self.cwnd_float / 2.0).max(self.min_cwnd as f64);
        self.cwnd = self.cwnd_float.round() as u32;
        self.cwnd
    }

    /// Alias for [`Self::on_loss`].
    pub fn on_packet_loss(&mut self) -> u32 {
        self.on_loss()
    }

    /// Handles an incoming acknowledgement number, checking for duplicate ACKs.
    ///
    /// Returns `true` if Fast Retransmit was triggered (3 duplicate ACKs reached).
    pub fn handle_ack(
        &mut self,
        ack_nr: u16,
        bytes_acked: u32,
        delay_sample_us: u32,
        now_us: u64,
    ) -> bool {
        // If in recovery and cumulative ACK covers recovery_seq, exit back to normal
        if let LossRecoveryState::Recovery { recovery_seq, .. } = self.loss_recovery {
            if seq_acked(recovery_seq, ack_nr) {
                self.loss_recovery = LossRecoveryState::Normal;
            }
        }

        if bytes_acked > 0 {
            self.duplicate_acks = 0;
            self.last_ack_nr = ack_nr;
            if self.loss_recovery == LossRecoveryState::Normal {
                self.on_ack(bytes_acked, delay_sample_us, now_us);
            } else if delay_sample_us > 0 {
                self.delay_tracker.add_sample(delay_sample_us, now_us);
                let base = self.delay_tracker.base_delay();
                self.last_queuing_delay_us = delay_sample_us.saturating_sub(base);
            }
            false
        } else if ack_nr == self.last_ack_nr {
            self.duplicate_acks += 1;
            if self.duplicate_acks == 3 {
                self.on_loss();
                return true;
            }
            false
        } else {
            self.duplicate_acks = 0;
            self.last_ack_nr = ack_nr;
            if delay_sample_us > 0 {
                self.delay_tracker.add_sample(delay_sample_us, now_us);
            }
            false
        }
    }

    /// Returns the current congestion window (`cwnd`) in bytes.
    pub fn cwnd(&self) -> u32 {
        self.cwnd
    }

    /// Returns the effective transmission window in bytes: `min(cwnd, remote_wnd_size)`.
    pub fn effective_window(&self) -> u32 {
        self.cwnd.min(self.remote_wnd_size)
    }

    /// Returns whether `bytes_in_flight` is within the effective congestion window.
    pub fn can_send(&self, bytes_in_flight: u32) -> bool {
        bytes_in_flight < self.effective_window()
    }

    /// Returns available window capacity in bytes.
    pub fn available_window(&self, bytes_in_flight: u32) -> u32 {
        self.effective_window().saturating_sub(bytes_in_flight)
    }

    /// Returns the base delay estimate in microseconds.
    pub fn base_delay(&self) -> u32 {
        self.delay_tracker.base_delay()
    }

    /// Returns the latest computed queuing delay in microseconds.
    pub fn queuing_delay(&self) -> u32 {
        self.last_queuing_delay_us
    }

    /// Returns the configured target queuing delay in microseconds.
    pub fn target_delay(&self) -> u32 {
        self.target_delay_us
    }

    /// Returns a reference to the internal [`DelayTracker`].
    pub fn delay_tracker(&self) -> &DelayTracker {
        &self.delay_tracker
    }

    /// Sets a manual congestion window for testing and initialization.
    pub fn set_cwnd(&mut self, cwnd: u32) {
        self.cwnd = cwnd.clamp(self.min_cwnd, self.max_cwnd);
        self.cwnd_float = self.cwnd as f64;
    }
}

