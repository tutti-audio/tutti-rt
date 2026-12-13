//! [`SplitMut`], [`SplitRw`] and the types they hand out; the contract is documented on them.

use std::cell::Cell;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};

use crate::claim::ClaimWord;

/// A borrow refused because another claim on the same element (or chunk)
/// is held.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("element {index} is claimed elsewhere: two borrows would alias")]
pub struct ClaimConflict {
    index: usize,
}

impl ClaimConflict {
    /// The element or chunk index.
    #[must_use]
    pub fn index(&self) -> usize {
        self.index
    }
}

/// Storage for the claim state of a [`SplitMut`] or [`SplitRw`].
///
/// Build it once, on a control thread, with room for the largest split you will
/// make, then reuse it for each block: building a split from it does not
/// allocate.
pub struct ClaimTable {
    words: Box<[ClaimWord]>,
}

impl ClaimTable {
    /// Creates a table for up to `len` elements or chunks. Allocates.
    #[must_use]
    pub fn new(len: usize) -> Self {
        Self {
            words: (0..len).map(|_| ClaimWord::new()).collect(),
        }
    }

    /// The first `n` words, all released. `&mut` proves no claim through an
    /// earlier split is alive (every guard and view borrows its split, which
    /// borrowed this table), so clearing them discards only claims whose
    /// holders were leaked with `mem::forget`.
    fn reset(&mut self, n: usize) -> &[ClaimWord] {
        assert!(
            n <= self.words.len(),
            "a claim table of {} words for {n} elements",
            self.words.len()
        );
        let words = &mut self.words[..n];
        for w in words.iter_mut() {
            w.clear();
        }
        words
    }
}

impl std::fmt::Debug for ClaimTable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaimTable")
            .field("len", &self.words.len())
            .finish()
    }
}

fn claim_shared(word: &ClaimWord, index: usize) -> Result<(), ClaimConflict> {
    if word.claim_shared() {
        Ok(())
    } else {
        Err(ClaimConflict { index })
    }
}

fn claim_exclusive(word: &ClaimWord, index: usize) -> Result<(), ClaimConflict> {
    if word.claim_exclusive() {
        Ok(())
    } else {
        Err(ClaimConflict { index })
    }
}

/// A sole shared claim, made exclusive.
fn upgrade(word: &ClaimWord, index: usize) -> Result<(), ClaimConflict> {
    if word.upgrade() {
        Ok(())
    } else {
        Err(ClaimConflict { index })
    }
}

/// A slice whose elements can be claimed one at a time, exclusively, from any
/// thread that holds a `&SplitMut`.
///
/// Sometimes a program knows at run time, but not at compile time, that several
/// threads touch different elements of one slice (for example, each of several
/// audio processors writes its own buffer). `split_at_mut` cannot express that.
/// A `SplitMut` checks it at run time: each element has a claim word, a borrow
/// takes the word first, and a borrow that would alias one held elsewhere is
/// refused. [`try_claim`](Self::try_claim) returns a [`ClaimConflict`];
/// [`claim`](Self::claim) and [`claim_run`](Self::claim_run) panic. A wrong
/// assignment is a panic and never two aliasing references.
///
/// # Not a lock
///
/// Nothing here waits. A claim is one atomic read-modify-write that succeeds or
/// reports a conflict; there is no queue, no parking and no retry. A caller
/// whose assignment is right never sees a conflict.
///
/// # Cost
///
/// One uncontended atomic operation per claim and one per release. The claim
/// words live in a [`ClaimTable`] built once on a control thread and cleared by
/// each [`SplitMut::new`], so building a split for every block never allocates.
///
/// A claim is an `Acquire` read-modify-write and a release is a `Release` write,
/// so whatever a thread wrote through a claim is visible to the next claimer of
/// that element. Each element's claim word is either free or held by one
/// exclusive claim. The protocol is checked with the loom model checker (see
/// `tests/split_loom.rs` in the repository).
///
/// # Examples
///
/// ```
/// use tutti_rt_claim::{ClaimTable, SplitMut};
///
/// let mut table = ClaimTable::new(2);
/// let mut buffers = [0_u32, 0];
/// let split = SplitMut::new(&mut buffers, &mut table);
///
/// std::thread::scope(|s| {
///     for i in 0..2 {
///         let split = &split;
///         s.spawn(move || *split.claim(i) = 10 + i as u32);
///     }
/// });
///
/// // Claiming an element that is already held is refused, never aliased.
/// let held = split.claim(0);
/// assert_eq!(split.try_claim(0).unwrap_err().index(), 0);
/// drop(held);
/// drop(split);
/// assert_eq!(buffers, [10, 11]);
/// ```
#[derive(Debug)]
pub struct SplitMut<'a, T> {
    base: *mut T,
    len: usize,
    words: &'a [ClaimWord],
    _borrow: PhantomData<&'a mut [T]>,
}

