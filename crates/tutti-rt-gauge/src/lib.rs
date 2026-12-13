//! Readings that the audio thread writes and any other thread reads, without locks.
//!
//! The **audio thread** is the thread a sound driver calls to fill each buffer.
//! It has a deadline of a few milliseconds, so code that runs on it must not
//! allocate, free memory, take a lock or wait for another thread. A **control
//! thread** is any other thread (a UI thread, a setup thread), where all of that
//! is fine.
//!
//! - A [`Gauge<U>`] is a latest value (a level meter). [`GaugeWriter::set`]
//!   replaces it, [`Gauge::get`] reads it; any number of `Clone`s read the same
//!   cell.
//! - A [`Counter<U>`] is a total that only grows (dropped buffers). It holds one
//!   or more `u64` totals ([`Count`]). [`CounterWriter::add`] adds to each and
//!   saturates it at `u64::MAX`.
//! - A [`Tally<U>`] is a counter that many threads can add to ([`Tally::new`]):
//!   `Clone` shares the count and `add` takes `&self`. It has no closed flag.
//!
//! Writing never allocates, locks or waits, and reading never blocks the
//! writer: a read is one atomic load per word, and nothing resets on read. Create
//! a gauge or counter with [`gauge()`] or [`counter()`] on a control thread; that
//! is the one allocation. The writer is not `Clone` and writes through
//! `&mut self`, so the cell has one writer at a time by type.
//!
//! **Memory ordering.** Each total only grows, and a reader never sees one go
//! backwards. A counter orders no other memory: reading a total tells you
//! nothing about other data the writer touched. A [`Gauge`] is the exception:
//! `set` is a release store and `get` an acquire load, so a gauge can tell a
//! reader that other data is ready.
//!
//! **Freeing.** Drop a writer on a control thread. The shared cell is freed when
//! its last handle is dropped, and freeing allocates; a debug build panics if a
//! writer is dropped inside an `RtScope`.
//!
//! The cell knows no reading: `U` is whatever the owner of the measurement
//! defines. A gauge's `U` is an [`AtomicWord`] (`()`, `[u32; 2]`, a fieldless enum
//! with `#[derive(AtomicWord)]`, or an owner's own type that implements it). A counter's is a
//! [`Count`], which `u64` implements.
//!
//! **Closed.** [`Gauge::is_closed`] and [`Counter::is_closed`] return `true` once
//! the writer has been dropped. After that the reading no longer changes unless
//! you call `reopen`, which gives a new writer that continues from the last value
//! (a count goes on from its total). A reader that sees the cell closed sees
//! every value the writer wrote.
//!
//! # Examples
//!
//! ```
//! use std::thread;
//!
//! use tutti_rt_atomic_cell::AtomicWord;
//! use tutti_rt_gauge::{counter, gauge};
//!
//! #[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
//! enum Level {
//!     Quiet,
//!     Loud,
//! }
//!
//! // Built once, on the control side.
//! let (mut level_writer, level) = gauge(Level::Quiet);
//! let (mut dropped_writer, dropped) = counter::<u64>();
//!
//! // The audio thread writes: no allocation, no lock, no wait.
//! let audio = thread::spawn(move || {
//!     for _block in 0..4 {
//!         level_writer.set(Level::Loud);
//!         dropped_writer.add(2);
//!     }
//!     (level_writer, dropped_writer)
//! });
//!
//! // Any thread reads, as often as it likes; a read takes nothing.
//! let _now = (level.get(), dropped.get());
//!
//! // Writers drop here, on the control side, once the audio thread is done.
//! let writers = audio.join().unwrap();
//! drop(writers);
//! assert!(level.is_closed() && dropped.is_closed());
//! assert_eq!(level.get(), Level::Loud); // the latest value
//! assert_eq!(dropped.get(), 8); // the cumulative count
//! ```

#![forbid(unsafe_code)]

use std::marker::PhantomData;

mod sync;
mod tally;
pub use tally::Tally;

use sync::{Arc, AtomicBool, AtomicU64, Ordering};
use tutti_rt_atomic_cell::AtomicWord;
use tutti_rt_atomic_cell::{Count, Words};
use tutti_rt_scope::ControlDrop;

