//! [`shared_counter()`]: a [`Count`] that many threads add to.

use alloc::boxed::Box;
use core::marker::PhantomData;

use super::{Count, Words, since};
use crate::sync::{Arc, AtomicU64, Ordering};

#[derive(Debug)]
struct Cells {
    words: Box<[AtomicU64]>,
}

/// The reading side of a total that several threads add to. Create one with [`shared_counter()`].
///
/// Give it to whoever wants to know the total, such as the app that asks how many buffers a device
/// dropped. It cannot change the total: only a [`SharedCounterWriter`] adds. Every clone reads the
/// same total, and reading does not reset it.
///
/// # Examples
///
/// Two clones read what one writer added:
///
/// ```
/// use tutti_rt_metrics::shared_counter;
///
/// let (writer, lost) = shared_counter::<u64>();
/// let report = lost.clone();
/// writer.add(2);
/// assert_eq!((lost.get(), report.get()), (2, 2));
/// ```
///
/// # Guarantees
///
/// - It orders no other memory (`Relaxed`). No total from [`get`](Self::get) is less than an
///   earlier `get` returned.
/// - There is no closed flag. Any writer may add, so the total is never known to be final.
///
/// # Freeing
///
/// The total is freed with its last handle, reader or writer. Drop that one on a control thread,
/// because freeing is not allowed on the audio thread.
pub struct SharedCounter<U: Count> {
    cells: Arc<Cells>,
    _count: PhantomData<fn(U) -> U>,
}

impl<U: Count> SharedCounter<U> {
    /// Returns the total so far. See [`SharedCounter`] for an example.
    ///
    /// It is wait-free: one load per word. It is exact once every adding thread has finished. One
    /// that overlaps an add may read one word from before it and the next from after it.
    #[inline]
    #[must_use]
    pub fn get(&self) -> U {
        read(&self.cells)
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
    /// use tutti_rt_metrics::shared_counter;
    ///
    /// let (writer, lost) = shared_counter::<u64>();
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
}

impl<U: Count> Clone for SharedCounter<U> {
    fn clone(&self) -> Self {
        Self {
            cells: Arc::clone(&self.cells),
            _count: PhantomData,
        }
    }
}

/// The writing side of a [`SharedCounter`], for any number of threads.
///
/// Use it when the threads that count overlap, such as two that each count dropped buffers for one
/// device. Every clone adds to the same total, [`add`](Self::add) takes `&self`, and no add is
/// lost. For a total with one writer, whose end a reader must see, use a
/// [`CounterWriter`](super::CounterWriter).
///
/// # Examples
///
/// Two clones add to one total:
///
/// ```
/// use tutti_rt_metrics::shared_counter;
///
/// let (writer, lost) = shared_counter::<u64>();
/// let (a, b) = (writer.clone(), writer);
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
/// - It orders no other memory (`Relaxed`).
///
/// # Freeing
///
/// Drop the last handle, writer or reader, on a control thread, because freeing is not allowed on
/// the audio thread. A writer dropped there is harmless only while other handles exist.
pub struct SharedCounterWriter<U: Count> {
    total: SharedCounter<U>,
}

impl<U: Count> SharedCounterWriter<U> {
    /// Adds `by` to the total. It does not allocate or lock.
    ///
    /// Each total stops at `u64::MAX`. Threads can add at once, through one reference or several
    /// clones.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::shared_counter;
    ///
    /// let (writer, lost) = shared_counter::<u64>();
    /// std::thread::scope(|s| {
    ///     s.spawn(|| writer.add(1));
    ///     s.spawn(|| writer.add(1));
    /// });
    /// assert_eq!(lost.get(), 2);
    /// ```
    #[inline]
    pub fn add(&self, by: U) {
        let by = by.to_words();
        for (add, cell) in by.as_slice().iter().zip(&*self.total.cells.words) {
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

    /// Returns the reading side of this total.
    ///
    /// Use it to read the total where you keep the writer, or clone it to give a reader away
    /// later. It does not allocate or wait.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::shared_counter;
    ///
    /// let (writer, _) = shared_counter::<u64>();
    /// writer.add(4);
    /// assert_eq!(writer.reader().get(), 4);
    /// let report = writer.reader().clone();
    /// writer.add(1);
    /// assert_eq!(report.get(), 5);
    /// ```
    #[inline]
    #[must_use]
    pub fn reader(&self) -> &SharedCounter<U> {
        &self.total
    }
}

impl<U: Count> Clone for SharedCounterWriter<U> {
    fn clone(&self) -> Self {
        Self {
            total: self.total.clone(),
        }
    }
}

/// Creates a total at zero for several writers, and returns a writer and a reader.
///
/// Clone the writer for each thread that counts. It allocates, so call it on a control thread.
///
/// # Examples
///
/// ```
/// use tutti_rt_metrics::shared_counter;
///
/// let (writer, dropped) = shared_counter::<u64>();
/// let other = writer.clone();
/// writer.add(2); // on one thread
/// other.add(3); // on another
/// assert_eq!(dropped.get(), 5); // on any thread
/// ```
#[must_use = "the writer is the only way to count"]
pub fn shared_counter<U: Count>() -> (SharedCounterWriter<U>, SharedCounter<U>) {
    let len = <U::Words as Words>::LEN;
    let reader = SharedCounter {
        cells: Arc::new(Cells {
            words: (0..len).map(|_| AtomicU64::new(0)).collect(),
        }),
        _count: PhantomData,
    };
    (
        SharedCounterWriter {
            total: reader.clone(),
        },
        reader,
    )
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

impl<U: Count> core::fmt::Debug for SharedCounterWriter<U> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SharedCounterWriter")
            .finish_non_exhaustive()
    }
}