// SAFETY: a `&SplitMut` hands out `&mut T` to one thread at a time per
// element (the claim word enforces it), which is what `Mutex<T>: Sync`
// needs — `T: Send`, not `T: Sync`. Sending the split sends the `&mut [T]`
// it was built from.
unsafe impl<T: Send> Sync for SplitMut<'_, T> {}
// SAFETY: as above.
unsafe impl<T: Send> Send for SplitMut<'_, T> {}

impl<'a, T> SplitMut<'a, T> {
    /// Splits `items`, taking one claim word for each element from `table`; every
    /// word starts released.
    ///
    /// # Panics
    ///
    /// If `table` has fewer words than `items` has elements.
    pub fn new(items: &'a mut [T], table: &'a mut ClaimTable) -> Self {
        let words = table.reset(items.len());
        Self {
            base: items.as_mut_ptr(),
            len: items.len(),
            words,
            _borrow: PhantomData,
        }
    }

    /// Returns the number of elements.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns `true` if there are no elements.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Claims element `i` exclusively, until the guard drops.
    ///
    /// # Panics
    ///
    /// If `i` is out of range, or claimed elsewhere ([`ClaimConflict`]).
    #[inline]
    #[track_caller]
    pub fn claim(&self, i: usize) -> ClaimElementGuard<'_, T> {
        self.try_claim(i).unwrap_or_else(|e| panic!("{e}"))
    }

    /// Claims element `i` exclusively, or returns [`ClaimConflict`] if it is
    /// claimed elsewhere.
    ///
    /// # Errors
    ///
    /// [`ClaimConflict`] if element `i` is claimed elsewhere.
    ///
    /// # Panics
    ///
    /// If `i` is out of range.
    #[inline]
    pub fn try_claim(&self, i: usize) -> Result<ClaimElementGuard<'_, T>, ClaimConflict> {
        assert!(i < self.len, "index {i} of {}", self.len);
        claim_exclusive(&self.words[i], i)?;
        // SAFETY: `i < len`, so the pointer is inside the slice the split
        // borrows mutably for `'a`; the exclusive claim just taken is the
        // only one on element `i` until `ClaimElementGuard` drops, so this is the only
        // reference to it.
        let elem = unsafe { &mut *self.base.add(i) };
        Ok(ClaimElementGuard {
            elem,
            word: &self.words[i],
        })
    }

    /// Claims the elements in `range` exclusively, until the guard drops.
    ///
    /// # Panics
    ///
    /// If the range is out of bounds, or any element in it is claimed
    /// elsewhere (the ones already taken are released first).
    #[track_caller]
    pub fn claim_run(&self, range: std::ops::Range<usize>) -> ClaimRunGuard<'_, T> {
        assert!(
            range.start <= range.end && range.end <= self.len,
            "run {range:?} of {}",
            self.len
        );
        for i in range.clone() {
            if let Err(e) = claim_exclusive(&self.words[i], i) {
                for w in &self.words[range.start..i] {
                    w.release_exclusive();
                }
                panic!("{e}");
            }
        }
        // SAFETY: in bounds (checked), and every element in it is exclusively
        // claimed until `ClaimRunGuard` drops.
        let run = unsafe {
            std::slice::from_raw_parts_mut(self.base.add(range.start), range.end - range.start)
        };
        ClaimRunGuard {
            run,
            words: &self.words[range],
        }
    }
}

/// A mutable reference to one element of a [`SplitMut`], valid while the guard
/// lives. Dropping it releases the claim.
#[must_use = "the claim is released when it drops"]
pub struct ClaimElementGuard<'s, T> {
    elem: &'s mut T,
    word: &'s ClaimWord,
}

impl<T> Deref for ClaimElementGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.elem
    }
}

impl<T> DerefMut for ClaimElementGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.elem
    }
}