/// The word `value` encodes, checked to decode: a gauge holds only such
/// words, so `get` is total.
///
/// # Panics
///
/// When `U`'s `from_word` refuses the word its `to_word` wrote: a broken
/// [`AtomicWord`] impl, named at the write, never at a read.
#[inline]
#[track_caller]
fn encode<U: AtomicWord>(value: U) -> u64 {
    let word = value.to_word();
    assert!(
        U::from_word(word).is_some(),
        "{}'s `from_word` refuses the word its `to_word` wrote",
        std::any::type_name::<U>()
    );
    word
}

/// A [`Count`] of no tallies is refused when its counter or tally is built, at
/// compile time.
///
/// ```compile_fail,E0080
/// use tutti_rt_atomic_cell::Count;
/// use tutti_rt_gauge::counter;
///
/// #[derive(Clone, Copy)]
/// struct ZeroCount;
///
/// impl Count for ZeroCount {
///     type Words = [u64; 0];
///     fn to_words(self) -> [u64; 0] {
///         []
///     }
///     fn from_words(_: [u64; 0]) -> Self {
///         ZeroCount
///     }
/// }
///
/// let _ = counter::<ZeroCount>();
/// ```
///
/// A tally refuses it the same way.
///
/// ```compile_fail,E0080
/// use tutti_rt_atomic_cell::Count;
/// use tutti_rt_gauge::Tally;
///
/// #[derive(Clone, Copy)]
/// struct ZeroCount;
///
/// impl Count for ZeroCount {
///     type Words = [u64; 0];
///     fn to_words(self) -> [u64; 0] {
///         []
///     }
///     fn from_words(_: [u64; 0]) -> Self {
///         ZeroCount
///     }
/// }
///
/// let _ = Tally::<ZeroCount>::new();
/// ```
#[cfg(doctest)]
struct NoTallies;

/// The cell both shapes read: the value's word and the writer's gone flag.
#[derive(Debug)]
struct Shared {
    /// Word 0 of the value: a gauge's whole value, a counter's first tally.
    value: AtomicU64,
    /// A counter's tallies after the first; empty for a gauge and a one-word
    /// count. Allocated once, with the cell.
    rest: Box<[AtomicU64]>,
    /// Raised (`Release`) by the writer's drop, after its last store.
    closed: AtomicBool,
}

impl Shared {
    fn new(initial: u64, extra_words: usize) -> Arc<Self> {
        Arc::new(Self {
            value: AtomicU64::new(initial),
            rest: (0..extra_words).map(|_| AtomicU64::new(0)).collect(),
            closed: AtomicBool::new(false),
        })
    }

    /// Word `i` of the value: `value` for 0, then `rest`.
    #[inline]
    fn word(&self, i: usize) -> &AtomicU64 {
        match i.checked_sub(1) {
            None => &self.value,
            Some(j) => &self.rest[j],
        }
    }

