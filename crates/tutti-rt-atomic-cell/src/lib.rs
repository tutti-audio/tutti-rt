//! Store a small value in a single atomic word.
//!
//! An [`AtomicCell<T>`] holds any `T: AtomicWord`, a type that converts to and
//! from a `u64`, such as a fieldless enum (`#[derive(AtomicWord)]`) or a pair of
//! `u32`. A thread that stores a value and a thread that loads it never see half
//! of an update: a `load` returns a value that one `store` wrote, never fields
//! of two. The crate also defines [`Count`], the trait a counter uses to hold a
//! count made of one or more `u64` totals.
//!
//! The crate is `no_std` and never allocates, so a crate of value types can
//! implement [`AtomicWord`] and [`Count`] for its own types without std.
//! `AtomicWord` is implemented here for `()` and `[u32; 2]`. A bare number is a
//! std atomic (`AtomicU64`, `AtomicBool`), or the `atomic_float` crate's for a
//! float.
//!
//! Two terms recur in these crates. The **audio thread** is the thread a sound
//! driver calls to fill each buffer. It has a deadline of a few milliseconds, so
//! code that runs on it must not allocate, free memory, take a lock or wait for
//! another thread. A **control thread** is any other thread (a UI thread, a
//! setup thread): it may do all of those. A **block** is one call of the audio
//! callback.
//!
//! # Examples
//!
//! ```
//! use std::sync::Arc;
//! use tutti_rt_atomic_cell::{AtomicCell, AtomicWord};
//!
//! #[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
//! enum Mode {
//!     Off,
//!     On,
//! }
//!
//! let mode = Arc::new(AtomicCell::new(Mode::Off));
//! let audio = std::thread::spawn({
//!     let mode = Arc::clone(&mode);
//!     move || {
//!         // The audio thread reads it once per block.
//!         while mode.load() == Mode::Off {
//!             std::thread::yield_now();
//!         }
//!         mode.load()
//!     }
//! });
//!
//! mode.store(Mode::On);
//! assert_eq!(audio.join().unwrap(), Mode::On);
//! ```

#![cfg_attr(not(any(test, loom)), no_std)]
#![forbid(unsafe_code)]

mod sync;

use crate::sync::{AtomicU64, Ordering};

pub use tutti_rt_atomic_cell_derive::AtomicWord;

// The derive names `::tutti_rt_atomic_cell`; this alias resolves it inside the
// crate, for its own tests.
#[cfg(test)]
extern crate self as tutti_rt_atomic_cell;

/// A value stored in one atomic word by its encoding.
///
/// `to_word` and `from_word` are pure and deterministic, so `from_word(to_word(v))`
/// is `Some(v)` every time, for every `v`. A word no value encodes
/// reads `None`; an [`AtomicCell`] never holds one, because only `to_word` writes
/// it. `#[derive(AtomicWord)]` writes this for a fieldless enum: the word is the
/// variant's discriminant (explicit discriminants are kept), and a word that is no
/// variant's discriminant decodes to `None`.
///
/// ```
/// use tutti_rt_atomic_cell::AtomicWord;
///
/// #[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
/// enum Rate { Slow = 1, Fast = 4 }
///
/// assert_eq!(Rate::Fast.to_word(), 4);
/// assert_eq!(Rate::from_word(1), Some(Rate::Slow));
/// assert_eq!(Rate::from_word(2), None);
/// ```
///
/// A type that is not a fieldless enum does not derive it:
///
/// ```compile_fail
/// use tutti_rt_atomic_cell::AtomicWord;
///
/// #[derive(Clone, Copy, AtomicWord)]
/// struct Pair { a: u8 }
/// ```
///
/// ```compile_fail
/// use tutti_rt_atomic_cell::AtomicWord;
///
/// #[derive(Clone, Copy, AtomicWord)]
/// enum Mode { Off, On(u8) }
/// ```
pub trait AtomicWord: Copy {
    /// The word that encodes `self`.
    fn to_word(self) -> u64;

    /// The value `word` encodes, or `None` for a word no value encodes.
    fn from_word(word: u64) -> Option<Self>;
}