impl<T> Drop for ClaimElementGuard<'_, T> {
    fn drop(&mut self) {
        self.word.release_exclusive();
    }
}

/// A mutable slice of a contiguous run of a [`SplitMut`]'s elements, each
/// claimed exclusively. Dropping it releases every claim.
#[must_use = "the claims are released when it drops"]
pub struct ClaimRunGuard<'s, T> {
    run: &'s mut [T],
    words: &'s [ClaimWord],
}

impl<T> std::fmt::Debug for ClaimRunGuard<'_, T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaimRunGuard")
            .field("len", &self.run.len())
            .finish_non_exhaustive()
    }
}

impl<T> Deref for ClaimRunGuard<'_, T> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        self.run
    }
}

impl<T> DerefMut for ClaimRunGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut [T] {
        self.run
    }
}

impl<T> Drop for ClaimRunGuard<'_, T> {
    fn drop(&mut self) {
        for w in self.words {
            w.release_exclusive();
        }
    }
}

/// A slice cut into chunks of `stride` elements, each of which can be read by
/// several threads at once or written by one, through a per-thread [`RwView`].
///
/// It is [`SplitMut`] with shared claims added: each chunk has a claim word that
/// is free, held by any number of shared claims, or held by one exclusive claim.
/// A claim that conflicts with one held elsewhere fails with [`ClaimConflict`],
/// or panics in the methods without a `try_` prefix, so a wrong assignment is a
/// panic and never two aliasing references. Nothing waits; the cost and the
/// memory ordering are those of [`SplitMut`].
///
/// # Examples
///
/// ```
/// use tutti_rt_claim::{ClaimTable, ClaimBuffer, ChunkRequest, SplitRw};
///
/// let mut table = ClaimTable::new(3);
/// let held = ClaimBuffer::new(3);
/// let mut samples = [1_u32, 2, 3, 4, 5, 6]; // three chunks of two
/// let split = SplitRw::new(&mut samples, 2, &mut table);
///
/// let mut view = split.view(&held);
/// assert_eq!(view.get(0), &[1, 2]);
/// view.get_mut(1)[0] = 30;
///
/// // Several chunks at once: read chunk 0, write chunk 2 (sorted by chunk).
/// let mut sum = 0;
/// view.split(&[ChunkRequest::read(0, ()), ChunkRequest::write(2, ())], |(), chunk| {
///     match chunk {
///         tutti_rt_claim::Chunk::Read(c) => sum += c.iter().sum::<u32>(),
///         tutti_rt_claim::Chunk::Write(c) => c.fill(sum),
///     }
/// });
/// drop(view);
/// drop(split);
/// assert_eq!(samples, [1, 2, 30, 4, 3, 3]);
/// ```
#[derive(Debug)]
pub struct SplitRw<'a, T> {
    base: *mut T,
    chunks: usize,
    stride: usize,
    words: &'a [ClaimWord],
    _borrow: PhantomData<&'a mut [T]>,
}

// SAFETY: a `&SplitRw` hands out `&T` to several threads at once (so `T:
// Sync`) and `&mut T` to one at a time (so `T: Send`), per chunk, as
// `RwLock<T>: Sync` requires. The claim words enforce the exclusion.
unsafe impl<T: Send + Sync> Sync for SplitRw<'_, T> {}
// SAFETY: sending the split sends the `&mut [T]` it was built from.
unsafe impl<T: Send> Send for SplitRw<'_, T> {}

impl<'a, T> SplitRw<'a, T> {
    /// Splits `items` into chunks of `stride` elements (a trailing partial chunk
    /// is not reachable), taking one claim word for each chunk from `table`;
    /// every word starts released.
    ///
    /// # Panics
    ///
    /// If `stride` is zero, or `table` has fewer words than there are
    /// chunks.
    pub fn new(items: &'a mut [T], stride: usize, table: &'a mut ClaimTable) -> Self {
        assert!(stride > 0, "a zero stride");
        let chunks = items.len() / stride;
        let words = table.reset(chunks);
        Self {
            base: items.as_mut_ptr(),
            chunks,
            stride,
            words,
            _borrow: PhantomData,
        }
    }

