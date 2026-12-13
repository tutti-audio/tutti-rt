//! A flag that tells a consumer that a producer has stopped for good.
//!
//! A capture callback pushes audio into a queue and raises the latch when its
//! device disappears. A consumer that checks the queue and *then* the flag can
//! see "empty" and "raised" and report a failure while the last blocks are
//! still queued: the recording silently loses its last block.
//! [`FaultLatch::drain`] reads the flag *before* it pops, so it answers
//! [`Drained::Failed`] only after every item pushed before the raise has been
//! taken. The audio thread (the thread a sound driver calls to fill each
//! buffer, which must not allocate, lock or wait) can raise the latch: it never
//! blocks.
//!
//! # Implementation notes
//!
//! - **Raise** ([`FaultLatch::raise`]): a `Release` compare-exchange from "not
//!   raised" to the cause's stored word (`0` is not raised, any other value is
//!   the cause's word plus one). The producer pushes its items first, then
//!   raises. The first cause stays: a raise on a raised latch changes nothing,
//!   so a later failure never overwrites the one that stopped the producer.
//! - **Drain** ([`FaultLatch::drain`]): an `Acquire` load of the flag **first**,
//!   then the pop. The verdict is [`Drained::Failed`] only if the flag was
//!   raised *and* the pop found nothing. The pop that follows a raised flag
//!   sees every item pushed before the raise (the `Acquire` pairs with the
//!   `Release`), so an empty pop after a raised flag is a drained ring. A flag
//!   raised after the load is read on the next call; the pop may then have
//!   found an item or not, and either is right.
//!
//! There is no fence: it is one load and one read-modify-write on one word, a
//! release/acquire pair, not a store-load pair. The cause rides on that word
//! so reading the cause is the same `Acquire` load.
//!
//! The protocol is checked with the loom model checker (see
//! `tests/fault_latch_loom.rs` in the repository).
//!
//! # Examples
//!
//! ```
//! use std::sync::{Arc, mpsc};
//! use std::thread;
//!
//! use tutti_rt_fault_latch::{Drained, FaultLatch};
//!
//! let latch = Arc::new(FaultLatch::<()>::new());
//! let (tx, rx) = mpsc::channel();
//!
//! // A capture callback pushes frames, then raises the latch when its device goes away.
//! let producer = {
//!     let latch = Arc::clone(&latch);
//!     thread::spawn(move || {
//!         for frame in 0..3 {
//!             tx.send(frame).unwrap();
//!         }
//!         latch.raise(());
//!     })
//! };
//!
//! // The consumer drains: the latch is read before the pop, so `Failed` is only
//! // answered once every frame pushed before the raise has been taken.
//! let mut got = Vec::new();
//! loop {
//!     match latch.drain(|| rx.try_recv().ok()) {
//!         Drained::Item(frame) => got.push(frame),
//!         Drained::Empty => thread::yield_now(), // the producer is late, not gone
//!         Drained::Failed(()) => break,
//!     }
//! }
//! producer.join().unwrap();
//! assert_eq!(got, [0, 1, 2]);
//! ```

#![forbid(unsafe_code)]

mod sync;

use sync::{AtomicU64, Ordering};
use tutti_rt_atomic_cell::AtomicWord;

/// What one [`FaultLatch::drain`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drained<T, C = ()> {
    /// The pop produced an item.
    Item(T),
    /// The pop found nothing and the latch was not raised: the producer is
    /// late, not gone.
    Empty,
    /// The latch was raised before the pop and the pop found nothing: the
    /// producer is gone, for this cause, and everything it pushed has been
    /// taken.
    Failed(C),
}

/// A flag that a producer raises when it stops for good, carrying the first
/// cause it was raised with: any [`AtomicWord`] type, `()` for a latch that only
/// says the producer stopped.
///
/// A cause's [`to_word`](AtomicWord::to_word) must be below `u64::MAX`;
/// [`raise`](Self::raise) panics on one that is not. `C` must decode what it
/// encodes: `C::from_word(c.to_word()) == Some(c)`. If it does not,
/// [`cause`](Self::cause) returns `None` and [`drain`](Self::drain) returns
/// [`Drained::Empty`] although the latch is raised (a debug build asserts).
#[derive(Debug)]
pub struct FaultLatch<C: AtomicWord = ()> {
    raised: AtomicU64,
    cause: core::marker::PhantomData<fn() -> C>,
}

