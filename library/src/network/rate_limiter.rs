//! Lock-free / low-contention token-bucket bandwidth rate limiter.
//!
//! Enforces configurable download and upload byte-per-second caps globally
//! across all sessions and/or per individual [`crate::TorrentSession`].
//! A limit of `0` means unlimited (zero overhead fast path).

use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};
use core::time::Duration;

use crate::utils::io_traits::MonotonicClock;

/// Precision multiplier (microseconds per second) for sub-byte token accumulation.
const MICROS_PER_SEC: u64 = 1_000_000;

/// Token-bucket rate limiter supporting live runtime reconfiguration.
///
/// Uses an injectable [`MonotonicClock`] so unit tests and `#![no_std]` targets
/// can drive time deterministically without sleeping.
pub struct RateLimiter {
    /// Configured rate limit in bytes per second (`0` = unlimited).
    bytes_per_sec: AtomicU64,
    /// Available scaled tokens in units of `bytes * 1_000_000` (micro-bytes)
    /// to avoid floating-point arithmetic and remain `#![no_std]`-clean.
    micro_tokens: AtomicU64,
    /// Last refill timestamp in microseconds from `clock`.
    last_refill_us: AtomicU64,
    /// Maximum burst duration in milliseconds (default: 250 ms, min 1 block).
    burst_ms: AtomicU64,
    clock: Arc<dyn MonotonicClock>,
}

impl core::fmt::Debug for RateLimiter {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RateLimiter")
            .field("bytes_per_sec", &self.limit())
            .field("burst_ms", &self.burst_ms.load(Ordering::Relaxed))
            .finish()
    }
}

impl RateLimiter {
    /// Creates a new `RateLimiter` backed by an explicit [`MonotonicClock`].
    ///
    /// Pass `0` for `bytes_per_sec` to create an unlimited limiter.
    pub fn with_clock(bytes_per_sec: u64, clock: Arc<dyn MonotonicClock>) -> Self {
        let now = clock.now_us();
        let initial_burst = Self::burst_capacity_micro(bytes_per_sec, 250);
        Self {
            bytes_per_sec: AtomicU64::new(bytes_per_sec),
            micro_tokens: AtomicU64::new(initial_burst),
            last_refill_us: AtomicU64::new(now),
            burst_ms: AtomicU64::new(250),
            clock,
        }
    }

    /// Creates a new `RateLimiter` using the system monotonic clock.
    #[cfg(feature = "std")]
    pub fn new(bytes_per_sec: u64) -> Self {
        Self::with_clock(
            bytes_per_sec,
            Arc::new(crate::utils::io_traits::StdMonotonicClock::new()),
        )
    }

    /// Creates an unlimited `RateLimiter` (`0` bytes/sec).
    #[cfg(feature = "std")]
    pub fn unlimited() -> Self {
        Self::new(0)
    }

    /// Returns the current configured limit in bytes per second (`0` = unlimited).
    #[inline]
    pub fn limit(&self) -> u64 {
        self.bytes_per_sec.load(Ordering::Relaxed)
    }

    /// Updates the rate limit at runtime (`0` = unlimited).
    pub fn set_limit(&self, bytes_per_sec: u64) {
        self.bytes_per_sec.store(bytes_per_sec, Ordering::Relaxed);
        let cap = Self::burst_capacity_micro(bytes_per_sec, self.burst_ms.load(Ordering::Relaxed));
        let cur = self.micro_tokens.load(Ordering::Relaxed);
        if cur > cap {
            self.micro_tokens.store(cap, Ordering::Relaxed);
        }
        self.last_refill_us
            .store(self.clock.now_us(), Ordering::Relaxed);
    }

    /// Sets the burst window in milliseconds (clamped to `50..=5000` ms).
    pub fn set_burst_ms(&self, ms: u64) {
        self.burst_ms.store(ms.clamp(50, 5_000), Ordering::Relaxed);
    }

    #[inline]
    fn burst_capacity_micro(bytes_per_sec: u64, burst_ms: u64) -> u64 {
        if bytes_per_sec == 0 {
            return u64::MAX;
        }
        // Capacity in micro-bytes = bytes_per_sec * burst_ms * 1000
        // Ensure at least one 16 KiB block can always burst if limit > 0.
        let by_window = bytes_per_sec.saturating_mul(burst_ms).saturating_mul(1_000);
        let min_block = 16_384u64.saturating_mul(MICROS_PER_SEC);
        by_window.max(min_block)
    }

    /// Refills tokens based on elapsed time since `last_refill_us`.
    fn refill(&self, rate: u64) {
        let now = self.clock.now_us();
        let prev = self.last_refill_us.load(Ordering::Acquire);
        if now <= prev {
            return;
        }
        if self
            .last_refill_us
            .compare_exchange(prev, now, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            let elapsed_us = now.saturating_sub(prev);
            let added = rate.saturating_mul(elapsed_us);
            let cap = Self::burst_capacity_micro(rate, self.burst_ms.load(Ordering::Relaxed));
            let mut cur = self.micro_tokens.load(Ordering::Acquire);
            loop {
                let next = cur.saturating_add(added).min(cap);
                match self.micro_tokens.compare_exchange_weak(
                    cur,
                    next,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => break,
                    Err(actual) => cur = actual,
                }
            }
        }
    }

