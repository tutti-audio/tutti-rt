//! [`AtomicCell`]: a value that is one word by its encoding (a mode, a switch
//! set, a pair of counts), stored whole in one atomic, and
//! `#[derive(AtomicWord)]`, the encoding of a fieldless enum. Also [`Count`],
//! the encoding of a value counted in tallies, which a counter holds.
//!
//! `no_std`, with no allocation: a crate of value types can implement
//! [`AtomicWord`] and [`Count`] for its own types without std.
//!
//! A cell is stored by its encoding: [`AtomicWord::to_word`] writes the word and
//! [`AtomicWord::from_word`] reads it back, so a load returns a value one store
//! wrote, never fields of two. A `loom` model
//! checks the shipped code.
//!
//! `AtomicWord` is implemented here for `()`, `bool`, the integers, `f32`, `f64`
//! and `[u32; 2]`; a crate implements it for its own types.
//!
//! # Example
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

/// One [`AtomicWord`] value in one atomic word: a control thread stores it, the
/// audio thread reads it once per block.
///
/// Wait-free on both sides, no allocation: a `store` is one `Release` store and a
/// `load` one `Acquire` load, and a `swap` one `AcqRel` exchange.
/// A store lands at once: the next `load` on any thread that observes the
/// store reads the new value, whole.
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

    /// A cell holding `value`.
    ///
    /// # Panics
    ///
    /// When `T`'s [`AtomicWord`] impl does not decode its own encoding.
    #[must_use]
    #[track_caller]
    pub fn new(value: T) -> Self {
        Self {
            word: AtomicU64::new(Self::encode(value)),
            _value: core::marker::PhantomData,
        }
    }

    /// Replaces the value. Wait-free.
    ///
    /// # Panics
    ///
    /// When `T`'s [`AtomicWord`] impl does not decode its own encoding.
    #[inline]
    #[track_caller]
    pub fn store(&self, value: T) {
        self.word.store(Self::encode(value), Ordering::Release);
    }

    /// Replaces the value and returns the one it replaced, in one atomic step:
    /// a store from another thread lands before or after it, never between the
    /// read and the write, so a taker that swaps in an empty value loses no
    /// request. Wait-free.
    ///
    /// # Panics
    ///
    /// When `T`'s [`AtomicWord`] impl does not decode its own encoding.
    #[inline]
    #[track_caller]
    pub fn swap(&self, value: T) -> T {
        Self::decode(self.word.swap(Self::encode(value), Ordering::AcqRel))
    }

    /// The value, as one `store` left it. Wait-free.
    ///
    /// # Panics
    ///
    /// Never, for an impl that holds the [`AtomicWord`] contract: the cell
    /// holds only a word `new` or `store` checked decodes. An impure impl that
    /// stops decoding its own word panics here, at the read.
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

/// Writes [`AtomicWord`] for the unsigned integers: the word is the value, and a
/// word past the type's range decodes to `None`.
macro_rules! word_of_uint {
    ($($ty:ty),+) => {$(
        impl AtomicWord for $ty {
            fn to_word(self) -> u64 {
                u64::from(self)
            }

            fn from_word(word: u64) -> Option<Self> {
                Self::try_from(word).ok()
            }
        }
    )+};
}
word_of_uint!(u8, u16, u32, u64);

/// Writes [`AtomicWord`] for the signed integers: the word is the value's
/// two's-complement bits zero-extended from its width, and a word that is not
/// a zero-extended value of that width decodes to `None`.
macro_rules! word_of_int {
    ($($ty:ty => $unsigned:ty),+) => {$(
        impl AtomicWord for $ty {
            fn to_word(self) -> u64 {
                u64::from(self.cast_unsigned())
            }

            fn from_word(word: u64) -> Option<Self> {
                <$unsigned>::try_from(word).ok().map(<$unsigned>::cast_signed)
            }
        }
    )+};
}
word_of_int!(i8 => u8, i16 => u16, i32 => u32, i64 => u64);

/// The word is the 32 bits of the float, zero-extended; a word above
/// `u32::MAX` decodes to `None`. Every float round-trips bit for bit, a NaN's
/// payload included.
impl AtomicWord for f32 {
    fn to_word(self) -> u64 {
        u64::from(self.to_bits())
    }

    fn from_word(word: u64) -> Option<Self> {
        u32::try_from(word).ok().map(f32::from_bits)
    }
}

/// The word is the 64 bits of the float; every word decodes. Every float
/// round-trips bit for bit, a NaN's payload included.
impl AtomicWord for f64 {
    fn to_word(self) -> u64 {
        self.to_bits()
    }

    fn from_word(word: u64) -> Option<Self> {
        Some(f64::from_bits(word))
    }
}

/// The one value, as word `0`: a cell with nothing to say (a handoff that
/// recalls for no stated reason).
impl AtomicWord for () {
    fn to_word(self) -> u64 {
        0
    }

    fn from_word(word: u64) -> Option<Self> {
        (word == 0).then_some(())
    }
}

/// `0` is `false` and `1` is `true`; any other word decodes to `None`.
impl AtomicWord for bool {
    fn to_word(self) -> u64 {
        u64::from(self)
    }

    fn from_word(word: u64) -> Option<Self> {
        match word {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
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

/// A [`Count`]'s tallies: `[u64; N]` with `N >= 1`, and nothing else. Sealed,
/// so a count's width is fixed by its type and a counter's cells always
/// match it.
pub trait Words: words::Sealed + Copy {
    /// The number of tallies: `N`, a compile error when `N` is 0.
    const LEN: usize;
    /// All tallies zero.
    fn zeroed() -> Self;
    /// The tallies as a slice of `LEN` words.
    fn as_slice(&self) -> &[u64];
    /// The tallies as a mutable slice of `LEN` words.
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

/// A quantity counted in one or several whole-number tallies: the value a
/// counter (`tutti_rt_gauge::Counter`, `Tally`) holds, encoded as words.
///
/// A value is a fixed array of words, one per tally ([`Words`](Self::Words),
/// `[u64; N]`). A counter keeps one atomic per word and adds word by word,
/// each saturating at `u64::MAX` on its own, so a carry never crosses from
/// one tally to the next. `from_words(u.to_words()) == u`.
///
/// The tallies are independent: each only grows, but a reader that races the
/// writer may read word 0 at one instant and word 1 at a later one. A quantity whose words must agree at an instant is not
/// a `Count`.
///
/// The owner of a measurement implements it for the type that names what is
/// counted (a count of events, of frames), so a counter of it reads back that
/// type and not a bare number.
pub trait Count: Copy + Send + 'static {
    /// The tallies: `[u64; N]`, one word per tally.
    type Words: Words;
    /// The value as its tallies.
    fn to_words(self) -> Self::Words;
    /// The value whose tallies `to_words` returned.
    fn from_words(words: Self::Words) -> Self;
}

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
