//! Read measurements out of your audio callback, such as a level or a count of dropped buffers.
//!
//! The *audio thread* is the thread a sound driver calls to fill each buffer. If it waits for a
//! lock and is late, you hear a click. So it cannot share a measurement behind a mutex.
//!
//! With this crate the audio thread writes a value and any other thread reads it. A write never
//! allocates, locks or waits, and a read never blocks the writer.
//!
//! # Examples
//!
//! A level and a count, written by one thread and read by another:
//!
//! ```
//! use std::thread;
//!
//! use tutti_rt_metrics::{NoUninit, counter, gauge};
//!
//! #[derive(Clone, Copy, Debug, PartialEq, NoUninit)]
//! #[bytemuck(crate = "tutti_rt_metrics::bytemuck")]
//! #[repr(u8)]
//! enum Level {
//!     Quiet,
//!     Loud,
//! }
//!
//! // Built once, on a control thread.
//! let (mut level_writer, level) = gauge(Level::Quiet);
//! let (mut dropped_writer, dropped) = counter::<u64>();
//!
//! // The audio thread writes.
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
//! // Writers are dropped on a control thread, once the audio thread is done.
//! drop(audio.join().unwrap());
//! assert!(level.is_closed() && dropped.is_closed());
//! assert_eq!(level.get(), Level::Loud); // the latest value
//! assert_eq!(dropped.get(), 8); // the total
//! ```
//!
//! A *control thread* is any thread but the audio thread, such as your UI thread.
//!
//! # Which type should you use?
//!
//! - The latest value, such as a level meter: [`gauge()`], giving a [`GaugeWriter`] and a
//!   [`Gauge`].
//! - A total that only grows, written by one thread: [`counter()`], giving a [`CounterWriter`] and
//!   a [`Counter`].
//! - A total that several threads add to: [`shared_counter()`], giving a [`SharedCounterWriter`]
//!   and a [`SharedCounter`].
//!
//! A gauge replaces and a counter adds:
//!
//! ```
//! use tutti_rt_metrics::{counter, gauge};
//!
//! let (mut latest, gauge) = gauge(0_u64);
//! let (mut total, counter) = counter::<u64>();
//! for frames in [256, 128] {
//!     latest.set(frames);
//!     total.add(frames);
//! }
//! assert_eq!((gauge.get(), counter.get()), (128, 384));
//! ```
//!
//! A gauge's value is any small type with [`NoUninit`]; see [what a gauge can
//! hold](gauge()#what-a-gauge-can-hold). A counter's is a [`Count`], such as `u64`.
//!
//! # Memory ordering
//!
//! A [`Gauge`] can tell a reader that other data is ready. A counter cannot: reading a total tells
//! you nothing about other memory the writer touched.
//!
//! Precisely, `set` is a release store and `get` an acquire load. A counter's totals only grow, and
//! no reader sees one go backwards.
//!
//! # When the writer is gone
//!
//! `is_closed` returns `true` once the writer has been dropped, and the value is then final until
//! `reopen` makes a new writer. A reader that sees it closed sees every value the writer wrote.
//!
//! # Freeing
//!
//! Making a gauge or counter is the one allocation. Drop a writer on a control thread: the shared
//! value is freed with its last handle, and freeing is not allowed on the audio thread. With the
//! `std` feature, a debug build panics if a writer is dropped inside a `RealtimeScope`.
//!
//! # Re-exports
//!
//! [`bytemuck`] is re-exported for its [`NoUninit`], the trait a gauge value has. To derive it
//! without a `bytemuck` line in your `Cargo.toml`, add the `crate` attribute that the first example
//! shows.
//!
//! # Crate features
//!
//! - `std` (on by default): the debug check on dropping a writer, from `tutti-rt-scope`.
//! - `rtsan`: turns on the feature of that name in `tutti-rt-scope`; it needs `std`.
//!
//! Without `std` the crate is `no_std` with `alloc`, and every item is still there. It needs native
//! 64-bit atomics and does not build without them.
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
/// Its `NoUninit` is the trait a gauge value has.
pub use bytemuck;
pub use bytemuck::NoUninit;
pub use count::{Count, Words};
pub use shared_counter::{SharedCounter, SharedCounterWriter, shared_counter};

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
/// use tutti_rt_metrics::shared_counter;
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
/// let _ = shared_counter::<ZeroCount>();
/// ```
#[cfg(doctest)]
struct NoTotals;

