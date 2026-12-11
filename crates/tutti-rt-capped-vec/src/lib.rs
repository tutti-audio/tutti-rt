//! [`CappedVec`], a collection whose cap is fixed at construction and which
//! refuses, counts and never grows past it.
//!
//! Built for a thread that must not allocate: the whole cap is allocated once,
//! where [`CappedVec::with_capacity`] is called, and every later push, insert,
//! removal and clear works in that storage. For a cap known at compile time,
//! `arrayvec::ArrayVec` keeps the items inline.
//!
//! # Example
//!
//! ```
//! use tutti_rt_capped_vec::CappedVec;
//!
//! // Built where allocating is fine; the cap may be known only at run time.
//! let mut events: CappedVec<u32> = CappedVec::with_capacity(2);
//!
//! // On the audio thread: pushing never allocates, and a full collection refuses.
//! assert!(events.push_within_capacity(10).is_ok());
//! assert!(events.push_within_capacity(20).is_ok());
//! assert_eq!(events.push_within_capacity(30), Err(30)); // handed back, never grown
//! assert_eq!(events.as_slice(), &[10, 20]);
//! assert_eq!(events.refused(), 1); // the loss is counted
//!
//! // Next block: clearing keeps the storage.
//! events.clear();
//! assert!(events.is_empty() && events.refused() == 0);
//! assert_eq!(events.capacity(), 2);
//! ```

#![forbid(unsafe_code)]

/// A per-block collection whose cap is chosen when it is built, off the
/// real-time thread, and never grows: the cap may be known only at run time (a
/// parameter count times a block length, known at activation).
///
/// [`with_capacity`](Self::with_capacity) allocates the whole cap once, where
/// it is called. After that, [`push_within_capacity`](Self::push_within_capacity)
/// **refuses** at the cap, handing the item back and counting the refusal in
/// [`refused`](Self::refused) until the next [`clear`](Self::clear); nothing
/// reallocates, so filling and clearing on
/// the real-time thread never touch the heap. (Items may: `clear` drops them
/// where it runs.) Dropping the collection frees its storage, so it is dropped
/// on the control side.
///
/// # Examples
///
/// ```
/// use tutti_rt_capped_vec::CappedVec;
///
/// let mut points: CappedVec<u32> = CappedVec::with_capacity(2);
/// assert!(points.push_within_capacity(10).is_ok());
/// assert!(points.push_within_capacity(20).is_ok());
/// assert_eq!(points.push_within_capacity(30), Err(30)); // refused, never grown
/// assert_eq!(points.as_slice(), &[10, 20]);
/// assert_eq!(points.refused(), 1);
///
/// points.clear();
/// assert!(points.is_empty() && points.refused() == 0);
/// assert_eq!(points.capacity(), 2);
/// ```
pub struct CappedVec<T> {
    buf: Vec<T>,
    cap: usize,
    refused: usize,
}

