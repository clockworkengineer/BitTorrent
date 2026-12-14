//! Hardware- and OS-agnostic I/O, socket, HTTP, clock, and entropy traits for
//! `#![no_std]` portability and deterministic offline testing.

use crate::error::BitTorrentError;

/// A hardware-agnostic asynchronous socket trait.
#[allow(async_fn_in_trait)]
pub trait AsyncSocket: Send + Sync {
    /// Reads up to `buf.len()` bytes asynchronously from the socket.
    async fn read(&self, buf: &mut [u8]) -> Result<usize, BitTorrentError>;

    /// Writes raw bytes asynchronously to the socket.
    async fn write(&self, buf: &[u8]) -> Result<usize, BitTorrentError>;

    /// Shuts down the socket connection.
    fn close(&self);
}

/// Interface Segregation Principle: Read-only block storage view.
pub trait BlockReader: Send + Sync {
    /// Reads up to `buffer.len()` bytes from the specified absolute byte offset.
    fn read_block(&self, offset: u64, buffer: &mut [u8]) -> Result<usize, BitTorrentError>;
}

/// Interface Segregation Principle: Write-only block storage view.
pub trait BlockWriter: Send + Sync {
    /// Writes a data block at the specified absolute byte offset.
    fn write_block(&self, offset: u64, data: &[u8]) -> Result<(), BitTorrentError>;

    /// Flushes any pending dirty or buffered data to underlying storage.
    fn flush(&self) -> Result<(), BitTorrentError> {
        Ok(())
    }

    /// Discards cached uncommitted data for the specified range without flushing (default: no-op).
    fn discard_range(&self, _offset: u64, _length: u64) {}
}

/// A hardware-agnostic block storage trait combining reading and writing views.
pub trait BlockStorage: BlockReader + BlockWriter {}

impl<T: BlockReader + BlockWriter + ?Sized> BlockStorage for T {}

/// Hardware-agnostic cooperative cancellation token for structured shutdown of background workers.
#[derive(Debug, Clone)]
pub struct CancellationToken {
    cancelled: alloc::sync::Arc<core::sync::atomic::AtomicBool>,
}

