//! [`SeqLockWriter`], [`SeqLockReader`] and [`Attempt`]; the contract is documented on them.

use std::sync::Arc;

use crate::sync::{AtomicU64, Ordering};
use crate::{SeqCount, SeqState};
use bytemuck::{AnyBitPattern, NoUninit};

/// The copies [`SeqLockReader::read`] makes before it gives up.
const READ_ATTEMPTS: usize = 64;

/// Bytes per storage word.
const WORD: usize = std::mem::size_of::<u64>();

/// The shared state: the sequence, and `T`'s bytes in whole words. The sequence
/// is unwritten until the first write, then the number of the last write, busy
/// mid-write.
struct Cell {
    seq: Arc<SeqCount>,
    words: Arc<[AtomicU64]>,
}

impl Clone for Cell {
    fn clone(&self) -> Self {
        Self {
            seq: Arc::clone(&self.seq),
            words: Arc::clone(&self.words),
        }
    }
}

/// A chunk of at most [`WORD`] bytes as one word, its tail zero.
#[inline]
fn word_of(chunk: &[u8]) -> u64 {
    let mut bytes = [0; WORD];
    bytes[..chunk.len()].copy_from_slice(chunk);
    u64::from_ne_bytes(bytes)
}

/// The writing half of a sequence lock: a value overwritten in place and copied
/// by readers.
///
/// A reader's copy is always one complete write, never a mix of two. There is one
/// writer; any number of [`SeqLockReader`]s copy the value, without either side
/// allocating, locking or freeing. Use it for a value the audio thread (the
/// thread a sound driver calls to fill each buffer) produces every block, such as
/// a meter reading or the transport position, where publishing a fresh
/// allocation every block would allocate inside the callback. To hand the audio
/// thread a value built on a control thread, use a type that swaps in a shared
/// allocation instead.
///
/// **One writer, structurally.** A `SeqLockWriter` is not `Clone`, and
/// [`write`](Self::write) takes `&mut self`, so two writes can never
/// overlap: a second writer would let a reader accept bytes of two writes
/// (the sequence going 1, 2, 3, 2 under two writers looks stable to a
/// reader). Readers are unlimited.
///
/// Neither side allocates, locks or waits after [`new`](Self::new). `T` is
/// plain data: [`NoUninit`] (its bytes can be copied out: no padding) and
/// [`AnyBitPattern`] (any bytes are a `T`), both re-exported from `bytemuck`,
/// which every `Pod` type satisfies.
///
/// # Examples
///
/// ```
/// use tutti_rt_seqlock::SeqLockWriter;
///
/// let mut writer = SeqLockWriter::<[f64; 2]>::new();
/// let reader = writer.reader();
/// assert_eq!(reader.read(), None, "never written");
/// writer.write([1.0, 2.0]);
/// assert_eq!(reader.read(), Some([1.0, 2.0]));
/// ```
///
/// A second writer cannot be made:
///
/// ```compile_fail
/// let writer = tutti_rt_seqlock::SeqLockWriter::<u64>::new();
/// let second = writer.clone();
/// ```
///
/// Nor can a shared writer write:
///
/// ```compile_fail
/// fn write_shared(writer: &tutti_rt_seqlock::SeqLockWriter<u64>) {
///     writer.write(1);
/// }
/// ```
///
/// # Implementation notes
///
/// The value is stored as its bytes, in `u64` words: `size_of::<T>()` rounded up
/// to a whole word, the tail of the last word zero. The sequence is a
/// [`SeqCount`], its own word beside the value words: zero is "never written",
/// the busy mark is "a write is copying", and the writes number `1, 2, 3, ...`.
/// The words are atomics, each stored and loaded `Relaxed`, so a read racing a
/// write copies stale or mixed words, and the sequence check discards them:
/// there is no data race to make undefined.
///
/// - **Write:** [`write_begin`](SeqCount::write_begin), store the words,
///   [`write_end`](SeqCount::write_end) the next number.
/// - **Read:** [`read_begin`](SeqCount::read_begin) (busy, retry), load the words,
///   [`read_retry`](SeqCount::read_retry); the copy stands only if the sequence is
///   unchanged.
///
/// The fences and their pairing are `SeqCount`'s. The cell is two allocations,
/// the sequence and the words, made once in [`SeqLockWriter::new`]. The protocol is
/// checked with the loom model checker (see `tests/seq_lock_loom.rs` in the
/// repository).
pub struct SeqLockWriter<T: NoUninit + AnyBitPattern> {
    cell: Cell,
    /// The number of the last completed write: the writer's own copy, so a
    /// write never loads it.
    seq: u64,
    /// What the last write stored, for [`last`](Self::last).
    last: Option<T>,
}

impl<T: NoUninit + AnyBitPattern> SeqLockWriter<T> {
    /// Creates a cell that nothing has been written to, and its writer.
    /// Allocates the shared cell once: a sequence word and `size_of::<T>()`
    /// rounded up to whole words for the value.
    #[must_use]
    pub fn new() -> Self {
        let words = std::mem::size_of::<T>().div_ceil(WORD);
        Self {
            cell: Cell {
                seq: Arc::new(SeqCount::new()),
                words: (0..words).map(|_| AtomicU64::new(0)).collect(),
            },
            seq: 0,
            last: None,
        }
    }