    /// Returns a view for one thread.
    ///
    /// The view takes shared or exclusive claims on chunks as you touch them,
    /// records them in `held`, and releases them all when it is dropped. See
    /// [`RwView`].
    ///
    /// # Panics
    ///
    /// If `held` is already in use by another live view.
    pub fn view<'v>(&'v self, held: &'v ClaimBuffer) -> RwView<'v, T> {
        // Two live views on one list would each find the other's claims and
        // hand out a second reference to a chunk the first holds.
        assert!(
            !held.in_use.replace(true),
            "a held list already in use by a view"
        );
        held.len.set(0);
        RwView { split: self, held }
    }

    /// # Safety
    ///
    /// `i < chunks`, and the caller holds a claim on chunk `i` that allows
    /// the reference it makes of the result, for as long as it lives.
    unsafe fn chunk_ptr(&self, i: usize) -> *mut T {
        debug_assert!(i < self.chunks);
        // SAFETY: `i < chunks` and `chunks * stride <= items.len()`.
        unsafe { self.base.add(i * self.stride) }
    }
}

/// A buffer that an [`RwView`] uses to remember its claims.
///
/// Create it on a control thread with room for the most claims one view will
/// hold; a view that would exceed it panics. Because the room is allocated here,
/// a view never allocates. One `ClaimBuffer` serves one view at a time and cannot be
/// shared between threads.
pub struct ClaimBuffer {
    entries: Box<[Cell<u32>]>,
    len: Cell<usize>,
    /// A view is using it.
    in_use: Cell<bool>,
}

impl ClaimBuffer {
    /// Creates a buffer with room for `capacity` claims at once. Allocates.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            entries: (0..capacity).map(|_| Cell::new(0)).collect(),
            len: Cell::new(0),
            in_use: Cell::new(false),
        }
    }
}

impl std::fmt::Debug for ClaimBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaimBuffer")
            .field("capacity", &self.entries.len())
            .field("len", &self.len.get())
            .finish()
    }
}

/// One thread's access to a [`SplitRw`].
///
/// It has the shape of a plain `&mut [T]` cut into chunks: read a chunk through
/// `&self` ([`get`](Self::get)), write one through `&mut self`
/// ([`get_mut`](Self::get_mut)), and borrow several at once with
/// [`split`](Self::split). Each chunk is claimed the first time the view
/// touches it and released when the view drops; a chunk the view already holds
/// is not claimed again.
///
/// It is neither `Send` nor `Sync`, because it records its claims in a [`ClaimBuffer`]
/// that belongs to one thread.
#[derive(Debug)]
#[must_use = "its claims are released when it drops"]
pub struct RwView<'v, T> {
    split: &'v SplitRw<'v, T>,
    held: &'v ClaimBuffer,
}

/// An entry's mode bit in [`ClaimBuffer`].
const HELD_WRITE: u32 = 1 << 31;

impl<'v, T> RwView<'v, T> {
    fn find(&self, i: usize) -> Option<usize> {
        let n = self.held.len.get();
        self.held.entries[..n]
            .iter()
            .position(|e| (e.get() & !HELD_WRITE) as usize == i)
    }

    /// Panic unless the view has room for one more claim. Called before a
    /// claim is taken, so a full `ClaimBuffer` never leaves a claim with no entry.
    fn ensure_room(&self) {
        assert!(
            self.held.len.get() < self.held.entries.len(),
            "a view holding more than its {} claims",
            self.held.entries.len()
        );
    }

    fn record(&self, entry: u32) {
        let n = self.held.len.get();
        self.ensure_room();
        self.held.entries[n].set(entry);
        self.held.len.set(n + 1);
    }

    fn check(&self, i: usize) {
        assert!(i < self.split.chunks, "chunk {i} of {}", self.split.chunks);
        assert!(i < HELD_WRITE as usize, "chunk index {i} too large");
    }

    /// Take (or find) a shared claim on chunk `i`.
    fn acquire_read(&self, i: usize) -> Result<(), ClaimConflict> {
        self.check(i);
        if self.find(i).is_none() {
            self.ensure_room();
            claim_shared(&self.split.words[i], i)?;
            self.record(i as u32);
        }
        Ok(())
    }

    /// Take (or find, or upgrade to) an exclusive claim on chunk `i`.
    fn acquire_write(&self, i: usize) -> Result<(), ClaimConflict> {
        self.check(i);
        match self.find(i) {
            Some(k) => {
                let e = self.held.entries[k].get();
                if e & HELD_WRITE == 0 {
                    upgrade(&self.split.words[i], i)?;
                    self.held.entries[k].set(e | HELD_WRITE);
                }
            }
            None => {
                self.ensure_room();
                claim_exclusive(&self.split.words[i], i)?;
                self.record(i as u32 | HELD_WRITE);
            }
        }
        Ok(())
    }