impl Default for CancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancellationToken {
    /// Creates a new active (non-cancelled) `CancellationToken`.
    pub fn new() -> Self {
        Self {
            cancelled: alloc::sync::Arc::new(core::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// Signals cancellation to all clones of this token.
    pub fn cancel(&self) {
        self.cancelled
            .store(true, core::sync::atomic::Ordering::Release);
    }

    /// Returns `true` if cancellation has been requested.
    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(core::sync::atomic::Ordering::Acquire)
    }
}

/// Hardware-agnostic monotonic microsecond clock for `#![no_std]` / embedded systems
/// (e.g. ARM DWT cycle counter, RTOS tick timer, or Embassy `Instant`).
pub trait MonotonicClock: Send + Sync {
    /// Returns monotonic elapsed time in microseconds.
    fn now_us(&self) -> u64;
}

/// Deterministic atomic mock clock for `#![no_std]` and clockless unit testing.
#[derive(Debug, Default)]
pub struct MockMonotonicClock {
    now: core::sync::atomic::AtomicU64,
}

impl MockMonotonicClock {
    /// Creates a new `MockMonotonicClock` initialized to `initial_us`.
    pub const fn new(initial_us: u64) -> Self {
        Self {
            now: core::sync::atomic::AtomicU64::new(initial_us),
        }
    }

    /// Advances the clock by `delta_us` microseconds.
    pub fn advance_us(&self, delta_us: u64) {
        self.now
            .fetch_add(delta_us, core::sync::atomic::Ordering::Relaxed);
    }

    /// Sets the clock directly to `value_us` microseconds.
    pub fn set_us(&self, value_us: u64) {
        self.now
            .store(value_us, core::sync::atomic::Ordering::Relaxed);
    }
}

impl MonotonicClock for MockMonotonicClock {
    fn now_us(&self) -> u64 {
        self.now.load(core::sync::atomic::Ordering::Relaxed)
    }
}

/// Standard library monotonic clock backed by `std::time::Instant`.
#[cfg(feature = "std")]
#[derive(Debug)]
pub struct StdMonotonicClock {
    origin: std::time::Instant,
}

#[cfg(feature = "std")]
impl Default for StdMonotonicClock {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "std")]
impl StdMonotonicClock {
    /// Creates a new `StdMonotonicClock` anchored at the current instant.
    pub fn new() -> Self {
        Self {
            origin: std::time::Instant::now(),
        }
    }
}

#[cfg(feature = "std")]
impl MonotonicClock for StdMonotonicClock {
    fn now_us(&self) -> u64 {
        self.origin.elapsed().as_micros() as u64
    }
}

/// Hardware-agnostic cryptographic entropy source for `#![no_std]` / embedded TRNG peripherals.
pub trait EntropySource: Send + Sync {
    /// Fills `dest` with cryptographically secure random bytes.
    fn fill_bytes(&self, dest: &mut [u8]);
}

/// Standard library cryptographic entropy source backed by `rand::rngs::OsRng`.
#[cfg(feature = "std")]
#[derive(Debug, Default, Clone, Copy)]
pub struct StdEntropySource;

#[cfg(feature = "std")]
impl EntropySource for StdEntropySource {
    fn fill_bytes(&self, dest: &mut [u8]) {
        use rand::RngCore;
        rand::rngs::OsRng.fill_bytes(dest);
    }
}

/// A lightweight spinlock implementation for no_std environments.
#[derive(Debug)]
pub struct SpinLock<T> {
    lock: core::sync::atomic::AtomicBool,
    data: core::cell::UnsafeCell<T>,
}

#[allow(unsafe_code)]
unsafe impl<T: Send> Send for SpinLock<T> {}
#[allow(unsafe_code)]
unsafe impl<T: Send> Sync for SpinLock<T> {}

impl<T> SpinLock<T> {
    /// Creates a new `SpinLock` in a `const` context (suitable for `static` embedded globals).
    pub const fn new(data: T) -> Self {
        Self {
            lock: core::sync::atomic::AtomicBool::new(false),
            data: core::cell::UnsafeCell::new(data),
        }
    }

    /// Attempts to acquire the spinlock without blocking (ISR- and cooperative-executor-safe).
    pub fn try_lock(&self) -> Option<SpinLockGuard<'_, T>> {
        if self
            .lock
            .compare_exchange(
                false,
                true,
                core::sync::atomic::Ordering::Acquire,
                core::sync::atomic::Ordering::Relaxed,
            )
            .is_ok()
        {
            Some(SpinLockGuard { parent: self })
        } else {
            None
        }
    }

    pub fn lock(&self) -> SpinLockGuard<'_, T> {
        while self
            .lock
            .compare_exchange_weak(
                false,
                true,
                core::sync::atomic::Ordering::Acquire,
                core::sync::atomic::Ordering::Relaxed,
            )
            .is_err()
        {
            core::hint::spin_loop();
        }
        SpinLockGuard { parent: self }
    }
}

pub struct SpinLockGuard<'a, T> {
    parent: &'a SpinLock<T>,
}

impl<'a, T> core::ops::Deref for SpinLockGuard<'a, T> {
    type Target = T;
    #[allow(unsafe_code)]
    fn deref(&self) -> &Self::Target {
        unsafe { &*self.parent.data.get() }
    }
}

impl<'a, T> core::ops::DerefMut for SpinLockGuard<'a, T> {
    #[allow(unsafe_code)]
    fn deref_mut(&mut self) -> &mut Self::Target {
        unsafe { &mut *self.parent.data.get() }
    }
}

impl<'a, T> Drop for SpinLockGuard<'a, T> {
    fn drop(&mut self) {
        self.parent
            .lock
            .store(false, core::sync::atomic::Ordering::Release);
    }
}

/// A channel sender for the mock socket.
#[derive(Clone, Debug)]
pub struct MockSender {
    queue: alloc::sync::Arc<SpinLock<alloc::collections::VecDeque<alloc::vec::Vec<u8>>>>,
    closed: alloc::sync::Arc<core::sync::atomic::AtomicBool>,
}