impl<C: AtomicWord> Default for FaultLatch<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C: AtomicWord> FaultLatch<C> {
    /// Creates a latch that is not raised.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_fault_latch::FaultLatch;
    ///
    /// let latch = FaultLatch::<()>::new();
    /// assert_eq!(latch.cause(), None);
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self {
            raised: AtomicU64::new(0),
            cause: core::marker::PhantomData,
        }
    }

    /// Raises the latch with `cause`, to say the producer will push nothing
    /// more.
    ///
    /// Push every item before you call this: an item pushed after the raise may
    /// be missed by a drain that has already seen the raise. If the latch is
    /// already raised, the first cause is kept and `cause` is ignored. Never
    /// blocks.
    ///
    /// # Panics
    ///
    /// If `cause.to_word()` is `u64::MAX`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_fault_latch::FaultLatch;
    /// use tutti_rt_atomic_cell::AtomicWord;
    ///
    /// #[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
    /// enum Stop { Unplugged, Failed }
    ///
    /// let latch = FaultLatch::new();
    /// latch.raise(Stop::Unplugged);
    /// latch.raise(Stop::Failed); // ignored: the first cause stays
    /// assert_eq!(latch.cause(), Some(Stop::Unplugged));
    /// ```
    #[track_caller]
    pub fn raise(&self, cause: C) {
        let stored = cause
            .to_word()
            .checked_add(1)
            .expect("a cause's word is below u64::MAX");
        // `Release` on success pairs with the reader's `Acquire`. A raise that
        // finds the latch already raised keeps the first cause and still joins
        // the word's modification order with a value-preserving `Release`
        // RMW, so a reader whose load reads it sees this producer's pushes too.
        if self
            .raised
            .compare_exchange(0, stored, Ordering::Release, Ordering::Relaxed)
            .is_err()
        {
            self.raised.fetch_or(0, Ordering::Release);
        }
    }

    /// Resets the latch to not raised.
    ///
    /// Call it only when the producer is stopped and the consumer is not
    /// draining, for example before you restart the device.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_fault_latch::FaultLatch;
    ///
    /// let latch = FaultLatch::<()>::new();
    /// latch.raise(());
    /// latch.clear();
    /// assert_eq!(latch.cause(), None);
    /// ```
    pub fn clear(&self) {
        self.raised.store(0, Ordering::Release);
    }

    /// Returns the cause the latch was first raised with, or `None` while it is
    /// not raised.
    ///
    /// Use it from a reader that has no queue to drain; a consumer that pulls
    /// items uses [`drain`](Self::drain), which orders the read before its pop.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_fault_latch::FaultLatch;
    ///
    /// let latch = FaultLatch::<()>::new();
    /// assert_eq!(latch.cause(), None);
    /// latch.raise(());
    /// assert_eq!(latch.cause(), Some(()));
    /// ```
    #[must_use]
    pub fn cause(&self) -> Option<C> {
        Self::decode(self.raised.load(Ordering::Acquire))
    }

    fn decode(stored: u64) -> Option<C> {
        stored.checked_sub(1).and_then(C::from_word)
    }

    /// Reads the latch, then calls `pop`.
    ///
    /// Returns [`Drained::Item`] if `pop` produced an item, [`Drained::Failed`]
    /// with the cause if the latch was raised before `pop` and `pop` produced
    /// nothing, and [`Drained::Empty`] otherwise. Call it in a loop on the
    /// consumer's thread. The latch is read first, so a `Failed` answer means
    /// every item pushed before the raise has been taken.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_fault_latch::{Drained, FaultLatch};
    ///
    /// let latch = FaultLatch::<()>::new();
    /// let mut queue = vec![1, 2];
    /// latch.raise(());
    /// assert_eq!(latch.drain(|| queue.pop()), Drained::Item(2));
    /// assert_eq!(latch.drain(|| queue.pop()), Drained::Item(1));
    /// assert_eq!(latch.drain(|| queue.pop()), Drained::Failed(()));
    /// ```
    pub fn drain<T>(&self, pop: impl FnOnce() -> Option<T>) -> Drained<T, C> {
        let stored = self.raised.load(Ordering::Acquire);
        let cause = Self::decode(stored);
        debug_assert!(
            stored == 0 || cause.is_some(),
            "a raised latch holds word {stored:#x}, which its cause type does not read back"
        );
        match pop() {
            Some(item) => Drained::Item(item),
            None => cause.map_or(Drained::Empty, Drained::Failed),
        }
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use super::{Drained, FaultLatch};
    use tutti_rt_atomic_cell::AtomicWord;

    /// A cause with a payload packed into the word: a kind byte and a 24-bit
    /// number.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Stop {
        Died,
        WaitFailed(u32),
    }

    impl AtomicWord for Stop {
        fn to_word(self) -> u64 {
            match self {
                Stop::Died => 1 << 24,
                Stop::WaitFailed(errno) => (2 << 24) | u64::from(errno & 0x00FF_FFFF),
            }
        }

        fn from_word(word: u64) -> Option<Self> {
            match word >> 24 {
                1 if word & 0x00FF_FFFF == 0 => Some(Stop::Died),
                2 => Some(Stop::WaitFailed((word & 0x00FF_FFFF) as u32)),
                _ => None,
            }
        }
    }

    /// A cause that is its own word.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Raw(u64);

    impl AtomicWord for Raw {
        fn to_word(self) -> u64 {
            self.0
        }

        fn from_word(word: u64) -> Option<Self> {
            Some(Raw(word))
        }
    }

    #[test]
    fn the_example_cause_keeps_the_law() {
        for c in [
            Stop::Died,
            Stop::WaitFailed(0),
            Stop::WaitFailed(0x00FF_FFFF),
            Stop::WaitFailed(32),
        ] {
            assert_eq!(Stop::from_word(c.to_word()), Some(c));
        }
    }

    #[test]
    fn a_cause_whose_word_is_zero_is_a_raised_latch() {
        let latch = FaultLatch::<Raw>::new();
        assert_eq!(latch.cause(), None);
        latch.raise(Raw(0));
        assert!(latch.cause().is_some());
        assert_eq!(latch.cause(), Some(Raw(0)));
        assert_eq!(latch.drain(|| None::<u8>), Drained::Failed(Raw(0)));
    }

    #[test]
    fn the_largest_storable_word_round_trips() {
        let latch = FaultLatch::<Raw>::new();
        latch.raise(Raw(u64::MAX - 1));
        assert_eq!(latch.cause(), Some(Raw(u64::MAX - 1)));
    }

    #[test]
    #[should_panic(expected = "below u64::MAX")]
    fn a_cause_word_of_u64_max_is_refused() {
        FaultLatch::<Raw>::new().raise(Raw(u64::MAX));
    }

    #[test]
    fn the_first_cause_stays_until_cleared() {
        let latch = FaultLatch::<Stop>::new();
        assert_eq!(latch.cause(), None);
        assert!(latch.cause().is_none());
        latch.raise(Stop::WaitFailed(32));
        latch.raise(Stop::Died);
        assert_eq!(
            latch.cause(),
            Some(Stop::WaitFailed(32)),
            "a later raise changes nothing"
        );
        assert!(latch.cause().is_some());
        latch.clear();
        assert_eq!(latch.cause(), None);
        latch.raise(Stop::Died);
        assert_eq!(
            latch.cause(),
            Some(Stop::Died),
            "a cleared latch takes a new cause"
        );
    }

    #[test]
    fn a_drained_raised_latch_fails_with_its_cause() {
        let latch = FaultLatch::<Stop>::new();
        assert_eq!(latch.drain(|| None::<u8>), Drained::Empty);
        latch.raise(Stop::WaitFailed(0x00AB_CDEF));
        assert_eq!(latch.drain(|| Some(1u8)), Drained::Item(1));
        assert_eq!(
            latch.drain(|| None::<u8>),
            Drained::Failed(Stop::WaitFailed(0x00AB_CDEF)),
            "the payload survives the word"
        );
    }

    #[test]
    fn a_unit_latch_reports_failed_with_unit() {
        let latch = FaultLatch::<()>::new();
        latch.raise(());
        assert_eq!(latch.drain(|| None::<u8>), Drained::Failed(()));
    }
}

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