/// A value of type `T` stored in a single atomic word.
///
/// `store` and `load` do not allocate, lock or wait, and `load` returns a value
/// that some `store` wrote, never a mix of two. A `store` is one `Release`
/// store, a `load` one `Acquire` load and a `swap` one `AcqRel` exchange. A
/// `load` that sees a `store` returns the whole value that `store` wrote.
///
/// `load` is total. Every write goes through [`AtomicWord::to_word`], and `new`
/// and `store` assert (on the control side, naming the type) that the word they
/// are about to store decodes, so the cell never holds a word `from_word`
/// refuses and `load` has no failing path to handle on the audio thread.
///
/// ```
/// use tutti_rt_atomic_cell::{AtomicCell, AtomicWord};
///
/// #[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
/// enum Mode { Off, On }
///
/// let mode = AtomicCell::new(Mode::Off);
/// mode.store(Mode::On);
/// assert_eq!(mode.load(), Mode::On);
/// ```
pub struct AtomicCell<T> {
    word: AtomicU64,
    _value: core::marker::PhantomData<fn() -> T>,
}

impl<T: AtomicWord> AtomicCell<T> {
    /// The word `value` encodes.
    ///
    /// # Panics
    ///
    /// When `T`'s `from_word` refuses its own `to_word`: a broken
    /// [`AtomicWord`] impl, named at the write, never at a read.
    #[track_caller]
    fn encode(value: T) -> u64 {
        let word = value.to_word();
        assert!(
            T::from_word(word).is_some(),
            "{}'s `from_word` refuses the word its `to_word` wrote",
            core::any::type_name::<T>()
        );
        word
    }

    /// Creates a cell holding `value`.
    ///
    /// # Panics
    ///
    /// When `T`'s [`AtomicWord`] impl does not decode its own encoding.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_atomic_cell::AtomicCell;
    ///
    /// let cell = AtomicCell::new([1_u32, 2]);
    /// assert_eq!(cell.load(), [1, 2]);
    /// ```
    #[must_use]
    #[track_caller]
    pub fn new(value: T) -> Self {
        Self {
            word: AtomicU64::new(Self::encode(value)),
            _value: core::marker::PhantomData,
        }
    }

    /// Replaces the value. Does not allocate, lock or wait.
    ///
    /// # Panics
    ///
    /// When `T`'s [`AtomicWord`] impl does not decode its own encoding.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_atomic_cell::AtomicCell;
    ///
    /// let cell = AtomicCell::new([0_u32, 0]);
    /// cell.store([3, 4]);
    /// assert_eq!(cell.load(), [3, 4]);
    /// ```
    #[inline]
    #[track_caller]
    pub fn store(&self, value: T) {
        self.word.store(Self::encode(value), Ordering::Release);
    }

    /// Stores `value` and returns the value it replaced, as one atomic step.
    ///
    /// No `store` from another thread can fall between the read and the write,
    /// so a thread that swaps in an "empty" value sees every value stored
    /// before the swap and loses none. Does not allocate, lock or wait.
    ///
    /// # Panics
    ///
    /// When `T`'s [`AtomicWord`] impl does not decode its own encoding.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_atomic_cell::{AtomicCell, AtomicWord};
    ///
    /// #[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
    /// enum Mode { Off, On }
    ///
    /// let mode = AtomicCell::new(Mode::On);
    /// assert_eq!(mode.swap(Mode::Off), Mode::On);
    /// assert_eq!(mode.load(), Mode::Off);
    /// ```
    #[inline]
    #[track_caller]
    pub fn swap(&self, value: T) -> T {
        Self::decode(self.word.swap(Self::encode(value), Ordering::AcqRel))
    }

    /// Returns the value as one `store` left it. Does not allocate, lock or
    /// wait.
    ///
    /// # Panics
    ///
    /// Only for an impl that breaks the [`AtomicWord`] contract: the cell holds
    /// only words that `new` or `store` checked decode, so an impl that stops
    /// decoding its own word panics here, at the read.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_atomic_cell::AtomicCell;
    ///
    /// assert_eq!(AtomicCell::new(()).load(), ());
    /// ```
    #[inline]
    pub fn load(&self) -> T {
        Self::decode(self.word.load(Ordering::Acquire))
    }

    /// The value `word` encodes: the cell holds only words `encode` checked.
    #[inline]
    fn decode(word: u64) -> T {
        T::from_word(word)
            .expect("an AtomicCell holds only words its `to_word` wrote, which `from_word` decodes")
    }
}