impl MockSender {
    /// Sends a packet to the mock socket.
    pub fn send(&self, data: alloc::vec::Vec<u8>) -> Result<(), BitTorrentError> {
        if self.closed.load(core::sync::atomic::Ordering::Relaxed) {
            return Err(BitTorrentError::Parse("Mock socket closed".into()));
        }
        self.queue.lock().push_back(data);
        Ok(())
    }
}

/// A channel receiver for the mock socket.
#[derive(Debug)]
pub struct MockReceiver {
    queue: alloc::sync::Arc<SpinLock<alloc::collections::VecDeque<alloc::vec::Vec<u8>>>>,
    closed: alloc::sync::Arc<core::sync::atomic::AtomicBool>,
}

impl MockReceiver {
    /// Receives a packet from the mock socket, spinning until data is available or the socket closes.
    /// Returns `Err` after a fixed number of empty spin iterations to prevent infinite loops in tests.
    pub fn recv(&self) -> Result<alloc::vec::Vec<u8>, BitTorrentError> {
        const MAX_SPIN_ITERS: usize = 100_000;
        let mut spins = 0usize;
        loop {
            if let Some(data) = self.queue.lock().pop_front() {
                return Ok(data);
            }
            if self.closed.load(core::sync::atomic::Ordering::Relaxed) {
                return Err(BitTorrentError::Protocol("Mock socket closed".into()));
            }
            spins += 1;
            if spins >= MAX_SPIN_ITERS {
                return Err(BitTorrentError::Protocol(
                    "MockReceiver::recv timed out (no data)".into(),
                ));
            }
            core::hint::spin_loop();
        }
    }
}

/// A mock socket implementation for testing without real network I/O.
#[derive(Debug)]
pub struct MockSocket {
    pub rx: alloc::sync::Arc<SpinLock<alloc::collections::VecDeque<alloc::vec::Vec<u8>>>>,
    pub tx: alloc::sync::Arc<SpinLock<alloc::collections::VecDeque<alloc::vec::Vec<u8>>>>,
    pub read_buf: SpinLock<alloc::vec::Vec<u8>>,
    pub closed: alloc::sync::Arc<core::sync::atomic::AtomicBool>,
}

impl MockSocket {
    /// Creates a mock socket and returns it along with channels to write to its input
    /// and read from its output externally.
    pub fn new() -> (Self, MockSender, MockReceiver) {
        let rx_queue = alloc::sync::Arc::new(SpinLock::new(alloc::collections::VecDeque::new()));
        let tx_queue = alloc::sync::Arc::new(SpinLock::new(alloc::collections::VecDeque::new()));
        let closed = alloc::sync::Arc::new(core::sync::atomic::AtomicBool::new(false));

        let socket = MockSocket {
            rx: rx_queue.clone(),
            tx: tx_queue.clone(),
            read_buf: SpinLock::new(alloc::vec::Vec::new()),
            closed: closed.clone(),
        };

        let sender = MockSender {
            queue: rx_queue,
            closed: closed.clone(),
        };

        let receiver = MockReceiver {
            queue: tx_queue,
            closed,
        };

        (socket, sender, receiver)
    }

    /// Creates a pair of interconnected mock sockets where writes to one socket are immediately
    /// readable from the other, enabling high-speed in-memory peer loopback without OS sockets.
    pub fn pair() -> (Self, Self) {
        let q1 = alloc::sync::Arc::new(SpinLock::new(alloc::collections::VecDeque::new()));
        let q2 = alloc::sync::Arc::new(SpinLock::new(alloc::collections::VecDeque::new()));
        let c1 = alloc::sync::Arc::new(core::sync::atomic::AtomicBool::new(false));
        let c2 = alloc::sync::Arc::new(core::sync::atomic::AtomicBool::new(false));

        let socket_a = MockSocket {
            rx: q1.clone(),
            tx: q2.clone(),
            read_buf: SpinLock::new(alloc::vec::Vec::new()),
            closed: c1,
        };

        let socket_b = MockSocket {
            rx: q2,
            tx: q1,
            read_buf: SpinLock::new(alloc::vec::Vec::new()),
            closed: c2,
        };

        (socket_a, socket_b)
    }
}

