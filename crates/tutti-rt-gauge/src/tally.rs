//! [`Tally`]: a [`Count`] that many threads add to.
//!
//! A [`Counter`](super::Counter) has one writer, by type, and a `reopen` that
//! fails while the old writer lives. A tally is for a count whose adders
//! overlap (two inlets of one port while a device is replugged): it is `Clone`,
//! every clone shares the count, and `add` takes `&self`, so any number of
//! threads add at once. No add is lost to another.
//!
//! - **Saturating.** Each word stops at `u64::MAX` on its own, as a
//!   [`Counter`](super::Counter)'s does, never carrying into the next. With
//!   many adders that is a compare-and-swap loop per word: lock-free (an add
//!   retries only because another add landed), not wait-free.
//! - **Relaxed.** A tally publishes no data: nothing a reader may read is
//!   written before an add. Each word is read in its own coherence order, so
//!   no word of a [`Tally::get`] is less than in an earlier `get`.
//! - **No closed flag.** Any clone may add, so "the last adder dropped" is
//!   never final. Use a [`Counter`](super::Counter) for a count with one
//!   writer that a reader must see end.
//!
//! **Freeing.** A tally held by an audio-side owner lives in its node, which
//! is retired and dropped on the control side. A clone dropped on the audio
//! thread is dropped there only while other clones live, so the audio thread
//! never drops the last handle and never frees the cells.
//!
//! The words are independent, as a [`Counter`](super::Counter)'s are: a `get`
//! that races an add may read one word before it and the next after it. Once
//! every adding thread has joined, `get` is exact.

use std::marker::PhantomData;

use super::{Count, Words};
use crate::sync::{Arc, AtomicU64, Ordering};

#[derive(Debug)]
struct Cells {
    words: Box<[AtomicU64]>,
}

/// A cumulative count, added to and read by any number of threads. `Clone`:
/// every clone adds to and reads the same cell.
///
/// ```
/// use tutti_rt_gauge::Tally;
///
/// let lost = Tally::<u64>::new();
/// let (a, b) = (lost.clone(), lost.clone());
/// a.add(2);
/// b.add(3);
/// assert_eq!(lost.get(), 5);
/// ```
pub struct Tally<U: Count> {
    cells: Arc<Cells>,
    _count: PhantomData<fn(U) -> U>,
}

impl<U: Count> Tally<U> {
    /// A tally at zero. Allocates: control side.
    #[must_use]
    pub fn new() -> Self {
        let len = <U::Words as Words>::LEN;
        Self {
            cells: Arc::new(Cells {
                words: (0..len).map(|_| AtomicU64::new(0)).collect(),
            }),
            _count: PhantomData,
        }
    }

    /// Adds `by` to the total, each word saturating at `u64::MAX` on its own.
    /// Lock-free (a compare-and-swap loop per word, retried only when another
    /// add landed); allocates nothing. `&self`: threads add at once, through
    /// one shared tally or several clones.
    #[inline]
    pub fn add(&self, by: U) {
        let by = by.to_words();
        for (add, cell) in by.as_slice().iter().zip(&*self.cells.words) {
            let mut seen = cell.load(Ordering::Relaxed);
            while let Err(now) = cell.compare_exchange_weak(
                seen,
                seen.saturating_add(*add),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                seen = now;
            }
        }
    }

    /// The total counted so far. No word is less than in an earlier `get`.
    /// Wait-free: one load per word; exact once every adder has finished.
    #[inline]
    #[must_use]
    pub fn get(&self) -> U {
        read(&self.cells)
    }
}

impl<U: Count> Default for Tally<U> {
    fn default() -> Self {
        Self::new()
    }
}

impl<U: Count> Clone for Tally<U> {
    fn clone(&self) -> Self {
        Self {
            cells: Arc::clone(&self.cells),
            _count: PhantomData,
        }
    }
}

/// The total in `cells`: one relaxed load per word.
#[inline]
fn read<U: Count>(cells: &Cells) -> U {
    let mut words = U::Words::zeroed();
    for (word, cell) in words.as_mut_slice().iter_mut().zip(&*cells.words) {
        *word = cell.load(Ordering::Relaxed);
    }
    U::from_words(words)
}

impl<U: Count> std::fmt::Debug for Tally<U> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tally").finish_non_exhaustive()
    }
}
