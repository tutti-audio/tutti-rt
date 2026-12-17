//! [`SeqCount`]: the sequence word of a block that one side writes in place and
//! another copies whole. A sequence lock's one atomic and its two fences.

use crate::sync::{AtomicU64, Ordering, fence};

/// The busy mark: a write has begun and not published.
const BUSY: u64 = u64::MAX;

/// What [`SeqCount::read_begin`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SeqState {
    /// Nothing has been published.
    Unwritten,
    /// A write has begun and not published.
    Busy,
    /// The sequence of the last published write.
    Published(u64),
}

/// A sequence counter (Linux's `seqcount_t`) for a block of shared memory, such as memory shared with
/// another process, that one writer overwrites and others copy.
///
/// A writer calls [`write_begin`](Self::write_begin), writes the data, then
/// [`write_end(n)`](Self::write_end); a reader calls [`read_begin`](Self::read_begin), copies
/// the data, then asks [`read_retry`](Self::read_retry) whether a write happened during the
/// copy.
///
/// A block's data words are the caller's: atomics (or memory every access to which
/// is atomic), stored and loaded `Relaxed` between the calls
/// below. A read racing a write then copies stale or mixed words, and the sequence
/// check discards them, so there is no data race to make undefined. Every ordering
/// the protocol needs is this word's:
///
/// - **Write:** [`write_begin`](SeqCount::write_begin), the data words, [`write_end`](SeqCount::write_end).
/// - **Read:** [`read_begin`](SeqCount::read_begin), the data words,
///   [`read_retry`](SeqCount::read_retry).
///
/// The ordering, stated once:
///
/// - `write_end` stores with `Release` and `read_begin` loads with `Acquire`. A reader
///   that sees a published sequence sees every data word stored before it.
/// - `write_begin` stores the busy mark `Relaxed`, then a `Release` fence. `read_retry`
///   is an `Acquire` fence, then a `Relaxed` load. The two fences pair: a reader
///   whose data load returned a word stored after `write_begin` is synchronised with
///   `write_begin`, so the load in `read_retry` returns the busy mark or a later
///   sequence, never the one the reader began with.
///
/// The mark is [`u64::MAX`]; zero is "nothing published". A published sequence is
/// neither, so a block's sequences run `1, 2, 3, ...` and a sequence that grows by
/// one per write is unique per write.
///
/// A block is published once per sequence: publishing the same sequence again
/// into a word a reader copied under it is an ABA the reader cannot see.
///
/// Plain `Release`/`Acquire` fences, not `SeqCst`: neither side has a store
/// followed by a load of another location. The loom models in
/// `tests/seq_count_loom.rs` (in the repository) run this code and fail when
/// either fence is weakened.
///
/// All zero bytes is a word with nothing published. One writer at a time: two
/// writers' marks and publishes interleave, and a reader could accept words of
/// both.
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
#[derive(Debug)]
#[repr(transparent)]
pub struct SeqCount(AtomicU64);

impl SeqCount {
    /// Creates a word with nothing published.
    #[must_use]
    pub fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    /// Marks the block busy: until the next [`write_end`](Self::write_end) no reader
    /// accepts a copy. Call before the first data store of a write.
    ///
    /// The `Release` fence keeps the data stores after the mark, for a reader
    /// whose copy sees any of them (its [`read_retry`](Self::read_retry) pairs with it).
    #[inline]
    pub fn write_begin(&self) {
        self.0.store(BUSY, Ordering::Relaxed);
        fence(Ordering::Release);
    }

    /// Names the write that finished: `seq` is visible with every data store made
    /// since [`write_begin`](Self::write_begin).
    ///
    /// # Panics
    ///
    /// When `seq` is 0 (nothing published) or [`u64::MAX`] (the busy mark): a
    /// sequence that collides with either is a caller's bug, never published.
    #[inline]
    pub fn write_end(&self, seq: u64) {
        assert!(
            seq != 0 && seq != BUSY,
            "SeqCount::write_end: sequence {seq} is the unwritten or the busy word"
        );
        self.0.store(seq, Ordering::Release);
    }

    /// Returns what the word holds, loaded `Acquire`: once it is
    /// [`Published`](SeqState::Published), the data stored before that `write_end`
    /// is visible.
    #[inline]
    pub fn read_begin(&self) -> SeqState {
        match self.0.load(Ordering::Acquire) {
            0 => SeqState::Unwritten,
            BUSY => SeqState::Busy,
            seq => SeqState::Published(seq),
        }
    }

    /// Returns the published sequence, 0 when nothing is published or a write is in
    /// flight: [`read_begin`](Self::read_begin) with the busy mark read as unwritten, so a
    /// peer-supplied sequence of [`u64::MAX`] never matches a block mid-write.
    #[inline]
    pub fn sequence(&self) -> u64 {
        match self.read_begin() {
            SeqState::Published(seq) => seq,
            SeqState::Unwritten | SeqState::Busy => 0,
        }
    }

    /// Returns `true` if the reader must discard what it copied: the word no
    /// longer holds `seq`, the sequence [`read_begin`](Self::read_begin) returned
    /// before the copy. It is an `Acquire` fence, so the copy's loads are ordered
    /// before the load that follows. It is also `true` for 0 and [`u64::MAX`],
    /// which no write publishes, as Linux's `read_seqcount_retry` is `true` when
    /// the copy is no good.
    #[inline]
    pub fn read_retry(&self, seq: u64) -> bool {
        fence(Ordering::Acquire);
        let now = self.0.load(Ordering::Relaxed);
        now != seq || seq == 0 || seq == BUSY
    }
}

impl Default for SeqCount {
    /// Nothing published.
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(all(test, not(loom)))]
mod tests;