impl AsyncSocket for MockSocket {
    async fn read(&self, buf: &mut [u8]) -> Result<usize, BitTorrentError> {
        if self.closed.load(core::sync::atomic::Ordering::Relaxed) {
            return Ok(0);
        }
        let mut read_guard = self.read_buf.lock();
        if read_guard.is_empty() {
            let mut rx_guard = self.rx.lock();
            if let Some(data) = rx_guard.pop_front() {
                read_guard.extend_from_slice(&data);
            } else if self.closed.load(core::sync::atomic::Ordering::Relaxed) {
                return Ok(0);
            }
        }
        let to_read = buf.len().min(read_guard.len());
        if to_read > 0 {
            buf[..to_read].copy_from_slice(&read_guard[..to_read]);
            read_guard.drain(..to_read);
        }
        Ok(to_read)
    }

    async fn write(&self, buf: &[u8]) -> Result<usize, BitTorrentError> {
        if self.closed.load(core::sync::atomic::Ordering::Relaxed) {
            return Err(BitTorrentError::Parse("Socket closed".into()));
        }
        self.tx.lock().push_back(buf.to_vec());
        Ok(buf.len())
    }

    fn close(&self) {
        self.closed
            .store(true, core::sync::atomic::Ordering::Relaxed);
    }
}

/// An in-memory block storage implementation.
#[derive(Debug)]
pub struct MemStorage {
    data: SpinLock<alloc::vec::Vec<u8>>,
}

impl MemStorage {
    /// Creates a new in-memory storage of the given size.
    pub fn new(size: usize) -> Self {
        MemStorage {
            data: SpinLock::new(alloc::vec![0u8; size]),
        }
    }

    /// Returns the capacity of the memory storage in bytes.
    pub fn len(&self) -> usize {
        self.data.lock().len()
    }

    /// Returns true if the storage buffer has 0 capacity.
    pub fn is_empty(&self) -> bool {
        self.data.lock().is_empty()
    }
}

impl BlockReader for MemStorage {
    fn read_block(&self, offset: u64, buffer: &mut [u8]) -> Result<usize, BitTorrentError> {
        if buffer.is_empty() {
            return Ok(0);
        }

        let guard = self.data.lock();
        let capacity = guard.len() as u64;

        let end = match offset.checked_add(buffer.len() as u64) {
            Some(e) => e,
            None => {
                #[cfg(feature = "std")]
                return Err(BitTorrentError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "read offset + length exceeds storage capacity (overflow)",
                )));
                #[cfg(not(feature = "std"))]
                return Err(BitTorrentError::Protocol(
                    "read offset + length exceeds storage capacity (overflow)".into(),
                ));
            }
        };

        if end > capacity || offset > capacity {
            #[cfg(feature = "std")]
            return Err(BitTorrentError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "read offset + length exceeds storage capacity",
            )));
            #[cfg(not(feature = "std"))]
            return Err(BitTorrentError::Protocol(
                "read offset + length exceeds storage capacity".into(),
            ));
        }

        let start = offset as usize;
        let end_idx = end as usize;
        buffer.copy_from_slice(&guard[start..end_idx]);
        Ok(buffer.len())
    }
}

impl BlockWriter for MemStorage {
    fn write_block(&self, offset: u64, data: &[u8]) -> Result<(), BitTorrentError> {
        if data.is_empty() {
            return Ok(());
        }

        let mut guard = self.data.lock();
        let capacity = guard.len() as u64;

        let end = match offset.checked_add(data.len() as u64) {
            Some(e) => e,
            None => {
                #[cfg(feature = "std")]
                return Err(BitTorrentError::Io(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "write offset + length exceeds storage capacity (overflow)",
                )));
                #[cfg(not(feature = "std"))]
                return Err(BitTorrentError::Protocol(
                    "write offset + length exceeds storage capacity (overflow)".into(),
                ));
            }
        };