/// How much each total of `now` is past `seen`, which becomes `now`.
#[inline]
fn since<U: Count>(now: U, seen: &mut U) -> U {
    let now = now.to_words();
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

/// The flag that says the writer is gone, in both kinds of cell.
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
// The value is an `atomic::Atomic<U>`. Loom does not model it, so under `--cfg loom` the bytes
// travel in a loom atomic word instead (`sync::Value`).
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

/// The reading side of a latest value. Create one with [`gauge()`].
///
/// Every clone reads the same value. A gauge carries a reading out of the audio code; it is not a
/// setting that another thread changes.
///
/// # Examples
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
    /// Returns the latest value written, or the initial one. It does not allocate, lock or wait.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::gauge;
    ///
    /// let (_writer, peak) = gauge(0.25_f32);
    /// assert_eq!(peak.get(), 0.25);
    /// ```
    #[inline]
    #[must_use]
    pub fn get(&self) -> U {
        self.cell.value.load(Ordering::Acquire)
    }

    /// Returns `true` if there is no writer, so the value is final until a
    /// [`reopen`](Self::reopen).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::gauge;
    ///
    /// let (writer, peak) = gauge(0_u32);
    /// assert!(!peak.is_closed());
    /// drop(writer);
    /// assert!(peak.is_closed());
    /// ```
    #[inline]
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.cell.closed.is_closed()
    }

    /// Returns a new writer if the last one has been dropped, or `None` while there is one.
    ///
    /// So there is exactly one writer at a time: of two calls made at once on a closed gauge,
    /// exactly one gets `Some`. The value stays as it was. Call it on a control thread.
    ///
    /// A gauge seen closed may open again, and closes again when the new writer is dropped.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::gauge;
    ///
    /// let (writer, level) = gauge(1_u32);
    /// assert!(level.reopen().is_none()); // the writer is still there
    /// drop(writer);
    /// let mut again = level.reopen().expect("the writer is gone");
    /// assert_eq!(level.get(), 1); // the last value stays
    /// again.set(2);
    /// assert_eq!(level.get(), 2);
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

/// The writing side of a [`Gauge`]. There is one per gauge.
///
/// Move it to the audio thread. [`set`](Self::set) takes `&mut self`.
#[must_use]
pub struct GaugeWriter<U: NoUninit> {
    #[cfg(feature = "std")]
    _control: ControlDrop<Self>,
    cell: Arc<GaugeCell<U>>,
    _reading: PhantomData<fn(U)>,
}

