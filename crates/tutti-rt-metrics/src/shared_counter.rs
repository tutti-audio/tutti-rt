//! [`SharedCounter`]: a [`Count`] that many threads add to.
//!
//! A [`Counter`](super::Counter) has one writer, by type, and a `reopen` that
//! fails while the old writer lives. A shared counter is for a count whose adders
//! overlap (for example, two threads that each count dropped buffers for one device): it is `Clone`,
//! every clone shares the count, and `add` takes `&self`, so any number of
//! threads add at once. No add is lost to another.
//!
//! - **Saturating.** Each word stops at `u64::MAX` on its own, as a
//!   [`Counter`](super::Counter)'s does, never carrying into the next. With
//!   many adders that is a compare-and-swap loop per word: lock-free (an add
//!   retries only because another add landed), not wait-free.
//! - **Relaxed.** A shared counter orders no other memory: reading a total tells you
//!   nothing about other data the adder touched. No total of a [`SharedCounter::get`] is
//!   less than in an earlier `get`.
//! - **No closed flag.** Any clone may add, so "the last adder dropped" is
//!   never final. Use a [`Counter`](super::Counter) for a count with one
//!   writer that a reader must see end.
//!
//! **Freeing.** Drop the last clone of a shared counter on a control thread: freeing the
//! cells allocates. A clone dropped on the audio thread is harmless only while
//! other clones live.
//!
//! The words are independent, as a [`Counter`](super::Counter)'s are: a `get`
//! that races an add may read one word before it and the next after it. Once
//! every adding thread has joined, `get` is exact.

use alloc::boxed::Box;
use core::marker::PhantomData;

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
/// use tutti_rt_metrics::SharedCounter;
///
/// let lost = SharedCounter::<u64>::new();
/// let (a, b) = (lost.clone(), lost.clone());
/// a.add(2);
/// b.add(3);
/// assert_eq!(lost.get(), 5);
/// ```
pub struct SharedCounter<U: Count> {
    cells: Arc<Cells>,
    _count: PhantomData<fn(U) -> U>,
}

impl<U: Count> SharedCounter<U> {
    /// Creates a shared counter at zero. Allocates; call it on a control thread.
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

    /// Adds `by` to the total, each total saturating at `u64::MAX` on its own.
    ///
    /// Does not allocate or lock. It is a compare-and-swap loop per total that
    /// retries only when another add landed. It takes `&self`, so threads add
    /// at once, through one shared shared counter or several clones.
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

impl<U: Count> Default for SharedCounter<U> {
    fn default() -> Self {
        Self::new()
    }
}

impl<U: Count> Clone for SharedCounter<U> {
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

impl<U: Count> core::fmt::Debug for SharedCounter<U> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SharedCounter").finish_non_exhaustive()
    }
}