impl<T> CappedVec<T> {
    /// An empty collection with room for `cap` items, allocated here.
    #[must_use]
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
            cap,
            refused: 0,
        }
    }

    /// Drops all items and resets the refusal count, keeping the storage.
    #[inline]
    pub fn clear(&mut self) {
        self.buf.clear();
        self.refused = 0;
    }

    /// Appends one item if there is room, and hands it back when there is
    /// none: the name and the shape of `Vec::push_within_capacity`.
    ///
    /// A refused item is not dropped here, so a caller on the audio thread
    /// that must not free it can park or leak it. A refusal is counted in
    /// [`refused`](Self::refused).
    ///
    /// # Errors
    ///
    /// `Err(value)` when the collection is already at the cap.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_capped_vec::CappedVec;
    ///
    /// let mut owned: CappedVec<String> = CappedVec::with_capacity(1);
    /// assert!(owned.push_within_capacity("kept".to_owned()).is_ok());
    /// let refused = owned.push_within_capacity("refused".to_owned());
    /// assert_eq!(refused, Err("refused".to_owned())); // handed back, not dropped
    /// assert_eq!(owned.refused(), 1);
    /// ```
    #[inline]
    pub fn push_within_capacity(&mut self, value: T) -> Result<(), T> {
        if self.buf.len() == self.cap {
            self.refused = self.refused.saturating_add(1);
            return Err(value);
        }
        // Below the cap: this push writes into reserved room.
        self.buf.push(value);
        Ok(())
    }

    /// Inserts `value` at `index`, shifting the items after it up one, and
    /// hands it back when there is no room: the shape of
    /// [`push_within_capacity`](Self::push_within_capacity). A refusal is counted
    /// in [`refused`](Self::refused). Never reallocates.
    ///
    /// # Errors
    ///
    /// `Err(value)` when the collection is already at the cap.
    ///
    /// # Panics
    ///
    /// If `index` is past [`len`](Self::len).
    #[inline]
    pub fn insert_within_capacity(&mut self, index: usize, value: T) -> Result<(), T> {
        assert!(
            index <= self.buf.len(),
            "insert index {index} past len {}",
            self.buf.len()
        );
        if self.buf.len() == self.cap {
            self.refused = self.refused.saturating_add(1);
            return Err(value);
        }
        // Below the cap: the insert writes into reserved room.
        self.buf.insert(index, value);
        Ok(())
    }

    /// Keeps the items `keep` accepts, in order, visiting each once and
    /// letting `keep` change it; the rest are dropped here. Never frees the
    /// storage and leaves the refusal count as it is.
    #[inline]
    pub fn retain_mut(&mut self, keep: impl FnMut(&mut T) -> bool) {
        self.buf.retain_mut(keep);
    }

    /// Removes the items in `range` and yields them in order; the rest shift
    /// down. Dropping the iterator removes what was not yielded. Never frees
    /// the storage and leaves the refusal count as it is.
    ///
    /// # Panics
    ///
    /// If the range starts after its end or ends past [`len`](Self::len).
    #[inline]
    pub fn drain<R: core::ops::RangeBounds<usize>>(&mut self, range: R) -> std::vec::Drain<'_, T> {
        self.buf.drain(range)
    }

    /// Removes and returns the last item, or `None` when empty. Leaves the
    /// refusal count as it is: a pop does not undo a refusal. Never
    /// frees storage.
    #[inline]
    pub fn pop(&mut self) -> Option<T> {
        self.buf.pop()
    }

    /// Keeps the first `len` items and drops the rest here; a `len` at or past
    /// [`len`](Self::len) does nothing. Never frees the storage and leaves the
    /// refusal count as it is.
    #[inline]
    pub fn truncate(&mut self, len: usize) {
        self.buf.truncate(len);
    }

    /// Removes and returns the item at `index`, moving the last item into its
    /// place: O(1), and the order is not kept. Never frees the storage and
    /// leaves the refusal count as it is.
    ///
    /// # Panics
    ///
    /// If `index` is not below [`len`](Self::len).
    #[inline]
    pub fn swap_remove(&mut self, index: usize) -> T {
        self.buf.swap_remove(index)
    }

    /// Removes and returns the item at `index`, shifting the later items down:
    /// the order is kept, at O(len). Never frees the storage and leaves the
    /// refusal count as it is.
    ///
    /// # Panics
    ///
    /// If `index` is not below [`len`](Self::len).
    #[inline]
    pub fn remove(&mut self, index: usize) -> T {
        self.buf.remove(index)
    }

    /// Counts one refusal in [`refused`](Self::refused) without pushing: for a
    /// caller that refused an item itself, such as one it took back from a
    /// refused [`push_within_capacity`](Self::push_within_capacity) and
    /// dropped, or a group it turned away as a whole.
    #[inline]
    pub fn count_refused(&mut self) {
        self.refused = self.refused.saturating_add(1);
    }

    /// Appends from an iterator, stopping at the cap.
    ///
    /// Returns how many items were written; a short return means the first
    /// refused item was dropped here and the rest were never taken from the
    /// iterator. [`refused`](Self::refused) counts the first refused item and
    /// at least the items the rest of the iterator's size hint reports: exact
    /// for a slice or an `ExactSizeIterator`, a lower bound otherwise. It
    /// never iterates past the first refusal, so it returns for an endless
    /// iterator.
    #[inline]
    pub fn extend(&mut self, it: impl IntoIterator<Item = T>) -> usize {
        let mut written = 0;
        let mut it = it.into_iter();
        while let Some(v) = it.next() {
            if self.push_within_capacity(v).is_err() {
                // The refusal counted the item it refused; the rest are counted
                // by their size hint, without being iterated.
                self.refused = self.refused.saturating_add(it.size_hint().0);
                break;
            }
            written += 1;
        }
        written
    }

    /// Appends a copy of `src`, as much as fits, with one bulk copy.
    ///
    /// Returns how many items were written; a short return means the rest
    /// were dropped, and [`refused`](Self::refused) counts them, as
    /// [`extend`](Self::extend) does for a slice.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_capped_vec::CappedVec;
    ///
    /// let mut v: CappedVec<u32> = CappedVec::with_capacity(3);
    /// assert_eq!(v.extend_from_slice(&[1, 2]), 2);
    /// assert_eq!(v.extend_from_slice(&[3, 4]), 1);
    /// assert_eq!(v.as_slice(), &[1, 2, 3]);
    /// assert_eq!(v.refused(), 1);
    /// ```
    #[inline]
    pub fn extend_from_slice(&mut self, src: &[T]) -> usize
    where
        T: Copy,
    {
        let take = src.len().min(self.cap - self.buf.len());
        // Cut to the room, so the storage reserved at construction is enough
        // and this never reallocates.
        self.buf.extend_from_slice(&src[..take]);
        if take < src.len() {
            self.refused = self.refused.saturating_add(src.len() - take);
        }
        take
    }

    /// The filled run.
    #[inline]
    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        &self.buf
    }

    /// The filled run mutably, for in-place fixups (sorting by frame offset,
    /// clamping) that do not change the length.
    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        &mut self.buf
    }

    /// How many items were refused since the last [`clear`](Self::clear): one
    /// for each refused
    /// [`push_within_capacity`](Self::push_within_capacity) or
    /// [`insert_within_capacity`](Self::insert_within_capacity), each item an
    /// [`extend`](Self::extend) or [`extend_from_slice`](Self::extend_from_slice)
    /// did not take, and each [`count_refused`](Self::count_refused). Saturates at `usize::MAX`.
    ///
    /// ```
    /// use tutti_rt_capped_vec::CappedVec;
    ///
    /// let mut v: CappedVec<u32> = CappedVec::with_capacity(1);
    /// v.extend([1, 2, 3]);
    /// assert_eq!(v.refused(), 2);
    /// ```
    #[inline]
    #[must_use]
    pub fn refused(&self) -> usize {
        self.refused
    }

    /// How many items are in the filled run; never more than the cap.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Whether nothing has been pushed since the last [`clear`](Self::clear).
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Whether the next push is refused.
    #[inline]
    #[must_use]
    pub fn is_full(&self) -> bool {
        self.buf.len() == self.cap
    }

    /// The room left before the cap.
    #[inline]
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.cap - self.buf.len()
    }

    /// The cap chosen at construction.
    #[inline]
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.cap
    }

    /// Iterates over the filled run.
    #[inline]
    pub fn iter(&self) -> core::slice::Iter<'_, T> {
        self.buf.iter()
    }
}

impl<T> Default for CappedVec<T> {
    /// A collection with a cap of zero, which allocates nothing and refuses
    /// every push.
    fn default() -> Self {
        Self::with_capacity(0)
    }
}

impl<T> core::ops::Deref for CappedVec<T> {
    type Target = [T];
    #[inline]
    fn deref(&self) -> &[T] {
        self.as_slice()
    }
}

impl<T> core::ops::DerefMut for CappedVec<T> {
    /// The filled run, for in-place edits: a slice cannot grow, so the cap holds.
    #[inline]
    fn deref_mut(&mut self) -> &mut [T] {
        self.as_mut_slice()
    }
}

impl<'a, T> IntoIterator for &'a CappedVec<T> {
    type Item = &'a T;
    type IntoIter = core::slice::Iter<'a, T>;
    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.buf.iter()
    }
}

impl<T: core::fmt::Debug> core::fmt::Debug for CappedVec<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("CappedVec")
            .field("items", &self.as_slice())
            .field("cap", &self.cap)
            .field("refused", &self.refused)
            .finish()
    }
}

#[cfg(test)]
mod tests;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