    /// Returns chunk `i` as a shared slice, or [`ClaimConflict`] if another view
    /// holds it exclusively.
    ///
    /// # Errors
    ///
    /// [`ClaimConflict`] if another view holds chunk `i` exclusively.
    ///
    /// # Panics
    ///
    /// If `i` is out of range, or the view already holds as many claims as
    /// its [`ClaimBuffer`] has room for.
    #[inline]
    pub fn try_get(&self, i: usize) -> Result<&[T], ClaimConflict> {
        self.acquire_read(i)?;
        // SAFETY: `i < chunks` (checked), and this view holds a claim on
        // chunk `i` until it drops. Any exclusive claim it holds is its own,
        // and every `&mut` this view hands out borrows it mutably, so none is
        // alive while `&self` is borrowed here.
        Ok(unsafe { std::slice::from_raw_parts(self.split.chunk_ptr(i), self.split.stride) })
    }

    /// Returns chunk `i` as a shared slice.
    ///
    /// # Panics
    ///
    /// As [`try_get`](Self::try_get), and on a [`ClaimConflict`].
    #[inline]
    #[track_caller]
    pub fn get(&self, i: usize) -> &[T] {
        self.try_get(i).unwrap_or_else(|e| panic!("{e}"))
    }

    /// Returns chunk `i` as a mutable slice, or [`ClaimConflict`] if another view
    /// holds any claim on it.
    ///
    /// # Errors
    ///
    /// [`ClaimConflict`] if another view holds any claim on chunk `i`.
    ///
    /// # Panics
    ///
    /// As [`try_get`](Self::try_get).
    #[inline]
    pub fn try_get_mut(&mut self, i: usize) -> Result<&mut [T], ClaimConflict> {
        self.acquire_write(i)?;
        // SAFETY: `i < chunks`, and this view holds the only claim on chunk
        // `i` (an exclusive one) until it drops. `&mut self` means no other
        // reference this view handed out is alive.
        Ok(unsafe { std::slice::from_raw_parts_mut(self.split.chunk_ptr(i), self.split.stride) })
    }

    /// Returns chunk `i` as a mutable slice.
    ///
    /// # Panics
    ///
    /// As [`try_get_mut`](Self::try_get_mut), and on a [`ClaimConflict`].
    #[inline]
    #[track_caller]
    pub fn get_mut(&mut self, i: usize) -> &mut [T] {
        self.try_get_mut(i).unwrap_or_else(|e| panic!("{e}"))
    }

