//! [`SeqLockWriter`], [`SeqLockReader`] and [`Attempt`].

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

/// The writing side of a sequence lock: one value, overwritten in place and copied by readers.
///
/// Use it for a value the audio thread produces every block (one call of its callback), such as a
/// meter reading or the position in a song. Allocating a fresh copy each time would allocate inside
/// the callback. For the other direction, where a control thread builds a value for the audio
/// thread, use a type that swaps in a shared allocation instead.
///
/// A reader's copy is always one complete write, never a mix of two. There is one writer and any
/// number of [`SeqLockReader`]s. After [`new`](Self::new), neither side allocates, frees, locks or
/// waits.
///
/// `T` is plain data: [`NoUninit`] (no padding) and [`AnyBitPattern`] (any bytes are a `T`). Every
/// `Pod` type is both.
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
/// # One writer
///
/// A `SeqLockWriter` is not `Clone`, and [`write`](Self::write) takes `&mut self`, so two writes can
/// never overlap. With two writers, a count going 1, 2, 3, 2 could look unchanged to a reader that
/// then accepts bytes of both.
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
/// The value is stored as its bytes in `u64` words: its size rounded up to a whole word, with the
/// rest of the last word zero. Beside them is a [`SeqCount`]: zero until the first write, then 1, 2,
/// 3 and so on.
///
/// The words are atomics, stored and loaded `Relaxed`. A read racing a write copies stale or mixed
/// words, and the check discards them, so there is no data race.
///
/// - A write calls [`write_begin`](SeqCount::write_begin), stores the words, then
///   [`write_end`](SeqCount::write_end) with the next number.
/// - A read calls [`read_begin`](SeqCount::read_begin), loads the words, then
///   [`read_retry`](SeqCount::read_retry). The copy is good only if the number is unchanged.
///
/// The memory ordering is [`SeqCount`'s](SeqCount#memory-ordering). The count and the words are two
/// allocations, made once in [`new`](Self::new).
pub struct SeqLockWriter<T: NoUninit + AnyBitPattern> {
    cell: Cell,
    /// The number of the last completed write: the writer's own copy, so a
    /// write never loads it.
    seq: u64,
    /// What the last write stored, for [`last`](Self::last).
    last: Option<T>,
}

impl<T: NoUninit + AnyBitPattern> SeqLockWriter<T> {
    /// Creates a value that has not been written, and its writer.
    ///
    /// It allocates once: the count, and the size of `T` rounded up to whole words.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::SeqLockWriter;
    ///
    /// let writer = SeqLockWriter::<u64>::new();
    /// assert_eq!(writer.reader().read(), None);
    /// ```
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

    /// Returns a reader of this value. Clone it for more.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::SeqLockWriter;
    ///
    /// let mut writer = SeqLockWriter::<u64>::new();
    /// let (a, b) = (writer.reader(), writer.reader());
    /// writer.write(3);
    /// assert_eq!((a.read(), b.read()), (Some(3), Some(3)));
    /// ```
    pub fn reader(&self) -> SeqLockReader<T> {
        SeqLockReader {
            cell: self.cell.clone(),
            _value: std::marker::PhantomData,
        }
    }

    /// Overwrites the value. It does not allocate, free, lock or wait.
    ///
    /// A reader on the writer's own thread gets `value` on its first copy after this returns.
    ///
    /// # Examples
    ///
    /// Only the latest write is kept:
    ///
    /// ```
    /// use tutti_rt_seqlock::SeqLockWriter;
    ///
    /// let mut writer = SeqLockWriter::<f32>::new();
    /// let reader = writer.reader();
    /// writer.write(220.0);
    /// writer.write(440.0);
    /// assert_eq!(reader.read(), Some(440.0));
    /// ```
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

    /// Returns what the last [`write`](Self::write) stored, or `None` before the first.
    ///
    /// It is the writer's own copy, so it is never torn and never retries.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::SeqLockWriter;
    ///
    /// let mut writer = SeqLockWriter::<u64>::new();
    /// assert_eq!(writer.last(), None);
    /// writer.write(5);
    /// assert_eq!(writer.last(), Some(5));
    /// ```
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

/// A reader of a sequence lock: it copies the value of one finished
/// [`SeqLockWriter::write`], never bytes of two.
///
/// Clone it for more readers, and use it from any thread.
pub struct SeqLockReader<T> {
    cell: Cell,
    /// `fn() -> T`: a reader hands out `T`s and holds none, so it is `Send`
    /// and `Sync` whatever `T` is (the cell is atomics).
    _value: std::marker::PhantomData<fn() -> T>,
}

impl<T: NoUninit + AnyBitPattern> SeqLockReader<T> {
    /// Returns the value of the last finished write, or `None`.
    ///
    /// `None` means nothing has been written, or every copy overlapped a write. It does not wait: it
    /// makes at most 64 copies and throws away each one a write overlapped.
    ///
    /// A write is only a few stores, so a reader that loses all 64 was put off the processor rather
    /// than raced, and a later read succeeds. A reader on the writer's own thread never loses. To tell
    /// "never written" from "a write in progress", use [`read_once`](Self::read_once).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::SeqLockWriter;
    ///
    /// let mut writer = SeqLockWriter::<i32>::new();
    /// let reader = writer.reader();
    /// writer.write(1);
    /// writer.write(2);
    /// assert_eq!(reader.read(), Some(2));
    /// ```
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

    /// Makes one attempt to copy the value, and returns it with its write's number.
    ///
    /// It never spins or retries. A caller with a buffer to finish loses nothing on
    /// [`Attempt::Torn`]: it tries again next time. [`read`](Self::read) is this attempt repeated.
    ///
    /// The number is never zero and is different for every write, growing by one each time. Keep the
    /// number of the last value you applied, and apply a value only when the number differs.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::{Attempt, SeqLockWriter};
    ///
    /// let mut writer = SeqLockWriter::<u32>::new();
    /// let reader = writer.reader();
    /// assert_eq!(reader.read_once(), Attempt::Unwritten);
    /// writer.write(9);
    /// assert_eq!(reader.read_once(), Attempt::Stable(1, 9));
    /// ```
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
    /// A write overlapped the copy, so it was thrown away. Try again.
    Torn,
    /// A complete value, and the number of the write that made it.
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
