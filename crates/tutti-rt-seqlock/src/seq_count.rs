//! [`SeqCount`]: the counter that says whether a copy of shared memory is complete.

use crate::sync::{AtomicU64, Ordering, fence};

/// The busy mark: a write has begun and not published.
const BUSY: u64 = u64::MAX;

/// What [`SeqCount::read_begin`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SeqState {
    /// Nothing has been written yet.
    Unwritten,
    /// A write has started and not finished.
    Busy,
    /// The number of the last finished write.
    Published(u64),
}

/// A write counter that tells a reader whether its copy of a shared block is complete.
///
/// Use it for memory you lay out yourself, such as a block shared with another process. One writer
/// overwrites the block and others copy it. It is Linux's `seqcount_t`. For a single value in one
/// process, [`SeqLockWriter`](crate::SeqLockWriter) does this for you.
///
/// The writer calls [`write_begin`](Self::write_begin), writes the data, then
/// [`write_end(n)`](Self::write_end). A reader calls [`read_begin`](Self::read_begin), copies the
/// data, then asks [`read_retry`](Self::read_retry) whether to throw the copy away.
///
/// # Examples
///
/// One write and one read:
///
/// ```
/// use tutti_rt_seqlock::{SeqCount, SeqState};
///
/// let seq = SeqCount::new();
/// assert_eq!(seq.read_begin(), SeqState::Unwritten);
/// seq.write_begin();
/// assert_eq!(seq.read_begin(), SeqState::Busy);
/// seq.write_end(1);
/// assert_eq!(seq.read_begin(), SeqState::Published(1));
/// assert!(!seq.read_retry(1)); // no write happened since `read_begin`
/// ```
///
/// # What you must do
///
/// - Make the data words atomics, or memory every access to which is atomic. Store and load them
///   `Relaxed`, between the calls above. A read racing a write then copies stale or mixed words,
///   which the check discards, so there is no data race.
/// - Have one writer at a time. Two writers' marks and counts interleave, and a reader could accept
///   words of both.
/// - Use each number once. Writing the same number again, over a block a reader has copied under
///   it, is an ABA that the reader cannot see.
///
/// A number that grows by one per write is unique per write, so a block's writes run
/// `1, 2, 3, ...`. Zero means nothing has been written and [`u64::MAX`] means a write is in
/// progress. All zero bytes is therefore a valid, unwritten counter.
///
/// # Memory ordering
///
/// A reader that sees a write's number also sees all of that write's data. A reader that copied any
/// word of a later write is told to discard its copy.
///
/// Precisely:
///
/// - `write_end` stores with `Release` and `read_begin` loads with `Acquire`, so a reader that sees
///   a number sees every data word stored before it.
/// - `write_begin` stores the busy mark `Relaxed`, then makes a `Release` fence.
/// - `read_retry` makes an `Acquire` fence, then a `Relaxed` load.
///
/// The two fences pair. A reader whose data load returned a word stored after `write_begin` is
/// synchronized with `write_begin`. So the load in `read_retry` returns the busy mark or a later
/// number, never the one the reader began with.
///
/// `SeqCst` is not needed: neither side stores and then loads another location.
// The loom models in `tests/seq_count_loom.rs` run this code and fail when either fence is
// weakened.
#[derive(Debug)]
#[repr(transparent)]
pub struct SeqCount(AtomicU64);

impl SeqCount {
    /// Creates a counter with nothing written.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::SeqCount;
    ///
    /// assert_eq!(SeqCount::new().sequence(), 0);
    /// ```
    #[must_use]
    pub fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    /// Marks the block as being written, so that no reader accepts a copy of it.
    ///
    /// Call it before the first data store. The mark lasts until [`write_end`](Self::write_end).
    /// Its `Release` fence keeps the data stores after the mark, for a reader whose copy sees any
    /// of them: [`read_retry`](Self::read_retry) pairs with it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::{SeqCount, SeqState};
    ///
    /// let seq = SeqCount::new();
    /// seq.write_begin();
    /// assert_eq!(seq.read_begin(), SeqState::Busy);
    /// ```
    #[inline]
    pub fn write_begin(&self) {
        self.0.store(BUSY, Ordering::Relaxed);
        fence(Ordering::Release);
    }

    /// Finishes a write and gives it the number `seq`.
    ///
    /// A reader that sees `seq` also sees every data store made since
    /// [`write_begin`](Self::write_begin).
    ///
    /// # Panics
    ///
    /// If `seq` is 0 (nothing written) or [`u64::MAX`] (a write in progress).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::{SeqCount, SeqState};
    ///
    /// let seq = SeqCount::new();
    /// seq.write_begin();
    /// seq.write_end(1);
    /// assert_eq!(seq.read_begin(), SeqState::Published(1));
    /// ```
    #[inline]
    pub fn write_end(&self, seq: u64) {
        assert!(
            seq != 0 && seq != BUSY,
            "SeqCount::write_end: sequence {seq} is the unwritten or the busy word"
        );
        self.0.store(seq, Ordering::Release);
    }

    /// Returns the state of the block. Call it before you copy the data.
    ///
    /// It loads with `Acquire`, so once it returns [`Published`](SeqState::Published), the data
    /// stored before that `write_end` is visible. See [`SeqCount`] for an example of each state.
    #[inline]
    pub fn read_begin(&self) -> SeqState {
        match self.0.load(Ordering::Acquire) {
            0 => SeqState::Unwritten,
            BUSY => SeqState::Busy,
            seq => SeqState::Published(seq),
        }
    }

    /// Returns the number of the last finished write, or 0 if there is none or a write is in
    /// progress.
    ///
    /// So a number of [`u64::MAX`] supplied by a peer never matches a block that is being written.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::SeqCount;
    ///
    /// let seq = SeqCount::new();
    /// seq.write_begin();
    /// assert_eq!(seq.sequence(), 0);
    /// seq.write_end(7);
    /// assert_eq!(seq.sequence(), 7);
    /// ```
    #[inline]
    pub fn sequence(&self) -> u64 {
        match self.read_begin() {
            SeqState::Published(seq) => seq,
            SeqState::Unwritten | SeqState::Busy => 0,
        }
    }

    /// Returns `true` if you must throw away what you copied.
    ///
    /// Pass the number [`read_begin`](Self::read_begin) returned before the copy. It is `true` if
    /// the block no longer has that number, and also for 0 and [`u64::MAX`], which no write has (as
    /// Linux's `read_seqcount_retry` is `true` when the copy is no good).
    ///
    /// It makes an `Acquire` fence, so the copy's loads are ordered before the load that checks.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::SeqCount;
    ///
    /// let seq = SeqCount::new();
    /// seq.write_begin();
    /// seq.write_end(1);
    /// assert!(!seq.read_retry(1));
    /// seq.write_begin(); // a new write starts while we copy
    /// assert!(seq.read_retry(1));
    /// ```
    #[inline]
    pub fn read_retry(&self, seq: u64) -> bool {
        fence(Ordering::Acquire);
        let now = self.0.load(Ordering::Relaxed);
        now != seq || seq == 0 || seq == BUSY
    }
}

impl Default for SeqCount {
    /// Nothing written.
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(all(test, not(loom)))]
mod tests;