/// The unit value, encoded as the word `0`. An `AtomicCell<()>` stores nothing;
/// it is useful as a placeholder where a generic parameter wants an
/// `AtomicWord`.
impl AtomicWord for () {
    fn to_word(self) -> u64 {
        0
    }

    fn from_word(word: u64) -> Option<Self> {
        (word == 0).then_some(())
    }
}

/// The first element in the low half of the word, the second in the high half:
/// a pair stored whole, so a load never pairs one store's first with another's
/// second.
impl AtomicWord for [u32; 2] {
    fn to_word(self) -> u64 {
        u64::from(self[0]) | u64::from(self[1]) << 32
    }

    fn from_word(word: u64) -> Option<Self> {
        // Each `as u32` keeps its half's 32 bits: the truncation is the decode.
        Some([word as u32, (word >> 32) as u32])
    }
}

impl<T: AtomicWord + core::fmt::Debug> core::fmt::Debug for AtomicCell<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("AtomicCell").field(&self.load()).finish()
    }
}

#[cfg(all(test, not(loom)))]
mod tests;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

/// The array type `[u64; N]` (with `N >= 1`) that holds a [`Count`]'s totals.
///
/// You cannot implement this trait; it exists so that `Count::Words` can be
/// named.
pub trait Words: words::Sealed + Copy {
    /// The number of totals: `N`, a compile error when `N` is 0.
    const LEN: usize;
    /// All totals zero.
    fn zeroed() -> Self;
    /// The totals as a slice of `LEN` words.
    fn as_slice(&self) -> &[u64];
    /// The totals as a mutable slice of `LEN` words.
    fn as_mut_slice(&mut self) -> &mut [u64];
}

mod words {
    pub trait Sealed {}
    impl<const N: usize> Sealed for [u64; N] {}
}

impl<const N: usize> Words for [u64; N] {
    const LEN: usize = {
        assert!(N >= 1, "a count has at least one tally");
        N
    };
    #[inline]
    fn zeroed() -> Self {
        [0; N]
    }
    #[inline]
    fn as_slice(&self) -> &[u64] {
        self
    }
    #[inline]
    fn as_mut_slice(&mut self) -> &mut [u64] {
        self
    }
}

/// A count made of one or more `u64` totals, so that an atomic counter can
/// store it.
///
/// [`to_words`](Self::to_words) splits the value into its totals and
/// [`from_words`](Self::from_words) rebuilds it, so
/// `from_words(u.to_words()) == u`. A counter keeps one atomic per total and
/// adds each total separately, saturating it at `u64::MAX`, so a carry never
/// crosses from one total to the next. The `tutti-rt-gauge` crate's `Counter`
/// and `Tally` hold a `Count`.
///
/// Each total only grows. A reader that runs at the same time as an add may see
/// the first total from before the add and the second from after it. If your
/// totals must agree at one instant, do not use `Count`.
///
/// Implement it for a newtype to get a typed counter (`Counter<Dropped>`)
/// rather than a bare number. It is implemented for `u64`.
///
/// # Examples
///
/// ```
/// use tutti_rt_atomic_cell::Count;
///
/// #[derive(Clone, Copy, Debug, PartialEq)]
/// struct Dropped(u64);
///
/// impl Count for Dropped {
///     type Words = [u64; 1];
///     fn to_words(self) -> [u64; 1] {
///         [self.0]
///     }
///     fn from_words([total]: [u64; 1]) -> Self {
///         Dropped(total)
///     }
/// }
///
/// assert_eq!(Dropped::from_words(Dropped(7).to_words()), Dropped(7));
/// ```
pub trait Count: Copy + Send + 'static {
    /// The totals: `[u64; N]`, one word per total.
    type Words: Words;
    /// Returns the value as its totals.
    fn to_words(self) -> Self::Words;
    /// Returns the value whose totals `to_words` returned.
    fn from_words(words: Self::Words) -> Self;
}

/// A bare `u64` is a count of one total.
impl Count for u64 {
    type Words = [u64; 1];
    #[inline]
    fn to_words(self) -> [u64; 1] {
        [self]
    }
    #[inline]
    fn from_words([count]: [u64; 1]) -> Self {
        count
    }
}
