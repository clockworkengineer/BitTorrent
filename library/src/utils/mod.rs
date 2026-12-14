//! Shared protocol utilities: Bencode parsing/tokenizing, error types, I/O traits,
//! cancellation tokens, `const SpinLock`, logging, and cryptographic/network helpers.

pub mod average;
pub mod bencode;
pub mod bencode_tokenizer;
pub mod error;
pub mod io_traits;
#[cfg(feature = "std")]
pub mod manual_reset_event;
pub mod util;

#[cfg(feature = "std")]
pub use util::{LockExt, RwLockExt};