        if end > capacity || offset > capacity {
            #[cfg(feature = "std")]
            return Err(BitTorrentError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "write offset + length exceeds storage capacity",
            )));
            #[cfg(not(feature = "std"))]
            return Err(BitTorrentError::Protocol(
                "write offset + length exceeds storage capacity".into(),
            ));
        }

        let start = offset as usize;
        let end_idx = end as usize;
        guard[start..end_idx].copy_from_slice(data);
        Ok(())
    }

    fn flush(&self) -> Result<(), BitTorrentError> {
        Ok(())
    }

    fn discard_range(&self, _offset: u64, _length: u64) {}
}

/// A null/placeholder block storage implementation for uninitialized or bootstrap sessions (LSP).
///
/// Implements `BlockStorage` contract safely without allocating memory or throwing panics:
/// - Zero-length reads/writes succeed (no-op).
/// - Non-zero reads return error indicating bootstrap uninitialized state.
/// - Non-zero writes return error indicating bootstrap uninitialized state.
/// - Flush and discard operations are idempotent no-ops.
#[derive(Debug, Clone, Copy, Default)]
pub struct NullBlockStorage;

impl BlockReader for NullBlockStorage {
    fn read_block(&self, _offset: u64, buffer: &mut [u8]) -> Result<usize, BitTorrentError> {
        if buffer.is_empty() {
            return Ok(0);
        }
        #[cfg(feature = "std")]
        return Err(BitTorrentError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "Storage uninitialized in bootstrap state",
        )));
        #[cfg(not(feature = "std"))]
        return Err(BitTorrentError::Protocol(
            "Storage uninitialized in bootstrap state".into(),
        ));
    }
}

impl BlockWriter for NullBlockStorage {
    fn write_block(&self, _offset: u64, data: &[u8]) -> Result<(), BitTorrentError> {
        if data.is_empty() {
            return Ok(());
        }
        #[cfg(feature = "std")]
        return Err(BitTorrentError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Storage uninitialized in bootstrap state",
        )));
        #[cfg(not(feature = "std"))]
        return Err(BitTorrentError::Protocol(
            "Storage uninitialized in bootstrap state".into(),
        ));
    }

    fn flush(&self) -> Result<(), BitTorrentError> {
        Ok(())
    }

    fn discard_range(&self, _offset: u64, _length: u64) {}
}

#[derive(Debug)]
#[allow(clippy::large_enum_variant)]
pub enum Socket {
    #[cfg(feature = "std")]
    Tcp(crate::network::peer_network::TcpSocket),
    #[cfg(all(feature = "std", feature = "utp"))]
    Utp(crate::network::utp::UtpSocketAdapter),
    #[cfg(all(feature = "std", feature = "mse"))]
    Encrypted(crate::network::peer_network::EncryptedSocket),
    #[cfg(all(feature = "std", feature = "webrtc"))]
    WebRtc(crate::network::webrtc::WebRtcSocketAdapter),
    Mock(MockSocket),
}

impl AsyncSocket for Socket {
    async fn read(&self, buf: &mut [u8]) -> Result<usize, BitTorrentError> {
        match self {
            #[cfg(feature = "std")]
            Socket::Tcp(s) => s.read(buf).await,
            #[cfg(all(feature = "std", feature = "utp"))]
            Socket::Utp(s) => s.read(buf).await,
            #[cfg(all(feature = "std", feature = "mse"))]
            Socket::Encrypted(s) => s.read(buf).await,
            #[cfg(all(feature = "std", feature = "webrtc"))]
            Socket::WebRtc(s) => s.read(buf).await,
            Socket::Mock(s) => s.read(buf).await,
        }
    }

    async fn write(&self, buf: &[u8]) -> Result<usize, BitTorrentError> {
        match self {
            #[cfg(feature = "std")]
            Socket::Tcp(s) => s.write(buf).await,
            #[cfg(all(feature = "std", feature = "utp"))]
            Socket::Utp(s) => s.write(buf).await,
            #[cfg(all(feature = "std", feature = "mse"))]
            Socket::Encrypted(s) => s.write(buf).await,
            #[cfg(all(feature = "std", feature = "webrtc"))]
            Socket::WebRtc(s) => s.write(buf).await,
            Socket::Mock(s) => s.write(buf).await,
        }
    }