    /// Returns a read side of this cell. Clone it for more readers.
    pub fn reader(&self) -> SeqLockReader<T> {
        SeqLockReader {
            cell: self.cell.clone(),
            _value: std::marker::PhantomData,
        }
    }

    /// Overwrites the value in place. Does not allocate, free, lock or wait.
    ///
    /// A reader on the writer's own thread, after this returns, reads
    /// `value` on its first copy.
    pub fn write(&mut self, value: T) {
        self.cell.seq.write_begin();
        for (word, chunk) in self
            .cell
            .words
            .iter()
            .zip(bytemuck::bytes_of(&value).chunks(WORD))
        {
            word.store(word_of(chunk), Ordering::Relaxed);
        }
        // Reaches the busy mark after 2^64 writes: unreachable (a write per
        // nanosecond takes ~585 years), and `write_end` refuses it.
        self.seq += 1;
        self.cell.seq.write_end(self.seq);
        self.last = Some(value);
    }

    /// Returns what the last [`write`](Self::write) stored, or `None` before the
    /// first. It is the writer's own copy, so it is never torn and never
    /// retries.
    pub fn last(&self) -> Option<T> {
        self.last
    }
}

impl<T: NoUninit + AnyBitPattern> Default for SeqLockWriter<T> {
    /// Never written.
    fn default() -> Self {
        Self::new()
    }
}

impl<T: NoUninit + AnyBitPattern + std::fmt::Debug> std::fmt::Debug for SeqLockWriter<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SeqLockWriter")
            .field("seq", &self.seq)
            .field("last", &self.last)
            .finish()
    }
}

/// A read side of a sequence cell: copies the value of one completed
/// [`SeqLockWriter::write`], never bytes of two. `Clone` for more readers; use it
/// from any thread.
pub struct SeqLockReader<T> {
    cell: Cell,
    /// `fn() -> T`: a reader hands out `T`s and holds none, so it is `Send`
    /// and `Sync` whatever `T` is (the cell is atomics).
    _value: std::marker::PhantomData<fn() -> T>,
}

impl<T: NoUninit + AnyBitPattern> SeqLockReader<T> {
    /// Returns the value of the last completed write, or `None` if nothing has
    /// been written yet or every copy it was allowed overlapped a write. It does
    /// not wait: at most 64 copies, each discarded if a write overlapped it; the
    /// bound is fixed, so no caller picks a retry count.
    ///
    /// A write is a few relaxed stores, so a reader that loses all 64 copies
    /// was descheduled rather than raced, and a later read succeeds. A reader
    /// on the writer's own thread never loses. A caller that must tell "never
    /// written" from "a write in flight" calls [`read_once`](Self::read_once),
    /// which makes one attempt and says which.
    #[must_use]
    pub fn read(&self) -> Option<T> {
        for _ in 0..READ_ATTEMPTS {
            match self.read_once() {
                Attempt::Unwritten => return None,
                Attempt::Stable(_, copy) => return Some(copy),
                Attempt::Torn => crate::sync::spin_loop(),
            }
        }
        None
    }

    /// Makes one copy attempt at the value of the last completed write, with
    /// that write's sequence. Never spins and never retries, so a caller with a
    /// block to finish loses nothing by [`Attempt::Torn`]: it tries again next
    /// block.
    ///
    /// The sequence is nonzero, never the busy mark, and unique to the write: it
    /// grows by one with every write. A caller that keeps the sequence of the last
    /// value it applied tells "already seen" by comparing, and applies a value
    /// only when the sequence differs.
    ///
    /// [`read`](Self::read) is this attempt repeated a fixed number of times.
    pub fn read_once(&self) -> Attempt<T> {
        let before = match self.cell.seq.read_begin() {
            SeqState::Unwritten => return Attempt::Unwritten,
            SeqState::Busy => return Attempt::Torn,
            SeqState::Published(before) => before,
        };
        let mut copy = T::zeroed();
        for (chunk, word) in bytemuck::bytes_of_mut(&mut copy)
            .chunks_mut(WORD)
            .zip(&*self.cell.words)
        {
            let bytes = word.load(Ordering::Relaxed).to_ne_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
        if !self.cell.seq.read_retry(before) {
            Attempt::Stable(before, copy)
        } else {
            Attempt::Torn
        }
    }
}

/// What one [`SeqLockReader::read_once`] found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attempt<T> {
    /// Nothing has been written yet.
    Unwritten,
    /// A write overlapped the copy, so it was discarded; try again.
    Torn,
    /// A complete value and the number of the write that produced it.
    Stable(u64, T),
}

impl<T> Clone for SeqLockReader<T> {
    fn clone(&self) -> Self {
        Self {
            cell: self.cell.clone(),
            _value: std::marker::PhantomData,
        }
    }
}

impl<T> std::fmt::Debug for SeqLockReader<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SeqLockReader")
            .field("words", &self.cell.words.len())
            .finish()
    }
}

#[cfg(all(test, not(loom)))]
mod tests;
