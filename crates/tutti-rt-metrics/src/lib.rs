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
//! - A [`SharedCounter<U>`] is a counter that many threads can add to ([`SharedCounter::new`]):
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
//! its last handle is dropped, and freeing allocates; with the `std` feature a debug build
//! panics if a writer is dropped inside a `RealtimeScope`.
//!
//! # Features and `no_std`
//!
//! - `std` (on by default): the writers carry a `tutti_rt_scope::ControlDrop`, the debug
//!   check that a writer is not dropped inside an audio block. That check needs thread-local
//!   storage, so it needs std.
//! - `rtsan`: forwards to `tutti-rt-scope`'s feature of that name; it needs `std`.
//!
//! Without `std` the crate is `#![no_std]` and needs only `alloc` (the cell is an
//! `alloc::sync::Arc`). Every item is available (`Gauge`, `GaugeWriter`, `Counter`,
//! `CounterWriter`, `SharedCounter`, `Count`, `Words`, `NoUninit`); the writers have no
//! `ControlDrop` field, so dropping one inside an audio block is not checked.
//!
//! The cell knows no reading: `U` is whatever the owner of the measurement
//! defines. A gauge's `U` is a [`NoUninit`] type that is stored whole in one atomic word
//! (see "A gauge's value" below). A counter's is a [`Count`], which `u64` implements.
//!
//! # A gauge's value
//!
//! A gauge stores its `U` in an [`atomic::Atomic<U>`](atomic::Atomic), so `U` must be
//! 1, 2, 4 or 8 bytes, aligned to its size, with no padding: a `#[repr(transparent)]`
//! wrapper of a number, a `#[repr(u8)]` fieldless enum, or a `#[repr(C, align(8))]` pair of
//! `u32`. Any other `U` would take one of that crate's global spin locks, which the audio
//! thread must never wait on, so [`gauge()`] refuses it when it is compiled. Derive
//! [`NoUninit`] (it refuses padding the same way; it needs the `bytemuck` crate, with its
//! `derive` feature, in your dependencies). `()` is not a gauge value: it has no bytes.
//!
//! Loom does not model `Atomic`, so under `--cfg loom` the value's bytes travel in a loom
//! atomic word instead and the model explores them like any other word.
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
//! use tutti_rt_metrics::{NoUninit, counter, gauge};
//!
//! #[derive(Clone, Copy, Debug, PartialEq, NoUninit)]
//! #[repr(u8)]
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

//!
//! It needs native 64-bit atomics and refuses to build for a target without them.
#![forbid(unsafe_code)]
#![cfg_attr(not(feature = "std"), no_std)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-rt-metrics needs native 64-bit atomics: a counter or a gauge is written by one \
     thread and read by others, without tearing or a lock. A value that one thread keeps \
     needs no such cell: use its own type, such as tutti-units' Losses or Samples with that \
     crate's metrics feature off."
);

extern crate alloc;

// Tests, and the loom model's value table (`sync::Value`), use std even when the
// `std` feature is off.
#[cfg(all(any(test, loom), not(feature = "std")))]
extern crate std;

use core::marker::PhantomData;

mod count;
mod shared_counter;
mod sync;
pub use bytemuck::NoUninit;
pub use count::{Count, Words};
pub use shared_counter::SharedCounter;

use alloc::boxed::Box;
use atomic::Atomic;
use sync::{Arc, AtomicBool, AtomicU64, Ordering, Value};
#[cfg(feature = "std")]
use tutti_rt_scope::ControlDrop;

/// A [`Count`] of no totals is refused when its counter or shared counter is built, at
/// compile time.
///
/// ```compile_fail,E0080
/// use tutti_rt_metrics::Count;
/// use tutti_rt_metrics::counter;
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
/// A shared counter refuses it the same way.
///
/// ```compile_fail,E0080
/// use tutti_rt_metrics::Count;
/// use tutti_rt_metrics::SharedCounter;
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
/// let _ = SharedCounter::<ZeroCount>::new();
/// ```
#[cfg(doctest)]
struct NoTotals;

