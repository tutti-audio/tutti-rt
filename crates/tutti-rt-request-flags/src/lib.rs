//! A set of up to 32 flags that any thread raises and one thread takes.
//!
//! Use it when a callback from code you do not control (a plugin, an OS driver)
//! arrives on an arbitrary thread and must only record that something happened,
//! such as "the plugin asked to restart"; another thread then acts on it. Each
//! kind of request is one [`RequestFlag`] of one [`AtomicRequestFlags`]. Raising
//! is wait-free and never allocates or locks, so it is safe on the audio thread
//! (the thread a sound driver calls to fill each buffer, which must not
//! allocate, lock or wait). Poll [`take`](AtomicRequestFlags::take) from a
//! thread that is allowed to act on the requests, for example once per iteration
//! of your UI loop. A request is a level, not a count: raising a flag twice
//! before a take is one request.
//!
//! # Examples
//!
//! ```
//! use std::sync::Arc;
//! use std::thread;
//!
//! use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlag};
//!
//! const RESTART: RequestFlag = RequestFlag::new(0).unwrap();
//! const LATENCY_CHANGED: RequestFlag = RequestFlag::new(1).unwrap();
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
//! // The control thread takes the whole set, here in a polling loop.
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

use sync::{AtomicU32, Ordering};

/// Flags in an [`AtomicRequestFlags`].
const REQUEST_FLAGS: u8 = 32;

/// One kind of request: a position in an [`AtomicRequestFlags`], `0..32`.
#[derive(Eq, Hash, Clone, Copy, Debug, PartialEq)]
pub struct RequestFlag(u8);

impl RequestFlag {
    /// Returns the flag, or `None` unless the raw is a request flag below 32. Never clamps.
    /// `const`, so a constant is `RequestFlag::new(0).unwrap()`, a compile error
    /// when the raw is out of range.
    #[inline]
    #[must_use]
    pub const fn new(raw: u8) -> Option<Self> {
        if raw < REQUEST_FLAGS {
            Some(Self(raw))
        } else {
            None
        }
    }

    /// Returns the raw position.
    #[inline]
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }

    const fn mask(self) -> u32 {
        1 << self.0
    }
}

/// A set of requests returned by [`AtomicRequestFlags::take`].
///
/// It offers only [`contains`](Self::contains) and [`is_empty`](Self::is_empty);
/// to list the requests, test each flag you use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RequestFlags(u32);

impl RequestFlags {
    /// The empty set.
    pub const NONE: Self = Self(0);

    /// Returns `true` if `flag` is in the set.
    #[must_use]
    pub const fn contains(self, flag: RequestFlag) -> bool {
        self.0 & flag.mask() != 0
    }

    /// Returns `true` if the set is empty.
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
/// const RESTART: RequestFlag = RequestFlag::new(0).unwrap();
/// let flags = AtomicRequestFlags::new();
/// flags.raise(RESTART);
/// flags.raise(RESTART);
/// assert!(flags.take().contains(RESTART));
/// assert!(flags.take().is_empty(), "taken once");
/// ```
#[derive(Debug, Default)]
pub struct AtomicRequestFlags(AtomicU32);

impl AtomicRequestFlags {
    /// Creates an empty set.
    #[must_use]
    pub fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// Records `flag`. Call it from any thread. It never blocks, allocates or
    /// locks.
    pub fn raise(&self, flag: RequestFlag) {
        self.0.fetch_or(flag.mask(), Ordering::Release);
    }

    /// Returns every flag raised since the last take, and clears them.
    ///
    /// Call `take` from one thread only; with two takers each sees part of the
    /// flags. The swap needs no `Release`: a take publishes nothing.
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