    /// Borrows several chunks at once: each [`ChunkRequest`] is claimed as a write or
    /// a read as the request says, and handed to `f` with its tag as a
    /// [`Chunk::Write`] or [`Chunk::Read`].
    ///
    /// `requests` must be **sorted by chunk**. Several reads of one chunk
    /// share it; a written chunk may appear once.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_claim::{Chunk, ClaimTable, ClaimBuffer, ChunkRequest, SplitRw};
    ///
    /// let mut table = ClaimTable::new(2);
    /// let held = ClaimBuffer::new(2);
    /// let mut data = [1_u32, 2, 3, 4];
    /// let split = SplitRw::new(&mut data, 2, &mut table);
    /// let mut view = split.view(&held);
    ///
    /// // Copy chunk 0 into chunk 1: a read and a write at once.
    /// let mut source = [0; 2];
    /// view.split(&[ChunkRequest::read(0, 0), ChunkRequest::write(1, 1)], |tag, chunk| match chunk {
    ///     Chunk::Read(c) => source.copy_from_slice(c),
    ///     Chunk::Write(c) => {
    ///         assert_eq!(tag, 1);
    ///         c.copy_from_slice(&source);
    ///     }
    /// });
    /// drop(view);
    /// drop(split);
    /// assert_eq!(data, [1, 2, 1, 2]);
    /// ```
    ///
    /// # Panics
    ///
    /// If `requests` is unsorted, a written chunk appears twice or is also
    /// read (never an aliased reference), or on a [`ClaimConflict`], an
    /// out-of-range chunk or a full [`ClaimBuffer`]. Requests are handled in order,
    /// so `f` has already run for the requests before the one that panics.
    #[track_caller]
    pub fn split<'s, R: Copy>(
        &'s mut self,
        requests: &[ChunkRequest<R>],
        mut f: impl FnMut(R, Chunk<'s, T>),
    ) {
        let split = self.split;
        // The previous request's chunk and access: sorted order puts every
        // request on one chunk next to each other, so adjacent pairs cover
        // them all.
        let mut prev: Option<(usize, Access)> = None;
        for &ChunkRequest {
            chunk: i,
            access,
            tag,
        } in requests
        {
            if let Some((pi, pa)) = prev {
                assert!(pi <= i, "split requests are not sorted");
                assert!(
                    pi != i || (pa == Access::Read && access == Access::Read),
                    "chunk {i} is written and also borrowed elsewhere in one split"
                );
            }
            prev = Some((i, access));
            let claimed = match access {
                Access::Write => self.acquire_write(i),
                Access::Read => self.acquire_read(i),
            };
            if let Err(e) = claimed {
                panic!("{e}");
            }
            // SAFETY: chunk `i` is in range and this view holds a claim on it
            // in the mode `access` (just taken). Requests before this one
            // were checked pairwise in sorted order, and this one against its
            // predecessor, so no reference already made in this call overlaps
            // this one: a written chunk is named by no request before it, and
            // a later duplicate is refused before it makes a second
            // reference. `&'s mut self` keeps every other reference from this
            // view dead for `'s`.
            let p = unsafe { split.chunk_ptr(i) };
            match access {
                Access::Write => {
                    // SAFETY: `p` is chunk `i`'s base from `chunk_ptr` above,
                    // and a chunk is `split.stride` initialized elements
                    // inside one allocation. The write claim taken for `i` and
                    // the pairwise check argued there make this the only live
                    // reference to it.
                    f(
                        tag,
                        Chunk::Write(unsafe { std::slice::from_raw_parts_mut(p, split.stride) }),
                    );
                }
                Access::Read => {
                    // SAFETY: as above for the extent of the chunk; the read
                    // claim taken for `i` keeps any writer of it out, and no
                    // request in this call writes it (the pairwise check
                    // refuses a chunk both written and borrowed again), so a
                    // shared reference is unaliased by any mutable one for its
                    // duration.
                    f(
                        tag,
                        Chunk::Read(unsafe { std::slice::from_raw_parts(p, split.stride) }),
                    );
                }
            }
        }
    }
}

/// How a [`ChunkRequest`] takes its chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Access {
    /// A shared claim: any number of views read the chunk at once.
    Read,
    /// An exclusive claim: one view alone holds the chunk.
    Write,
}

/// A request for one chunk in [`RwView::split`], with a `tag` that comes back
/// with the chunk. Build it with [`ChunkRequest::read`] or [`ChunkRequest::write`].
#[derive(Clone, Copy, Debug)]
pub struct ChunkRequest<R> {
    chunk: usize,
    access: Access,
    tag: R,
}

impl<R> ChunkRequest<R> {
    /// A read of chunk `chunk`, handed back as [`Chunk::Read`] with `tag`.
    pub fn read(chunk: usize, tag: R) -> Self {
        Self {
            chunk,
            access: Access::Read,
            tag,
        }
    }

    /// A write of chunk `chunk`, handed back as [`Chunk::Write`] with `tag`.
    pub fn write(chunk: usize, tag: R) -> Self {
        Self {
            chunk,
            access: Access::Write,
            tag,
        }
    }
}

/// A chunk [`RwView::split`] hands out, in the mode its request asked for.
#[derive(Debug)]
pub enum Chunk<'s, T> {
    /// A shared chunk.
    Read(&'s [T]),
    /// An exclusive chunk.
    Write(&'s mut [T]),
}

impl<T> Drop for RwView<'_, T> {
    fn drop(&mut self) {
        let n = self.held.len.get();
        for e in &self.held.entries[..n] {
            let e = e.get();
            let word = &self.split.words[(e & !HELD_WRITE) as usize];
            if e & HELD_WRITE != 0 {
                word.release_exclusive();
            } else {
                word.release_shared();
            }
        }
        self.held.len.set(0);
        self.held.in_use.set(false);
    }
}

#[cfg(all(test, not(loom)))]
mod tests;

impl<'s, T> core::fmt::Debug for ClaimElementGuard<'s, T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ClaimElementGuard").finish_non_exhaustive()
    }
}