    fn close(&self) {
        match self {
            #[cfg(feature = "std")]
            Socket::Tcp(s) => s.close(),
            #[cfg(all(feature = "std", feature = "utp"))]
            Socket::Utp(s) => s.close(),
            #[cfg(all(feature = "std", feature = "mse"))]
            Socket::Encrypted(s) => s.close(),
            #[cfg(all(feature = "std", feature = "webrtc"))]
            Socket::WebRtc(s) => s.close(),
            Socket::Mock(s) => s.close(),
        }
    }
}

/// A hardware-agnostic socket factory trait.
#[cfg(feature = "std")]
pub trait SocketFactory: Send + Sync + std::fmt::Debug {
    /// Establishes a socket connection to target IP and port.
    fn connect(&self, ip: &str, port: u16) -> Result<alloc::sync::Arc<Socket>, BitTorrentError>;
}

/// A hardware-agnostic HTTP client trait (DIP).
#[cfg(all(feature = "std", feature = "http-tracker"))]
pub trait HttpClient: Send + Sync + std::fmt::Debug {
    /// Performs an HTTP GET request to the target URL, returning the response body bytes.
    fn get(&self, url: &str) -> Result<alloc::vec::Vec<u8>, BitTorrentError>;

    /// Performs an HTTP byte-range GET request (`Range: bytes=start-end_inclusive`),
    /// capping the response body at `max_bytes` to prevent OOM DoS.
    fn get_range(
        &self,
        url: &str,
        start: u64,
        end_inclusive: u64,
        _timeout: std::time::Duration,
        max_bytes: usize,
    ) -> Result<alloc::vec::Vec<u8>, BitTorrentError> {
        let full = self.get(url)?;
        let s = start as usize;
        let e = (end_inclusive as usize).saturating_add(1).min(full.len());
        if s >= full.len() || e < s {
            return Err(BitTorrentError::Parse("HTTP range out of bounds".into()));
        }
        let slice = &full[s..e];
        if slice.len() > max_bytes {
            return Err(BitTorrentError::MessageTooLarge(slice.len()));
        }
        Ok(slice.to_vec())
    }
}

/// Default HTTP client implementation using `ureq` with HTTP redirects disabled (`redirects(0)`)
/// to prevent SSRF via 30x redirects to internal/loopback/metadata endpoints (CWE-918).
#[cfg(all(feature = "std", feature = "http-tracker"))]
#[derive(Debug)]
pub struct UreqHttpClient;

#[cfg(all(feature = "std", feature = "http-tracker"))]
fn ureq_execute_get(
    agent: &ureq::Agent,
    url: &str,
    timeout: std::time::Duration,
    range: Option<(u64, u64)>,
    max_bytes: usize,
) -> Result<alloc::vec::Vec<u8>, BitTorrentError> {
    if url.contains('\r') || url.contains('\n') || url.contains('\0') {
        return Err(BitTorrentError::Parse(
            "HTTP URL contains disallowed control characters".into(),
        ));
    }
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err(BitTorrentError::Parse(alloc::format!(
            "HTTP URL must use http:// or https:// scheme: {}",
            url
        )));
    }
    let mut req = agent
        .get(url)
        .timeout(timeout.max(std::time::Duration::from_secs(1)));
    if let Some((start, end_inclusive)) = range {
        req = req.set(
            "Range",
            &alloc::format!("bytes={}-{}", start, end_inclusive),
        );
    }
    let response = req
        .call()
        .map_err(|err| BitTorrentError::Parse(err.to_string()))?;
    let status = response.status();
    if (300..400).contains(&status) {
        return Err(BitTorrentError::Parse(alloc::format!(
            "HTTP redirect ({}) blocked by SSRF redirect policy",
            status
        )));
    }
    let mut body = alloc::vec::Vec::new();
    use std::io::Read;
    response
        .into_reader()
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut body)
        .map_err(|err| BitTorrentError::Parse(err.to_string()))?;
    if body.len() > max_bytes {
        return Err(BitTorrentError::MessageTooLarge(body.len()));
    }
    Ok(body)
}