impl<U: NoUninit> GaugeWriter<U> {
    /// Replaces the value. It does not allocate, lock or wait.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::gauge;
    ///
    /// let (mut writer, level) = gauge(0_u32);
    /// writer.set(3);
    /// assert_eq!(level.get(), 3);
    /// ```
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

/// Creates a latest value holding `initial`, and returns its writer and its reader.
///
/// It allocates, so call it on a control thread and then move the writer to the audio thread.
///
/// # What a gauge can hold
///
/// `U` must fit one atomic word: 1, 2, 4 or 8 bytes, aligned to its size, with no padding. That is
/// a `#[repr(transparent)]` wrapper of a number, a `#[repr(u8)]` enum with no fields, or a
/// `#[repr(C, align(8))]` pair of `u32`.
///
/// Derive [`NoUninit`] on your own type. Without `bytemuck` in your dependencies, add
/// `#[bytemuck(crate = "tutti_rt_metrics::bytemuck")]` to the type. `()` has no bytes and is not a
/// gauge value.
///
/// Any other `U` would need one of the `atomic` crate's global spin locks, which the audio thread
/// must never wait on. So it does not compile:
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

/// The reading side of a total that only grows. Create one with [`counter()`].
///
/// `U` is `u64` or your own [`Count`]. Every clone reads the same total, and reading does not reset
/// it. A reader that wants the change since last time uses [`take_since`](Self::take_since).
///
/// # Examples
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
/// There is one writer, so two threads cannot share it:
///
/// ```compile_fail,E0499
/// let (mut writer, _lost) = tutti_rt_metrics::counter::<u64>();
/// std::thread::scope(|s| {
///     s.spawn(|| writer.add(1));
///     s.spawn(|| writer.add(1));
/// });
/// ```
///
/// # Memory ordering
///
/// A total says nothing about other memory the writer touched first. Only dropping the writer is
/// ordered, so once [`is_closed`](Self::is_closed) returns `true` the totals are final.
///
/// To tell a reader that other data is ready, such as "this may now be freed", use a [`Gauge`],
/// whose `Release` store pairs with its `Acquire` load.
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
    /// Returns the total so far. It does not allocate, lock or wait: it is one load per word.
    ///
    /// No total is ever less than an earlier `get` returned.
    ///
    /// # Totals with several words
    ///
    /// A [`Count`] can have several totals, each read on its own, in order. A read that overlaps an
    /// `add` may pair the first from before it with a later one from after it. None is torn.
    ///
    /// For the final totals, check [`is_closed`](Self::is_closed) first. Once it returns `true`,
    /// the `get` that follows reads every total in full: the writer's last store comes before its
    /// `Release` store of the closed flag.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::counter;
    ///
    /// let (mut writer, lost) = counter::<u64>();
    /// writer.add(4);
    /// drop(writer);
    /// assert!(lost.is_closed());
    /// assert_eq!(lost.get(), 4);
    /// ```
    #[inline]
    #[must_use]
    pub fn get(&self) -> U {
        let mut words = U::Words::zeroed();
        for (i, word) in words.as_mut_slice().iter_mut().enumerate() {
            *word = self.cell.word(i).load(Ordering::Acquire);
        }
        U::from_words(words)
    }

    /// Returns how much the total has grown since the last call with this `seen`, and updates
    /// `seen`.
    ///
    /// Start with `seen` at zero. Each reader keeps its own, so the total itself is not reset. A
    /// total where `seen` is ahead, such as one from another counter, gives 0. It does not wait.
    ///
    /// # Examples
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
        since(self.get(), seen)
    }

    /// Returns `true` if there is no writer, so the total is final until a
    /// [`reopen`](Self::reopen).
    ///
    /// A [`get`](Self::get) after this returns `true` reads every total the writer wrote. One made
    /// before it may read in the middle of the work.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::counter;
    ///
    /// let (writer, lost) = counter::<u64>();
    /// assert!(!lost.is_closed());
    /// drop(writer);
    /// assert!(lost.is_closed());
    /// ```
    #[inline]
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.cell.closed.is_closed()
    }

    /// Returns a new writer if the last one has been dropped, or `None` while there is one.
    ///
    /// So there is exactly one writer at a time: of two calls made at once on a closed counter,
    /// exactly one gets `Some`. The total carries on from where it was. Call it on a control
    /// thread.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::counter;
    ///
    /// let (mut writer, lost) = counter::<u64>();
    /// writer.add(2);
    /// assert!(lost.reopen().is_none()); // the writer is still there
    /// drop(writer);
    /// let mut again = lost.reopen().expect("the writer is gone");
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

/// The writing side of a [`Counter`]. There is one per counter.
///
/// Move it to the audio thread. [`add`](Self::add) takes `&mut self`.
#[must_use]
pub struct CounterWriter<U: Count> {
    #[cfg(feature = "std")]
    _control: ControlDrop<Self>,
    cell: Arc<Shared>,
    _count: PhantomData<fn(U)>,
}

impl<U: Count> CounterWriter<U> {
    /// Adds `by` to the total. It does not allocate, lock or wait.
    ///
    /// Each total stops at `u64::MAX` rather than wrapping. There is one writer, so no add is lost.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::counter;
    ///
    /// let (mut writer, lost) = counter::<u64>();
    /// writer.add(u64::MAX);
    /// writer.add(1);
    /// assert_eq!(lost.get(), u64::MAX);
    /// ```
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

/// Creates a total at zero, and returns its writer and its reader.
///
/// It allocates, so call it on a control thread and then move the writer to the audio thread.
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
