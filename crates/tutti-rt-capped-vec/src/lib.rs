//! A vector with a fixed capacity.
//!
//! The **audio thread** is the thread a sound driver calls to fill each buffer.
//! It has a deadline of a few milliseconds, so code that runs on it must not
//! allocate, free memory, take a lock or wait for another thread. A **control
//! thread** is any other thread, where all of that is fine.
//!
//! [`CappedVec::with_capacity`] allocates the whole capacity once, on a control
//! thread. After that no method allocates or reallocates, so a [`CappedVec`] is
//! safe to fill and clear on the audio thread. A push past the capacity is
//! refused: it hands the item back and adds one to the count that
//! [`refused`](CappedVec::refused) reports. For a capacity known at compile
//! time, `arrayvec::ArrayVec` keeps the items inline.
//!
//! # Examples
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
#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;
#[cfg(test)]
use std::prelude::v1::*;

use alloc::vec::Vec;

/// A vector with a fixed capacity, chosen when it is built (possibly only at run
/// time, such as a parameter count times a block length).
///
/// [`with_capacity`](Self::with_capacity) allocates the whole capacity; after
/// that no method allocates or reallocates. A push past the capacity is
/// **refused**: [`push_within_capacity`](Self::push_within_capacity) returns the
/// item and adds one to the count [`refused`](Self::refused) reports, until the
/// next [`clear`](Self::clear). `extend_within_capacity` and
/// `extend_from_slice_within_capacity` hand back what does not fit. Because
/// nothing allocates, it is safe to fill and clear on the audio thread.
///
/// [`clear`](Self::clear) drops the items it removes, on the calling thread; if
/// an item's `Drop` frees memory, clear on a control thread. Dropping the
/// collection frees its storage, so drop it on a control thread.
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
    /// Creates an empty collection with room for `cap` items, allocated here.
    ///
    /// # Panics
    ///
    /// If the capacity overflows `isize::MAX` bytes, or the allocation fails.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_capped_vec::CappedVec;
    ///
    /// let v: CappedVec<u32> = CappedVec::with_capacity(8);
    /// assert!(v.is_empty());
    /// assert_eq!(v.capacity(), 8);
    /// ```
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
    /// A refused item is returned in the `Err`, not dropped, so a caller that
    /// must not free memory on this thread can pass it to another thread. A
    /// refusal is counted in [`refused`](Self::refused).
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
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_capped_vec::CappedVec;
    ///
    /// let mut v: CappedVec<u32> = CappedVec::with_capacity(3);
    /// v.extend_from_slice_within_capacity(&[1, 3]).unwrap();
    /// assert_eq!(v.insert_within_capacity(1, 2), Ok(()));
    /// assert_eq!(v.insert_within_capacity(0, 0), Err(0)); // full
    /// assert_eq!(v.as_slice(), &[1, 2, 3]);
    /// ```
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
    pub fn drain<R: core::ops::RangeBounds<usize>>(
        &mut self,
        range: R,
    ) -> alloc::vec::Drain<'_, T> {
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

    /// Adds one to [`refused`](Self::refused) without pushing, for a caller that
    /// discards an item itself and wants it counted with the others.
    #[inline]
    pub fn count_refused(&mut self) {
        self.refused = self.refused.saturating_add(1);
    }

    /// Appends items from `items` until one does not fit. Never reallocates.
    ///
    /// Unlike `Extend::extend`, it stops at the first item that does not fit
    /// and hands it back.
    ///
    /// # Errors
    ///
    /// When the collection is full, returns the item that did not fit, as
    /// [`push_within_capacity`](Self::push_within_capacity) does, and counts
    /// it in [`refused`](Self::refused). The items after it are not taken
    /// from `items`, so the caller still holds them.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_capped_vec::CappedVec;
    ///
    /// let mut v: CappedVec<u32> = CappedVec::with_capacity(2);
    /// let mut items = [1, 2, 3, 4].into_iter();
    /// assert_eq!(v.extend_within_capacity(&mut items), Err(3));
    /// assert_eq!(v.as_slice(), &[1, 2]);
    /// assert_eq!(items.next(), Some(4)); // never taken
    /// assert_eq!(v.refused(), 1);
    /// ```
    #[inline]
    pub fn extend_within_capacity<I>(&mut self, items: &mut I) -> Result<(), T>
    where
        I: Iterator<Item = T>,
    {
        items.try_for_each(|item| self.push_within_capacity(item))
    }

    /// Appends a copy of as much of `src` as fits, with one bulk copy. Never
    /// reallocates.
    ///
    /// # Errors
    ///
    /// When `src` does not fit, copies its first part, returns the part that
    /// did not fit, and counts each of its items in [`refused`](Self::refused).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_capped_vec::CappedVec;
    ///
    /// let mut v: CappedVec<u32> = CappedVec::with_capacity(3);
    /// assert_eq!(v.extend_from_slice_within_capacity(&[1, 2]), Ok(()));
    /// assert_eq!(v.extend_from_slice_within_capacity(&[3, 4]), Err(&[4][..]));
    /// assert_eq!(v.as_slice(), &[1, 2, 3]);
    /// assert_eq!(v.refused(), 1);
    /// ```
    #[inline]
    pub fn extend_from_slice_within_capacity<'s>(&mut self, src: &'s [T]) -> Result<(), &'s [T]>
    where
        T: Copy,
    {
        let (fits, rest) = src.split_at(src.len().min(self.cap - self.buf.len()));
        // Cut to the room, so the storage reserved at construction is enough
        // and this never reallocates.
        self.buf.extend_from_slice(fits);
        if rest.is_empty() {
            Ok(())
        } else {
            self.refused = self.refused.saturating_add(rest.len());
            Err(rest)
        }
    }

    /// Returns the items as a slice.
    #[inline]
    #[must_use]
    pub fn as_slice(&self) -> &[T] {
        &self.buf
    }

    /// Returns the items as a mutable slice, for in-place changes such as
    /// sorting or clamping. The length cannot change, so the capacity holds.
    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [T] {
        &mut self.buf
    }

    /// Returns how many items were refused since the last [`clear`](Self::clear).
    ///
    /// Counts one for each item a `*_within_capacity` method handed back or
    /// did not copy, and one for each [`count_refused`](Self::count_refused).
    /// Saturates at `usize::MAX`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_capped_vec::CappedVec;
    ///
    /// let mut v: CappedVec<u32> = CappedVec::with_capacity(1);
    /// assert_eq!(v.extend_from_slice_within_capacity(&[1, 2, 3]), Err(&[2, 3][..]));
    /// assert_eq!(v.refused(), 2);
    /// ```
    #[inline]
    #[must_use]
    pub fn refused(&self) -> usize {
        self.refused
    }

    /// Returns the number of items; never more than the capacity.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Returns `true` if the collection holds no items.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Returns `true` if the next push would be refused.
    #[inline]
    #[must_use]
    pub fn is_full(&self) -> bool {
        self.buf.len() == self.cap
    }

    /// Returns how many more items fit before the capacity.
    #[inline]
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.cap - self.buf.len()
    }

    /// Returns the capacity chosen at construction.
    #[inline]
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.cap
    }

    /// Iterates over the items.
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
    /// Returns the items as a mutable slice: a slice cannot grow, so the capacity holds.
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