    /// Raises the closed flag. The `Release` store follows the writer's last
    /// value store, so a reader that sees it closed sees every value written.
    #[inline]
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
    }

    /// Whether the writer has dropped. Read before the value, so a closed
    /// cell is read at its last value.
    #[inline]
    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Takes the writer's place if it has dropped: one exchange from closed to
    /// open. The `Acquire` side pairs with the dropping writer's `Release`
    /// store of `closed`, which follows its last value store, so the new
    /// writer starts from that value; two callers race on one exchange and
    /// one wins. No store-load pair exists to fence: the exchange is the one
    /// access to the flag that decides.
    fn reopen(&self) -> bool {
        self.closed
            .compare_exchange(true, false, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

/// The read side of a latest-value reading. Create it with [`gauge()`].
///
/// `Clone`: every clone reads the same cell. A gauge is a reading the audio
/// code writes, never a control another thread sets.
///
/// ```
/// use tutti_rt_atomic_cell::AtomicWord;
/// use tutti_rt_gauge::gauge;
///
/// #[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
/// enum Level {
///     Quiet,
///     Loud,
/// }
///
/// let (mut writer, reduction) = gauge(Level::Quiet);
/// writer.set(Level::Loud);
/// assert_eq!(reduction.get(), Level::Loud);
/// writer.set(Level::Quiet); // a level moves both ways
/// assert_eq!(reduction.clone().get(), Level::Quiet);
/// ```
pub struct Gauge<U: AtomicWord> {
    cell: Arc<Shared>,
    _reading: PhantomData<fn() -> U>,
}

impl<U: AtomicWord> Clone for Gauge<U> {
    fn clone(&self) -> Self {
        Self {
            cell: Arc::clone(&self.cell),
            _reading: PhantomData,
        }
    }
}

impl<U: AtomicWord> Gauge<U> {
    /// Returns the latest value written, or the initial one if none was. Does
    /// not allocate, lock or wait.
    ///
    /// # Panics
    ///
    /// Only for an impl that breaks the [`AtomicWord`] contract: the cell holds
    /// only words that `gauge` and `set` checked decode.
    #[inline]
    #[must_use]
    pub fn get(&self) -> U {
        U::from_word(self.cell.word(0).load(Ordering::Acquire))
            .expect("a gauge holds only words its `to_word` wrote, which `from_word` decodes")
    }

    /// Returns `true` if no writer is attached: the value read is the last one
    /// written, final until a [`reopen`](Self::reopen).
    #[inline]
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.cell.is_closed()
    }

    /// Returns a new writer for the cell once the previous one has dropped, and
    /// `None` while one is live (the cell is not [closed](Self::is_closed)), so
    /// there is exactly one writer at a time; of two concurrent calls on a
    /// closed cell exactly one gets `Some`. The reading holds the last value
    /// written: it does not reset. Call it on a control thread.
    ///
    /// A reader that saw the cell closed has not seen it for good: a reopened
    /// cell is open again, and closes again when the new writer drops.
    ///
    /// ```
    /// use tutti_rt_atomic_cell::AtomicWord;
    /// use tutti_rt_gauge::gauge;
    ///
    /// #[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
    /// enum Level {
    ///     Quiet,
    ///     Loud,
    /// }
    ///
    /// let (mut writer, level) = gauge(Level::Quiet);
    /// writer.set(Level::Loud);
    /// assert!(level.reopen().is_none()); // the writer is live
    /// drop(writer);
    /// let mut again = level.reopen().expect("the writer dropped");
    /// assert_eq!(level.get(), Level::Loud); // the last value stays
    /// again.set(Level::Quiet);
    /// assert_eq!(level.get(), Level::Quiet);
    /// ```
    pub fn reopen(&self) -> Option<GaugeWriter<U>> {
        self.cell.reopen().then(|| GaugeWriter {
            _control: ControlDrop::new(),
            cell: Arc::clone(&self.cell),
            _reading: PhantomData,
        })
    }
}

/// The writer of a [`Gauge`]; there is one per gauge. Move it to the audio
/// thread. [`set`](Self::set) takes `&mut self`.
#[must_use]
pub struct GaugeWriter<U: AtomicWord> {
    _control: ControlDrop<Self>,
    cell: Arc<Shared>,
    _reading: PhantomData<fn(U)>,
}

impl<U: AtomicWord> GaugeWriter<U> {
    /// Replaces the reading. Does not allocate, lock or wait. Takes `&mut self`:
    /// the one writer is not shared.
    ///
    /// # Panics
    ///
    /// When `U`'s [`AtomicWord`] impl does not decode its own encoding.
    #[inline]
    #[track_caller]
    pub fn set(&mut self, value: U) {
        self.cell.word(0).store(encode(value), Ordering::Release);
    }
}

impl<U: AtomicWord> Drop for GaugeWriter<U> {
    fn drop(&mut self) {
        self.cell.close();
    }
}

/// Creates a gauge holding `initial` and returns its writer and its reader.
///
/// Allocates; call it on a control thread, then move the writer to the audio
/// thread.
///
/// # Panics
///
/// When `U`'s [`AtomicWord`] impl does not decode its own encoding.
///
/// # Examples
///
/// ```
/// use tutti_rt_gauge::gauge;
///
/// let (mut writer, peak) = gauge([0_u32, 0]); // a pair is an `AtomicWord`
/// writer.set([7, 9]); // on the audio thread
/// assert_eq!(peak.get(), [7, 9]); // on any thread
/// ```
#[must_use = "the writer is the only way to set the reading"]
#[track_caller]
pub fn gauge<U: AtomicWord>(initial: U) -> (GaugeWriter<U>, Gauge<U>) {
    let cell = Shared::new(encode(initial), 0);
    (
        GaugeWriter {
            _control: ControlDrop::new(),
            cell: Arc::clone(&cell),
            _reading: PhantomData,
        },
        Gauge {
            cell,
            _reading: PhantomData,
        },
    )
}

/// The read side of a cumulative count. It only grows. Create it with
/// [`counter()`]; `U` is `u64` or any type that implements [`Count`].
///
/// `Clone`: every clone reads the same cell. Nothing resets on read, so a
/// reader that wants a delta keeps the last value it saw
/// ([`take_since`](Self::take_since)).
///
/// A count orders nothing else: reading a total says nothing about other memory
/// the writer touched before it. Only the writer's drop is ordered, so after
/// [`is_closed`](Self::is_closed) the totals are final. A value that tells a
/// reader other data is ready, such as "this may now be freed", is a [`Gauge`],
/// whose `Release` set pairs with its `Acquire` read.
///
/// ```
/// use tutti_rt_gauge::counter;
///
/// let (mut writer, lost) = counter::<u64>();
/// writer.add(2);
/// writer.add(3);
/// assert_eq!(lost.get(), 5);
/// assert_eq!(lost.get(), 5); // a read takes nothing
/// ```
///
/// The writer is one: two threads cannot share it to add.
///
/// ```compile_fail,E0499
/// let (mut writer, _lost) = tutti_rt_gauge::counter::<u64>();
/// std::thread::scope(|s| {
///     s.spawn(|| writer.add(1));
///     s.spawn(|| writer.add(1));
/// });
/// ```
pub struct Counter<U: Count> {
    cell: Arc<Shared>,
    _count: PhantomData<fn() -> U>,
}

impl<U: Count> Clone for Counter<U> {
    fn clone(&self) -> Self {
        Self {
            cell: Arc::clone(&self.cell),
            _count: PhantomData,
        }
    }
}

impl<U: Count> Counter<U> {
    /// Returns the total counted so far. No total is ever less than in an
    /// earlier `get`. Does not allocate, lock or wait: one load per word.
    ///
    /// Each word is read on its own, in order, so a read that races the
    /// writer may pair word 0 from before an `add` with a later word from
    /// after it. Every word is a real total of its own tally; none is torn.
    /// `get` does not load the `closed` flag: a reader that wants the final
    /// total reads [`is_closed`](Self::is_closed) first, and once that is
    /// `true` the `get` that follows reads every tally whole (the writer's
    /// last store precedes its `Release` store of `closed`).
    #[inline]
    #[must_use]
    pub fn get(&self) -> U {
        let mut words = U::Words::zeroed();
        for (i, word) in words.as_mut_slice().iter_mut().enumerate() {
            *word = self.cell.word(i).load(Ordering::Acquire);
        }
        U::from_words(words)
    }

    /// Returns how much the counter has grown since the last call that used
    /// `seen`, and stores the new total in `seen`.
    ///
    /// Start with `seen` at zero. Each reader keeps its own `seen`, so the
    /// counter itself is not reset by reading. Each total is the difference on
    /// its own, `0` where `seen` is ahead (a baseline from another counter).
    /// Does not wait, as [`get`](Self::get).
    ///
    /// ```
    /// use tutti_rt_gauge::counter;
    ///
    /// let (mut writer, lost) = counter::<u64>();
    /// let mut seen = 0;
    /// writer.add(2);
    /// assert_eq!(lost.take_since(&mut seen), 2);
    /// writer.add(3);
    /// assert_eq!(lost.take_since(&mut seen), 3);
    /// assert_eq!(lost.take_since(&mut seen), 0);
    /// assert_eq!(lost.get(), 5); // the total is untouched
    /// ```
    #[inline]
    pub fn take_since(&self, seen: &mut U) -> U {
        let now = self.get().to_words();
        let mut since = now;
        for (d, s) in since
            .as_mut_slice()
            .iter_mut()
            .zip(seen.to_words().as_slice())
        {
            *d = d.saturating_sub(*s);
        }
        *seen = U::from_words(now);
        U::from_words(since)
    }

    /// Returns `true` if the writer is gone: the total read is final until a
    /// [`reopen`](Self::reopen). A `get` after this returns `true` reads every
    /// total the writer wrote; a `get` before it may read mid-run.
    #[inline]
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.cell.is_closed()
    }

    /// Returns a new writer for the cell once the previous one has dropped, and
    /// `None` while one is live, so there is exactly one writer at a time; of
    /// two concurrent calls on a closed cell exactly one gets `Some`. The total
    /// carries on from where the last writer left it. Call it on a control
    /// thread.
    ///
    /// ```
    /// use tutti_rt_gauge::counter;
    ///
    /// let (mut writer, lost) = counter::<u64>();
    /// writer.add(2);
    /// assert!(lost.reopen().is_none()); // the writer is live
    /// drop(writer);
    /// let mut again = lost.reopen().expect("the writer dropped");
    /// again.add(3);
    /// assert_eq!(lost.get(), 5);
    /// ```
    pub fn reopen(&self) -> Option<CounterWriter<U>> {
        self.cell.reopen().then(|| CounterWriter {
            _control: ControlDrop::new(),
            cell: Arc::clone(&self.cell),
            _count: PhantomData,
        })
    }
}