    /// Attempts to immediately consume `bytes` without waiting.
    ///
    /// Returns `true` if allowed (or unlimited), `false` if tokens are insufficient.
    pub fn try_consume(&self, bytes: u64) -> bool {
        let rate = self.bytes_per_sec.load(Ordering::Relaxed);
        if rate == 0 || bytes == 0 {
            return true;
        }
        self.refill(rate);
        let needed = bytes.saturating_mul(MICROS_PER_SEC);
        let mut cur = self.micro_tokens.load(Ordering::Acquire);
        loop {
            if cur < needed {
                return false;
            }
            match self.micro_tokens.compare_exchange_weak(
                cur,
                cur - needed,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    /// Consumes `bytes` if available, or returns the estimated [`Duration`] to wait
    /// before retrying.
    pub fn consume_or_wait(&self, bytes: u64) -> Duration {
        let rate = self.bytes_per_sec.load(Ordering::Relaxed);
        if rate == 0 || bytes == 0 {
            return Duration::ZERO;
        }
        self.refill(rate);
        let needed = bytes.saturating_mul(MICROS_PER_SEC);
        let mut cur = self.micro_tokens.load(Ordering::Acquire);
        let deficit_micro = loop {
            if cur < needed {
                break needed - cur;
            }
            match self.micro_tokens.compare_exchange_weak(
                cur,
                cur - needed,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Duration::ZERO,
                Err(actual) => cur = actual,
            }
        };

        // deficit_micro / rate = wait_us (rounded up, capped at 1s per step so live limit updates take effect quickly)
        let wait_us = (deficit_micro.saturating_add(rate - 1) / rate).clamp(1_000, 1_000_000);
        Duration::from_micros(wait_us)
    }

    /// Blocks the current thread until `bytes` can be consumed (or until `max_wait` elapses).
    #[cfg(feature = "std")]
    pub fn acquire_blocking(&self, bytes: u64, max_wait: Duration) {
        if self.limit() == 0 || bytes == 0 {
            return;
        }
        let start = std::time::Instant::now();
        loop {
            let wait = self.consume_or_wait(bytes);
            if wait.is_zero() {
                return;
            }
            let elapsed = start.elapsed();
            if elapsed >= max_wait {
                return;
            }
            std::thread::sleep(wait.min(max_wait - elapsed));
        }
    }

    /// Cooperatively yields/sleeps asynchronously until `bytes` can be consumed.
    #[cfg(feature = "std")]
    pub async fn acquire_async(&self, bytes: u64, max_wait: Duration) {
        if self.limit() == 0 || bytes == 0 {
            return;
        }
        let start = std::time::Instant::now();
        loop {
            let wait = self.consume_or_wait(bytes);
            if wait.is_zero() {
                return;
            }
            let elapsed = start.elapsed();
            if elapsed >= max_wait {
                return;
            }
            crate::session::worker::delay(wait.min(max_wait - elapsed)).await;
        }
    }
}

/// Evaluates both an optional global [`RateLimiter`] and a per-session [`RateLimiter`].
#[cfg(feature = "std")]
pub async fn acquire_pair_async(
    global: Option<&Arc<RateLimiter>>,
    session: &Arc<RateLimiter>,
    bytes: u64,
    max_wait: Duration,
) {
    if let Some(g) = global {
        g.acquire_async(bytes, max_wait).await;
    }
    session.acquire_async(bytes, max_wait).await;
}

/// Blocking variant of [`acquire_pair_async`] for synchronous threads (e.g. WebSeed).
#[cfg(feature = "std")]
pub fn acquire_pair_blocking(
    global: Option<&Arc<RateLimiter>>,
    session: &Arc<RateLimiter>,
    bytes: u64,
    max_wait: Duration,
) {
    if let Some(g) = global {
        g.acquire_blocking(bytes, max_wait);
    }
    session.acquire_blocking(bytes, max_wait);
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::AtomicU64;

    struct FakeClock(AtomicU64);
    impl FakeClock {
        fn new(us: u64) -> Self {
            Self(AtomicU64::new(us))
        }
        fn advance_ms(&self, ms: u64) {
            self.0.fetch_add(ms * 1_000, Ordering::SeqCst);
        }
    }
    impl MonotonicClock for FakeClock {
        fn now_us(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    #[test]
    fn test_unlimited_allows_any_size() {
        let clock = Arc::new(FakeClock::new(0));
        let rl = RateLimiter::with_clock(0, clock);
        assert!(rl.try_consume(10_000_000));
        assert_eq!(rl.consume_or_wait(10_000_000), Duration::ZERO);
    }

    #[test]
    fn test_token_bucket_refills_over_time() {
        let clock = Arc::new(FakeClock::new(0));
        // 100 KiB/s -> burst capacity is 25 KiB (250 ms)
        let rl = RateLimiter::with_clock(102_400, clock.clone());
        assert!(rl.try_consume(16_384));
        // Remaining ~9 KiB, so another 16 KiB must wait
        assert!(!rl.try_consume(16_384));
        let wait = rl.consume_or_wait(16_384);
        assert!(wait > Duration::ZERO);

        // Advance 200 ms -> +20 KiB refilled -> now succeeds
        clock.advance_ms(200);
        assert!(rl.try_consume(16_384));
    }

    #[test]
    fn test_live_limit_update() {
        let clock = Arc::new(FakeClock::new(0));
        let rl = RateLimiter::with_clock(16_384, clock.clone());
        assert!(rl.try_consume(16_384));
        assert!(!rl.try_consume(16_384));

        // Switch to unlimited at runtime
        rl.set_limit(0);
        assert!(rl.try_consume(1_000_000));
    }
}
