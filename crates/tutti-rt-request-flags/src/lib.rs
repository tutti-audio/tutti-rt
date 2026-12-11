//! [`AtomicRequestFlags`]: what a callee raises on any thread, a control thread takes.
//!
//! A plugin calls its host from whatever thread it likes (`request_restart`,
//! `latency.changed`, `restartComponent`). The host's callback must do nothing
//! but record that, so each kind of call is one flag of one atomic set: raising
//! is a single `fetch_or`, wait-free, and never allocates or locks. The control
//! thread takes the whole set at its idle pass.
//!
//! # The protocol
//!
//! - **Raise:** `fetch_or(flag, Release)`. Raising a flag already set changes
//!   nothing: a request is a level, not a count.
//! - **Take:** an `Acquire` load, and only when it reads a non-empty set a
//!   `swap(0, Acquire)`, so the common case (no request) is one load and no
//!   read-modify-write. Every flag raised before the swap in the set's
//!   modification order is returned by this take or an earlier one; a raise
//!   after it, or after a load that read zero, stays for the next. No flag is
//!   lost and none is returned twice, because the swap and the `fetch_or` are
//!   both read-modify-writes on one location.
//!
//! The `Release`/`Acquire` pair orders what the raiser wrote before raising
//! (the plugin's new state) before what the taker reads after taking. There is
//! no store-then-load pair on either side, so no `SeqCst` fence is involved.
//!
//! The loom model in `tests/request_flags_loom.rs` runs this code.
//!
//! # Example
//!
//! ```
//! use std::sync::Arc;
//! use std::thread;
//!
//! use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlag};
//!
//! const RESTART: RequestFlag = RequestFlag::of(0);
//! const LATENCY_CHANGED: RequestFlag = RequestFlag::of(1);
//!
//! let flags = Arc::new(AtomicRequestFlags::new());
//!
//! // A plugin calls back from whatever thread it likes: raising is one wait-free write.
//! let callback = {
//!     let flags = Arc::clone(&flags);
//!     thread::spawn(move || {
//!         flags.raise(RESTART);
//!         flags.raise(LATENCY_CHANGED);
//!     })
//! };
//!
//! // The control thread takes the whole set at its idle pass.
//! let (mut restart, mut latency) = (false, false);
//! while !(restart && latency) {
//!     let taken = flags.take();
//!     restart |= taken.contains(RESTART);
//!     latency |= taken.contains(LATENCY_CHANGED);
//!     thread::yield_now();
//! }
//! callback.join().unwrap();
//! assert!(flags.take().is_empty(), "each request is returned once");
//! ```

#![forbid(unsafe_code)]

mod sync;

use core::fmt;

use sync::{AtomicU32, Ordering};

/// Flags in an [`AtomicRequestFlags`].
const REQUEST_FLAGS: u8 = 32;

/// One kind of request: a position in an [`AtomicRequestFlags`], `0..32`.
#[derive(Eq, Hash, Clone, Copy, Debug, PartialEq)]
pub struct RequestFlag(u8);

impl RequestFlag {
    /// The flag, or `None` unless the raw is a request flag below 32. Never clamps.
    #[inline]
    #[must_use]
    pub const fn new(raw: u8) -> Option<Self> {
        if raw < REQUEST_FLAGS {
            Some(Self(raw))
        } else {
            None
        }
    }

    /// The flag for a literal or a constant. For a value that arrives from
    /// outside, use [`new`](Self::new).
    ///
    /// # Panics
    ///
    /// When the raw is refused by [`new`](Self::new); in a `const` that is a
    /// compile error.
    #[inline]
    #[must_use]
    #[track_caller]
    pub const fn of(raw: u8) -> Self {
        match Self::new(raw) {
            Some(flag) => flag,
            None => panic!("not a request flag below 32"),
        }
    }

    /// The raw position.
    #[inline]
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }

    const fn mask(self) -> u32 {
        1 << self.0
    }
}

/// A raw value that is not a request flag below 32.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestFlagOutOfRange(pub u8);

impl fmt::Display for RequestFlagOutOfRange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?} is not a request flag below 32", self.0)
    }
}

impl core::error::Error for RequestFlagOutOfRange {}

impl TryFrom<u8> for RequestFlag {
    type Error = RequestFlagOutOfRange;

    #[inline]
    fn try_from(raw: u8) -> Result<Self, RequestFlagOutOfRange> {
        Self::new(raw).ok_or(RequestFlagOutOfRange(raw))
    }
}

impl From<RequestFlag> for u8 {
    #[inline]
    fn from(flag: RequestFlag) -> u8 {
        flag.0
    }
}

/// The flags one [`AtomicRequestFlags::take`] returned.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RequestFlags(u32);

impl RequestFlags {
    /// No request.
    pub const NONE: Self = Self(0);

    /// Whether `flag` is set.
    #[must_use]
    pub const fn contains(self, flag: RequestFlag) -> bool {
        self.0 & flag.mask() != 0
    }

    /// Whether no flag is set.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Up to 32 kinds of request, raised on any thread and taken on one.
///
/// ```
/// use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlag};
///
/// const RESTART: RequestFlag = RequestFlag::of(0);
/// let flags = AtomicRequestFlags::new();
/// flags.raise(RESTART);
/// flags.raise(RESTART);
/// assert!(flags.take().contains(RESTART));
/// assert!(flags.take().is_empty(), "taken once");
/// ```
#[derive(Debug, Default)]
pub struct AtomicRequestFlags(AtomicU32);

impl AtomicRequestFlags {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// Records `flag`. Any thread; wait-free; never allocates or locks.
    pub fn raise(&self, flag: RequestFlag) {
        self.0.fetch_or(flag.mask(), Ordering::Release);
    }

    /// Returns every flag raised since the last take, and clears them.
    ///
    /// The one consuming thread's call: two takers would split the flags
    /// between them. The swap needs no `Release`: a take publishes nothing.
    #[must_use = "the flags are cleared; dropping them drops the requests"]
    pub fn take(&self) -> RequestFlags {
        if self.0.load(Ordering::Acquire) == 0 {
            return RequestFlags::NONE;
        }
        RequestFlags(self.0.swap(0, Ordering::Acquire))
    }
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
