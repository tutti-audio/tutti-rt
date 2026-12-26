//! [`SharedCounter`]: a [`Count`] that many threads add to.

use alloc::boxed::Box;
use core::marker::PhantomData;

use super::{Count, Words};
use crate::sync::{Arc, AtomicU64, Ordering};

#[derive(Debug)]
struct Cells {
    words: Box<[AtomicU64]>,
}

/// A total that only grows, added to and read by any number of threads.
///
/// Use it when the threads that count overlap, such as two that each count dropped buffers for one
/// device. Every clone adds to the same total, [`add`](Self::add) takes `&self`, and no add is
/// lost. For a total with one writer, whose end a reader must see, use a
/// [`Counter`](super::Counter).
///
/// # Examples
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
///
/// # Guarantees
///
/// - Each total stops at `u64::MAX` and never carries into the next.
/// - Adding is lock-free but not wait-free: each total is a compare-and-swap loop, which retries
///   only because another add landed.
/// - It orders no other memory (`Relaxed`). No total from [`get`](Self::get) is less than an
///   earlier `get` returned.
/// - There is no closed flag. Any clone may add, so the total is never known to be final.
///
/// # Freeing
///
/// Drop the last clone on a control thread, because freeing is not allowed on the audio thread. A
/// clone dropped there is harmless only while other clones exist.
pub struct SharedCounter<U: Count> {
    cells: Arc<Cells>,
    _count: PhantomData<fn(U) -> U>,
}

impl<U: Count> SharedCounter<U> {
    /// Creates a total at zero. It allocates, so call it on a control thread.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::SharedCounter;
    ///
    /// assert_eq!(SharedCounter::<u64>::new().get(), 0);
    /// ```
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

    /// Adds `by` to the total. It does not allocate or lock.
    ///
    /// Each total stops at `u64::MAX`. Threads can add at once, through one reference or several
    /// clones.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::SharedCounter;
    ///
    /// let lost = SharedCounter::<u64>::new();
    /// std::thread::scope(|s| {
    ///     s.spawn(|| lost.add(1));
    ///     s.spawn(|| lost.add(1));
    /// });
    /// assert_eq!(lost.get(), 2);
    /// ```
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

    /// Returns the total so far. See [`SharedCounter`] for an example.
    ///
    /// It is wait-free: one load per word. It is exact once every adding thread has finished. One
    /// that overlaps an add may read one word from before it and the next from after it.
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