/// The writer's gone flag, which both shapes' cells carry.
#[derive(Debug)]
struct Closed(AtomicBool);

impl Closed {
    /// Raises the flag. The `Release` store follows the writer's last
    /// value store, so a reader that sees it closed sees every value written.
    #[inline]
    fn close(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Whether the writer has dropped. Read before the value, so a closed
    /// cell is read at its last value.
    #[inline]
    fn is_closed(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    /// Takes the writer's place if it has dropped: one exchange from closed to
    /// open. The `Acquire` side pairs with the dropping writer's `Release`
    /// store of the flag, which follows its last value store, so the new
    /// writer starts from that value; two callers race on one exchange and
    /// one wins. No store-load pair exists to fence: the exchange is the one
    /// access to the flag that decides.
    fn reopen(&self) -> bool {
        self.0
            .compare_exchange(true, false, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
}

/// A counter's cell: its words and the writer's gone flag.
#[derive(Debug)]
struct Shared {
    /// Word 0 of the value: a counter's first total.
    value: AtomicU64,
    /// A counter's totals after the first; empty for a one-word count.
    /// Allocated once, with the cell.
    rest: Box<[AtomicU64]>,
    closed: Closed,
}

impl Shared {
    fn new(extra_words: usize) -> Arc<Self> {
        Arc::new(Self {
            value: AtomicU64::new(0),
            rest: (0..extra_words).map(|_| AtomicU64::new(0)).collect(),
            closed: Closed(AtomicBool::new(false)),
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
}

/// A gauge's cell: its value and the writer's gone flag.
struct GaugeCell<U: NoUninit> {
    value: Value<U>,
    closed: Closed,
}

impl<U: NoUninit> GaugeCell<U> {
    /// A cell holding `initial`, open. Refuses at compile time a `U` that is not
    /// lock-free in `Atomic`.
    fn new(initial: U) -> Arc<Self> {
        const {
            assert!(
                Atomic::<U>::is_lock_free(),
                "a gauge's value must be 1, 2, 4 or 8 bytes, aligned to its size (add `#[repr(transparent)]`, `#[repr(u8)]` or `#[repr(C, align(8))]`)"
            );
        }
        Arc::new(Self {
            value: Value::new(initial),
            closed: Closed(AtomicBool::new(false)),
        })
    }
}

/// The read side of a latest-value reading. Create it with [`gauge()`].
///
/// `Clone`: every clone reads the same cell. A gauge is a reading the audio
/// code writes, never a control another thread sets.
///
/// ```
/// use tutti_rt_metrics::{NoUninit, gauge};
///
/// #[derive(Clone, Copy, Debug, PartialEq, NoUninit)]
/// #[repr(u8)]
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
pub struct Gauge<U: NoUninit> {
    cell: Arc<GaugeCell<U>>,
    _reading: PhantomData<fn() -> U>,
}

impl<U: NoUninit> Clone for Gauge<U> {
    fn clone(&self) -> Self {
        Self {
            cell: Arc::clone(&self.cell),
            _reading: PhantomData,
        }
    }
}

impl<U: NoUninit> Gauge<U> {
    /// Returns the latest value written, or the initial one if none was. Does
    /// not allocate, lock or wait.
    #[inline]
    #[must_use]
    pub fn get(&self) -> U {
        self.cell.value.load(Ordering::Acquire)
    }

    /// Returns `true` if no writer is attached: the value read is the last one
    /// written, final until a [`reopen`](Self::reopen).
    #[inline]
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.cell.closed.is_closed()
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
    /// use tutti_rt_metrics::{NoUninit, gauge};
    ///
    /// #[derive(Clone, Copy, Debug, PartialEq, NoUninit)]
    /// #[repr(u8)]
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
        self.cell.closed.reopen().then(|| GaugeWriter {
            #[cfg(feature = "std")]
            _control: ControlDrop::new(),
            cell: Arc::clone(&self.cell),
            _reading: PhantomData,
        })
    }
}

/// The writer of a [`Gauge`]; there is one per gauge. Move it to the audio
/// thread. [`set`](Self::set) takes `&mut self`.
#[must_use]
pub struct GaugeWriter<U: NoUninit> {
    #[cfg(feature = "std")]
    _control: ControlDrop<Self>,
    cell: Arc<GaugeCell<U>>,
    _reading: PhantomData<fn(U)>,
}

impl<U: NoUninit> GaugeWriter<U> {
    /// Replaces the reading. Does not allocate, lock or wait. Takes `&mut self`:
    /// the one writer is not shared.
    ///
    #[inline]
    pub fn set(&mut self, value: U) {
        self.cell.value.store(value, Ordering::Release);
    }
}

impl<U: NoUninit> Drop for GaugeWriter<U> {
    fn drop(&mut self) {
        self.cell.closed.close();
    }
}

/// Creates a gauge holding `initial` and returns its writer and its reader.
///
/// Allocates; call it on a control thread, then move the writer to the audio
/// thread.
///
/// A `U` that `Atomic` could not store without a lock is a compile error (see the
/// crate docs, "A gauge's value"):
///
/// ```compile_fail,E0080
/// let _ = tutti_rt_metrics::gauge([0_u64; 2]); // 16 bytes
/// ```
///
/// # Examples
///
/// ```
/// use tutti_rt_metrics::gauge;
///
/// let (mut writer, peak) = gauge(0.0_f32);
/// writer.set(0.5); // on the audio thread
/// assert_eq!(peak.get(), 0.5); // on any thread
/// ```
#[must_use = "the writer is the only way to set the reading"]
pub fn gauge<U: NoUninit>(initial: U) -> (GaugeWriter<U>, Gauge<U>) {
    let cell = GaugeCell::new(initial);
    (
        GaugeWriter {
            #[cfg(feature = "std")]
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
/// use tutti_rt_metrics::counter;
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
/// let (mut writer, _lost) = tutti_rt_metrics::counter::<u64>();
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
    /// after it. Every word is a real total of its own total; none is torn.
    /// `get` does not load the `closed` flag: a reader that wants the final
    /// total reads [`is_closed`](Self::is_closed) first, and once that is
    /// `true` the `get` that follows reads every total whole (the writer's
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
    /// use tutti_rt_metrics::counter;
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
        self.cell.closed.is_closed()
    }

    /// Returns a new writer for the cell once the previous one has dropped, and
    /// `None` while one is live, so there is exactly one writer at a time; of
    /// two concurrent calls on a closed cell exactly one gets `Some`. The total
    /// carries on from where the last writer left it. Call it on a control
    /// thread.
    ///
    /// ```
    /// use tutti_rt_metrics::counter;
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
        self.cell.closed.reopen().then(|| CounterWriter {
            #[cfg(feature = "std")]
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
    #[cfg(feature = "std")]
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
            // Relaxed: this word's coherence order keeps each total monotonic
            // for a reader, and the `Release` store of `closed` in the drop
            // publishes every word to a reader that saw it closed.
            word.store(total, Ordering::Relaxed);
        }
    }
}

impl<U: Count> Drop for CounterWriter<U> {
    fn drop(&mut self) {
        self.cell.closed.close();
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
/// use tutti_rt_metrics::counter;
///
/// let (mut writer, dropped) = counter::<u64>();
/// writer.add(2); // on the audio thread
/// writer.add(3);
/// assert_eq!(dropped.get(), 5); // on any thread
/// ```
#[must_use = "the writer is the only way to count"]
pub fn counter<U: Count>() -> (CounterWriter<U>, Counter<U>) {
    let cell = Shared::new(<U::Words as Words>::LEN - 1);
    (
        CounterWriter {
            #[cfg(feature = "std")]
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

impl<U: NoUninit> core::fmt::Debug for GaugeWriter<U> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("GaugeWriter").finish_non_exhaustive()
    }
}

impl<U: Count> core::fmt::Debug for CounterWriter<U> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CounterWriter").finish_non_exhaustive()
    }
}

impl<U: NoUninit> core::fmt::Debug for Gauge<U> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Gauge")
            .field("closed", &self.is_closed())
            .finish_non_exhaustive()
    }
}

impl<U: Count> core::fmt::Debug for Counter<U> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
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