/// The writer of a [`Counter`]; there is one per counter. Move it to the audio
/// thread. [`add`](Self::add) takes `&mut self`.
#[must_use]
pub struct CounterWriter<U: Count> {
    _control: ControlDrop<Self>,
    cell: Arc<Shared>,
    _count: PhantomData<fn(U)>,
}

impl<U: Count> CounterWriter<U> {
    /// Adds `by` to the total, each total saturating at `u64::MAX` on its own.
    /// Does not allocate, lock or wait. Takes `&mut self`, so the read-then-store
    /// of a word has no second writer to race and no add is lost.
    #[inline]
    pub fn add(&mut self, by: U) {
        let by = by.to_words();
        for (i, add) in by.as_slice().iter().enumerate() {
            let word = self.cell.word(i);
            let total = word.load(Ordering::Relaxed).saturating_add(*add);
            // Relaxed: this word's coherence order keeps each tally monotonic
            // for a reader, and the `Release` store of `closed` in the drop
            // publishes every word to a reader that saw it closed.
            word.store(total, Ordering::Relaxed);
        }
    }
}

impl<U: Count> Drop for CounterWriter<U> {
    fn drop(&mut self) {
        self.cell.close();
    }
}

/// Creates a counter at zero and returns its writer and its reader.
///
/// Allocates; call it on a control thread, then move the writer to the audio
/// thread.
///
/// # Examples
///
/// ```
/// use tutti_rt_gauge::counter;
///
/// let (mut writer, dropped) = counter::<u64>();
/// writer.add(2); // on the audio thread
/// writer.add(3);
/// assert_eq!(dropped.get(), 5); // on any thread
/// ```
#[must_use = "the writer is the only way to count"]
pub fn counter<U: Count>() -> (CounterWriter<U>, Counter<U>) {
    let cell = Shared::new(0, <U::Words as Words>::LEN - 1);
    (
        CounterWriter {
            _control: ControlDrop::new(),
            cell: Arc::clone(&cell),
            _count: PhantomData,
        },
        Counter {
            cell,
            _count: PhantomData,
        },
    )
}

impl<U: AtomicWord> std::fmt::Debug for GaugeWriter<U> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GaugeWriter").finish_non_exhaustive()
    }
}

impl<U: Count> std::fmt::Debug for CounterWriter<U> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CounterWriter").finish_non_exhaustive()
    }
}

impl<U: AtomicWord> std::fmt::Debug for Gauge<U> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gauge")
            .field("closed", &self.is_closed())
            .finish_non_exhaustive()
    }
}

impl<U: Count> std::fmt::Debug for Counter<U> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Counter")
            .field("closed", &self.is_closed())
            .finish_non_exhaustive()
    }
}

#[cfg(all(test, not(loom)))]
mod tests;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
