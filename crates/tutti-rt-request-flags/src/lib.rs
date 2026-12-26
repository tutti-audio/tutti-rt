//! Note from any thread that something happened, and deal with it later on your own.
//!
//! A plugin or a driver calls you back on whatever thread it likes, sometimes the *audio thread*:
//! the thread a sound driver calls to fill each buffer. If that thread waits, you hear a click. So
//! the callback should only record that something happened, such as "the plugin wants a restart",
//! and return.
//!
//! Each kind of request is a [`RequestFlag`] in an [`AtomicRequestFlags`], which keeps up to 32.
//! Raising a flag is *wait-free* (it finishes in a fixed number of steps, whatever other threads
//! do) and never allocates or locks. Another thread takes the raised flags when it is ready.
//!
//! # Examples
//!
//! A callback raises two requests, and a loop takes them:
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
//! // The callback, on a thread you do not choose.
//! let callback = {
//!     let flags = Arc::clone(&flags);
//!     thread::spawn(move || {
//!         flags.raise(RESTART);
//!         flags.raise(LATENCY_CHANGED);
//!     })
//! };
//!
//! // Your own thread, for example once per turn of a UI loop.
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
//!
//! A request is a yes or no, not a count:
//!
//! ```
//! use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlag};
//!
//! const RESTART: RequestFlag = RequestFlag::new(0).unwrap();
//!
//! let flags = AtomicRequestFlags::new();
//! flags.raise(RESTART);
//! flags.raise(RESTART); // the same request
//! assert!(flags.take().contains(RESTART));
//! assert!(flags.take().is_empty()); // taking cleared it
//! ```
//!
//! # Memory ordering
//!
//! What a thread wrote before raising a flag is visible to the thread that takes that flag.
//! Precisely, [`raise`](AtomicRequestFlags::raise) is a `Release` operation and a
//! [`take`](AtomicRequestFlags::take) that returns the flag is an `Acquire` one.
//!
//! The crate needs `std` and has no `unsafe` code.

#![forbid(unsafe_code)]

mod sync;

use sync::{AtomicU32, Ordering};

/// Flags in an [`AtomicRequestFlags`].
const REQUEST_FLAGS: u8 = 32;

/// One kind of request: a number from 0 to 31.
#[derive(Eq, Hash, Clone, Copy, Debug, PartialEq)]
pub struct RequestFlag(u8);

impl RequestFlag {
    /// Returns the flag numbered `raw`, or `None` if `raw` is 32 or more. It never clamps.
    ///
    /// It is `const`, so a named flag can be `RequestFlag::new(0).unwrap()`, and a number out of
    /// range is then a compile error.
    ///
    /// # Examples
    ///
    /// The last flag, and one past it:
    ///
    /// ```
    /// use tutti_rt_request_flags::RequestFlag;
    ///
    /// assert_eq!(RequestFlag::new(31).map(RequestFlag::get), Some(31));
    /// assert_eq!(RequestFlag::new(32), None);
    /// ```
    #[inline]
    #[must_use]
    pub const fn new(raw: u8) -> Option<Self> {
        if raw < REQUEST_FLAGS {
            Some(Self(raw))
        } else {
            None
        }
    }

    /// Returns the flag's number.
    ///
    /// See [`new`](Self::new) for an example.
    #[inline]
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }

    const fn mask(self) -> u32 {
        1 << self.0
    }
}

/// The set of requests that [`AtomicRequestFlags::take`] returned.
///
/// To list the requests, test each flag you use with [`contains`](Self::contains).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RequestFlags(u32);

impl RequestFlags {
    /// The empty set.
    pub const NONE: Self = Self(0);

    /// Returns `true` if `flag` is in the set.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlag};
    ///
    /// const RESTART: RequestFlag = RequestFlag::new(0).unwrap();
    /// const RESCAN: RequestFlag = RequestFlag::new(1).unwrap();
    ///
    /// let flags = AtomicRequestFlags::new();
    /// flags.raise(RESTART);
    /// let taken = flags.take();
    /// assert!(taken.contains(RESTART));
    /// assert!(!taken.contains(RESCAN));
    /// ```
    #[must_use]
    pub const fn contains(self, flag: RequestFlag) -> bool {
        self.0 & flag.mask() != 0
    }

    /// Returns `true` if the set has no request in it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlags};
    ///
    /// assert!(RequestFlags::NONE.is_empty());
    /// assert!(AtomicRequestFlags::new().take().is_empty());
    /// ```
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Up to 32 kinds of request, raised on any thread and taken on one.
///
/// # Examples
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
    /// Creates a set with nothing raised.
    #[must_use]
    pub fn new() -> Self {
        Self(AtomicU32::new(0))
    }

    /// Records `flag`. Call it from any thread, the audio thread too: it never blocks, allocates or
    /// locks.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::Arc;
    /// use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlag};
    ///
    /// const RESTART: RequestFlag = RequestFlag::new(0).unwrap();
    ///
    /// let flags = Arc::new(AtomicRequestFlags::new());
    /// let other = Arc::clone(&flags);
    /// std::thread::spawn(move || other.raise(RESTART)).join().unwrap();
    /// assert!(flags.take().contains(RESTART));
    /// ```
    pub fn raise(&self, flag: RequestFlag) {
        self.0.fetch_or(flag.mask(), Ordering::Release);
    }

    /// Returns every flag raised since the last take, and clears them.
    ///
    /// No flag is lost or returned twice. When nothing is raised it is one load.
    ///
    /// Call `take` from one thread only: with two, each sees only part of the flags. A take gives
    /// no `Release` ordering, so it passes nothing on to a raiser.
    ///
    /// # Examples
    ///
    /// A second take finds nothing new:
    ///
    /// ```
    /// use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlag};
    ///
    /// const RESTART: RequestFlag = RequestFlag::new(0).unwrap();
    ///
    /// let flags = AtomicRequestFlags::new();
    /// flags.raise(RESTART);
    /// assert!(!flags.take().is_empty());
    /// assert!(flags.take().is_empty());
    /// ```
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