#[cfg(all(feature = "std", feature = "http-tracker"))]
impl HttpClient for UreqHttpClient {
    fn get(&self, url: &str) -> Result<alloc::vec::Vec<u8>, BitTorrentError> {
        const MAX_HTTP_TRACKER_RESPONSE_BYTES: usize = 2 * 1024 * 1024; // 2 MiB
        let agent = ureq::AgentBuilder::new().redirects(0).build();
        ureq_execute_get(
            &agent,
            url,
            std::time::Duration::from_secs(5),
            None,
            MAX_HTTP_TRACKER_RESPONSE_BYTES,
        )
    }

    fn get_range(
        &self,
        url: &str,
        start: u64,
        end_inclusive: u64,
        timeout: std::time::Duration,
        max_bytes: usize,
    ) -> Result<alloc::vec::Vec<u8>, BitTorrentError> {
        let agent = ureq::AgentBuilder::new().redirects(0).build();
        ureq_execute_get(
            &agent,
            url,
            timeout,
            Some((start, end_inclusive)),
            max_bytes,
        )
    }
}

/// Custom `ureq::Resolver` that rejects any DNS-resolved private, loopback, link-local,
/// or cloud-metadata IP address at connect time (defending against DNS-rebinding / TOCTOU SSRF).
#[cfg(all(feature = "std", feature = "http-tracker"))]
struct PublicOnlyResolver;

#[cfg(all(feature = "std", feature = "http-tracker"))]
impl ureq::Resolver for PublicOnlyResolver {
    fn resolve(&self, netloc: &str) -> std::io::Result<alloc::vec::Vec<std::net::SocketAddr>> {
        use std::net::ToSocketAddrs;
        let addrs: alloc::vec::Vec<std::net::SocketAddr> = netloc.to_socket_addrs()?.collect();
        let public_addrs: alloc::vec::Vec<std::net::SocketAddr> = addrs
            .into_iter()
            .filter(|a| !crate::utils::util::is_private_or_loopback_ip(a.ip()))
            .collect();
        if public_addrs.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "SSRF guard: all resolved IP addresses are private, loopback, or link-local",
            ));
        }
        Ok(public_addrs)
    }
}

/// SSRF-hardened `HttpClient` that disables HTTP 30x redirects AND validates every
/// DNS-resolved `SocketAddr` against [`crate::utils::util::is_private_or_loopback_ip`]
/// at connect time to prevent DNS-rebinding / TOCTOU SSRF.
#[cfg(all(feature = "std", feature = "http-tracker"))]
#[derive(Debug)]
pub struct PublicOnlyHttpClient;

#[cfg(all(feature = "std", feature = "http-tracker"))]
impl HttpClient for PublicOnlyHttpClient {
    fn get(&self, url: &str) -> Result<alloc::vec::Vec<u8>, BitTorrentError> {
        const MAX_HTTP_TRACKER_RESPONSE_BYTES: usize = 2 * 1024 * 1024; // 2 MiB
        crate::utils::util::validate_public_http_url(url)?;
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .resolver(PublicOnlyResolver)
            .build();
        ureq_execute_get(
            &agent,
            url,
            std::time::Duration::from_secs(5),
            None,
            MAX_HTTP_TRACKER_RESPONSE_BYTES,
        )
    }

    fn get_range(
        &self,
        url: &str,
        start: u64,
        end_inclusive: u64,
        timeout: std::time::Duration,
        max_bytes: usize,
    ) -> Result<alloc::vec::Vec<u8>, BitTorrentError> {
        crate::utils::util::validate_public_http_url(url)?;
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .resolver(PublicOnlyResolver)
            .build();
        ureq_execute_get(
            &agent,
            url,
            timeout,
            Some((start, end_inclusive)),
            max_bytes,
        )
    }
}
