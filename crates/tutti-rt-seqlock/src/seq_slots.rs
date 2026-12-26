//! [`seq_slots`] and the writer and reader it returns.

use std::sync::Arc;

use crate::sync::{AtomicU32, AtomicU64, Ordering, fence};
use bytemuck::{NoUninit, Pod, Zeroable};
use tutti_rt_metrics::{Gauge, GaugeWriter, gauge};

use crate::{Attempt, SeqLockReader, SeqLockWriter};

/// A slot's cell: the value and the epoch of the write that stored it. Packed,
/// so the cell has no padding for any `T` and is plain bytes (`Pod`).
#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C, packed)]
struct Stamped<T> {
    value: T,
    epoch: u32,
}

/// Slots per word of the changed set: one bit each.
const BITS: usize = u64::BITS as usize;

/// Whether serial `a` is before serial `b`, as 32-bit serial numbers.
const fn before(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

/// A count of the writes to a slot array, used to tell how far the reader has got.
///
/// The writer reports its count as [`written`](SeqSlotsWriter::written). The reader reports how far
/// it has drained as [`swept`](SeqSlotsReader::swept). Once `swept`
/// [has reached](Self::has_reached) a `written`, a drain has collected each slot's latest write up
/// to it: passed it to your closure, or dropped it as stale by a new epoch. A drain that a write
/// overlapped does not move `swept`, so it lags and never runs ahead.
///
/// The count is 32 bits and wraps around. It is a `#[repr(transparent)]` [`NoUninit`] value, so a
/// `Gauge<Generation>` (from `tutti_rt_metrics::gauge`) can carry it: the thread with the reader
/// sets its `swept` there, and the writer's side reads it.
///
/// # Examples
///
/// ```
/// use tutti_rt_seqlock::seq_slots;
///
/// let (mut writer, mut reader) = seq_slots::<u32>(1);
/// writer.write(0, 1);
/// assert!(!reader.swept().has_reached(writer.written()));
/// reader.drain(|_, _, _| {});
/// assert!(reader.swept().has_reached(writer.written()));
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, NoUninit)]
#[repr(transparent)]
pub struct Generation(u32);

impl Generation {
    /// Creates a generation from its number, such as one received from another thread.
    ///
    /// The writer and the reader make their own.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::Generation;
    ///
    /// assert_eq!(Generation::new(3).get(), 3);
    /// ```
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the number.
    ///
    /// See [`new`](Self::new) for an example.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Returns the generation after this one.
    ///
    /// The number wraps, so `u32::MAX` is followed by zero, which
    /// [has reached](Self::has_reached) it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::Generation;
    ///
    /// let last = Generation::new(u32::MAX);
    /// assert_eq!(last.next(), Generation::new(0));
    /// assert!(last.next().has_reached(last));
    /// ```
    #[must_use]
    pub const fn next(self) -> Self {
        Self(self.0.wrapping_add(1))
    }

    /// Returns `true` if this generation is `other` or later.
    ///
    /// The numbers are compared as serial numbers, which is exact while the two are less than
    /// `2^31` writes apart.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::Generation;
    ///
    /// assert!(Generation::new(5).has_reached(Generation::new(5)));
    /// assert!(!Generation::new(4).has_reached(Generation::new(5)));
    /// ```
    #[must_use]
    pub const fn has_reached(self, other: Self) -> bool {
        !before(self.0, other.0)
    }
}

/// The number of times a slot array has been reset.
///
/// [`new_epoch`](SeqSlotsWriter::new_epoch) starts a new epoch and makes every earlier write stale.
/// Each write stores its epoch beside its value, and a drain drops a value from an earlier one.
///
/// [`SeqSlotsReader::epoch`] returns it, a `Gauge<Epoch>` from
/// [`epoch_reader`](SeqSlotsReader::epoch_reader) shows it to another thread, and a drain's closure
/// gets the one its values were checked against.
///
/// The number is 32 bits and wraps around. It is a `#[repr(transparent)]` [`NoUninit`] value, like
/// [`Generation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, NoUninit)]
#[repr(transparent)]
pub struct Epoch(u32);

impl Epoch {
    /// Returns the number.
    ///
    /// See [`SeqSlotsReader::epoch`] for an example.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Returns `true` if this epoch is earlier than `other`.
    ///
    /// The numbers are compared as serial numbers, which is exact while the two are less than
    /// `2^31` epochs apart.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::seq_slots;
    ///
    /// let (mut writer, reader) = seq_slots::<u32>(1);
    /// let before = reader.epoch();
    /// writer.new_epoch();
    /// assert!(before.is_before(reader.epoch()));
    /// ```
    #[must_use]
    pub const fn is_before(self, other: Self) -> bool {
        before(self.0, other.0)
    }
}

/// Creates `len` slots that each keep their latest value, with one writer and one reader.
///
/// The writer overwrites a slot with [`write`](SeqSlotsWriter::write). The reader's
/// [`drain`](SeqSlotsReader::drain) calls your closure once for each slot written since the last
/// drain, with its newest value. A slot written twice is passed once: nothing queues, so nothing
/// fills up.
///
/// Use it for many settings or readings where only the current value matters. After this call,
/// neither side allocates, locks or waits, so either can be on the audio thread. `T` must be
/// [`Pod`]: plain data with no padding and any bit pattern valid.
///
/// # Examples
///
/// ```
/// use tutti_rt_seqlock::seq_slots;
///
/// let (mut writer, mut reader) = seq_slots::<f32>(4);
/// writer.write(1, 0.5);
/// writer.write(1, 0.75); // replaces the 0.5 nobody has drained
/// writer.write(3, -1.0);
///
/// let mut got = Vec::new();
/// reader.drain(|slot, value, _epoch| got.push((slot, value)));
/// assert_eq!(got, [(1, 0.75), (3, -1.0)]);
///
/// // Nothing new since the last drain.
/// reader.drain(|_, _, _| panic!("nothing was written"));
/// ```
///
/// Making old values stale, for example after restoring a saved state:
///
/// ```
/// use tutti_rt_seqlock::seq_slots;
///
/// let (mut writer, mut reader) = seq_slots::<f32>(4);
/// writer.write(0, 9.0);
/// writer.new_epoch();
/// reader.drain(|_, _, _| panic!("the write is stale"));
/// ```
#[must_use]
pub fn seq_slots<T: Pod>(len: usize) -> (SeqSlotsWriter<T>, SeqSlotsReader<T>) {
    let cells: Vec<SeqLockWriter<Stamped<T>>> = (0..len).map(|_| SeqLockWriter::new()).collect();
    let readers = cells.iter().map(SeqLockWriter::reader).collect();
    let (epoch_writer, epoch) = gauge(Epoch(0));
    let dirty = Arc::new(AtomicU32::new(0));
    let words = len.div_ceil(BITS);
    let changed: Arc<[AtomicU64]> = (0..words).map(|_| AtomicU64::new(0)).collect();
    (
        SeqSlotsWriter {
            cells,
            epoch: 0,
            epoch_word: epoch_writer,
            generation: 0,
            changed: Arc::clone(&changed),
            dirty: Arc::clone(&dirty),
        },
        SeqSlotsReader {
            cells: readers,
            seen: vec![0; len],
            scratch: Vec::with_capacity(len),
            epoch,
            generation: 0,
            changed,
            pending: vec![0; words],
            dirty,
        },
    )
}

/// The writing side of the slot array from [`seq_slots`].
///
/// It is not `Clone`, and its methods take `&mut self`, so two writes never overlap.
///
/// # Memory ordering of `new_epoch`
///
/// A thread that sees anything you do after [`new_epoch`](Self::new_epoch) returns also sees the
/// new epoch. So an old value is never passed on after the update that made it stale.
///
/// Precisely: `new_epoch` ends with a `SeqCst` fence, and the reader has the matching `SeqCst`
/// fence between its slot reads and its epoch load. This is fence-to-fence ordering for a relaxed
/// observation, not a store-then-load pair.
// How a drain finds what changed.
//
// Each slot is a `SeqLockWriter` and `SeqLockReader` pair, so copying works as theirs does.
// This type adds the epoch and the generation.
//
// After each write, the writer sets the slot's bit in a shared set and then bumps the generation.
// The reader loads the generation first and looks further only when it has changed. So a drain with
// nothing new is one load.
//
// Otherwise it takes the set bits and reads only those slots: one load per 64 slots and one copy
// per changed slot. A slot a write tore keeps its bit. The reader records the generation only when
// no write overlapped, so the next drain reads that slot again and never misses it.
pub struct SeqSlotsWriter<T: Pod> {
    // The loom models in `tests/seq_slots_loom.rs` fail without the writer's fence; loom does not
    // reorder loads, so it cannot show the reader's.
    cells: Vec<SeqLockWriter<Stamped<T>>>,
    /// The epoch of the writes made now.
    epoch: u32,
    /// The epoch of the last [`new_epoch`](Self::new_epoch), which the reader loads.
    epoch_word: GaugeWriter<Epoch>,
    /// Counts the writes (wrapping), stored after each cell write.
    generation: u32,
    /// A bit per slot written and not yet taken by the reader.
    changed: Arc<[AtomicU64]>,
    dirty: Arc<AtomicU32>,
}

impl<T: Pod> SeqSlotsWriter<T> {
    /// Overwrites slot `index` with `value`. It does not allocate, lock or wait.
    ///
    /// # Panics
    ///
    /// If `index` is not less than the number of slots.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::seq_slots;
    ///
    /// let (mut writer, mut reader) = seq_slots::<u32>(2);
    /// writer.write(1, 7);
    /// reader.drain(|slot, value, _| assert_eq!((slot, value), (1, 7)));
    /// ```
    pub fn write(&mut self, index: usize, value: T) {
        self.cells[index].write(Stamped {
            value,
            epoch: self.epoch,
        });
        // After the cell write: a reader that takes the bit and then reads the
        // cell sees the write.
        self.changed[index / BITS].fetch_or(1 << (index % BITS), Ordering::Release);
        // After the bit: a reader that loads this generation finds the bit.
        self.generation = self.generation.wrapping_add(1);
        self.dirty.store(self.generation, Ordering::Release);
    }

    /// Returns how many writes there have been, as a [`Generation`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::{Generation, seq_slots};
    ///
    /// let (mut writer, _reader) = seq_slots::<u32>(1);
    /// writer.write(0, 1);
    /// assert_eq!(writer.written(), Generation::new(1));
    /// ```
    #[must_use]
    pub const fn written(&self) -> Generation {
        Generation(self.generation)
    }

    /// Makes every write so far stale: no drain that sees the new epoch passes it on.
    ///
    /// Use it when the state behind the values is replaced. Its
    /// [memory ordering](Self#memory-ordering-of-new_epoch) covers what you do after it returns.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::seq_slots;
    ///
    /// let (mut writer, reader) = seq_slots::<u32>(1);
    /// assert_eq!(reader.epoch().get(), 0);
    /// writer.new_epoch();
    /// assert_eq!(reader.epoch().get(), 1);
    /// ```
    pub fn new_epoch(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.epoch_word.set(Epoch(self.epoch));
        // Synchronises with the reader's fence before its epoch load.
        fence(Ordering::SeqCst);
    }
}

/// Tells a draining thread that another is in the middle of an update of several steps.
///
/// The updating thread calls [`begin`](Self::begin) before it writes and drops the returned
/// [`WriteGuard`] when done. [`drain_guarded`](SeqSlotsReader::drain_guarded) then reports whether
/// an update is unfinished, so the drainer can keep the values rather than act on them. Clones
/// share one count.
///
/// # Examples
///
/// ```
/// use tutti_rt_seqlock::{WriteGuards, seq_slots};
///
/// let (mut writer, mut reader) = seq_slots::<u32>(1);
/// let guards = WriteGuards::default();
///
/// let guard = guards.begin();
/// writer.write(0, 7);
/// let mut seen = 0;
/// assert!(reader.drain_guarded(&guards, |_, v, _| seen = v)); // unfinished: keep the value
/// assert_eq!(seen, 7);
///
/// drop(guard);
/// assert!(!reader.drain_guarded(&guards, |_, _, _| {}));
/// ```
#[derive(Clone, Debug, Default)]
pub struct WriteGuards(Arc<AtomicU32>);

impl WriteGuards {
    /// Starts a guard, which lasts until the returned [`WriteGuard`] is dropped.
    ///
    /// Call it before the writes it covers, and order the writer after it (under a lock, say). A
    /// drain that passes on any of those writes then sees the guard: the count is changed with a
    /// release operation. See [`WriteGuards`] for an example.
    pub fn begin(&self) -> WriteGuard {
        self.0.fetch_add(1, Ordering::AcqRel);
        WriteGuard(Arc::clone(&self.0))
    }

    fn in_force(&self) -> bool {
        self.0.load(Ordering::Acquire) != 0
    }
}

/// A guard from [`WriteGuards::begin`]. It ends when you drop it.
#[derive(Debug)]
#[must_use = "a write guard ends when it is dropped"]
pub struct WriteGuard(Arc<AtomicU32>);

impl Drop for WriteGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The reading side of the slot array from [`seq_slots`].
///
/// [`drain`](Self::drain) passes on each slot written since the last drain.
pub struct SeqSlotsReader<T: Pod> {
    cells: Vec<SeqLockReader<Stamped<T>>>,
    /// The sequence of the last write each slot gave up, per slot.
    seen: Vec<u64>,
    /// The cells [`collect`](Self::collect) read, reserved for every slot.
    scratch: Vec<(usize, Stamped<T>)>,
    epoch: Gauge<Epoch>,
    /// The generation of the last sweep that no write overlapped.
    generation: u32,
    /// A bit per slot written and not yet taken here.
    changed: Arc<[AtomicU64]>,
    /// The bits taken from `changed` whose slot is still to be read: a write
    /// tore the last copy.
    pending: Vec<u64>,
    dirty: Arc<AtomicU32>,
}

impl<T: Pod> SeqSlotsReader<T> {
    /// Calls `apply` with the index and latest value of each slot written since the last drain.
    ///
    /// It skips values that [`new_epoch`](SeqSlotsWriter::new_epoch) made stale. It reads each slot
    /// once and never retries: a slot a write overlaps is read on the next drain. It does not
    /// allocate, lock or wait.
    ///
    /// The third argument is the epoch that each value was checked against. Keep it with a value
    /// you use later, and compare it with [`epoch`](Self::epoch).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::seq_slots;
    ///
    /// let (mut writer, mut reader) = seq_slots::<u32>(2);
    /// writer.write(0, 4);
    /// let mut got = None;
    /// reader.drain(|_, value, epoch| got = Some((value, epoch.get())));
    /// assert_eq!(got, Some((4, 0)));
    /// ```
    ///
    /// # Panics
    ///
    /// It does not panic itself. A panic in `apply` goes on to the caller: the value it was given
    /// counts as passed on, and the slots not yet given to it come at the next drain, with
    /// [`swept`](Self::swept) where it was until they have.
    pub fn drain(&mut self, apply: impl FnMut(usize, T, Epoch)) {
        let before = self.generation;
        self.collect();
        self.finish(before, apply);
    }

    /// Drains as [`drain`](Self::drain) does, then returns `true` if a guard of `guards` is active.
    ///
    /// The check is made after the slots are read. A write that was made after a guard began, and
    /// that this drain passes on, finds the guard still counted here unless it has ended. See
    /// [`WriteGuards`] for an example.
    pub fn drain_guarded(
        &mut self,
        guards: &WriteGuards,
        apply: impl FnMut(usize, T, Epoch),
    ) -> bool {
        self.drain(apply);
        guards.in_force()
    }

    /// Returns how far the drains have got: the [`Generation`] of the last drain no write
    /// overlapped.
    ///
    /// Once it [has reached](Generation::has_reached) a [`SeqSlotsWriter::written`], each slot's
    /// latest write up to that one has been passed to a drain's closure, or dropped as stale by a
    /// new epoch.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::seq_slots;
    ///
    /// let (mut writer, mut reader) = seq_slots::<u32>(1);
    /// writer.write(0, 1);
    /// let asked = writer.written();
    /// assert!(!reader.swept().has_reached(asked)); // not drained yet
    /// reader.drain(|_, _, _| {});
    /// assert!(reader.swept().has_reached(asked));
    /// ```
    #[must_use]
    pub const fn swept(&self) -> Generation {
        Generation(self.generation)
    }

    /// Returns the current epoch: how many times [`new_epoch`](SeqSlotsWriter::new_epoch) was
    /// called.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::seq_slots;
    ///
    /// let (mut writer, reader) = seq_slots::<u32>(1);
    /// writer.new_epoch();
    /// writer.new_epoch();
    /// assert_eq!(reader.epoch().get(), 2);
    /// ```
    #[must_use]
    pub fn epoch(&self) -> Epoch {
        self.epoch.get()
    }

    /// Returns a `Gauge` of the current epoch, for a thread that does not have the reader.
    ///
    /// That thread can then learn that a reset happened.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_seqlock::seq_slots;
    ///
    /// let (mut writer, reader) = seq_slots::<u32>(1);
    /// let elsewhere = reader.epoch_reader();
    /// writer.new_epoch();
    /// assert_eq!(elsewhere.get(), reader.epoch());
    /// ```
    #[must_use]
    pub fn epoch_reader(&self) -> Gauge<Epoch> {
        self.epoch.clone()
    }

    /// Phase one: reads every slot a write has changed into the scratch buffer.
    fn collect(&mut self) {
        // Before the reads, and recorded only when no slot was contended.
        let generation = self.dirty.load(Ordering::Acquire);
        if generation == self.generation {
            return;
        }
        let mut contended = false;
        for (word, (changed, pending)) in self.changed.iter().zip(&mut self.pending).enumerate() {
            // Only this reader clears a bit, and the generation's load already
            // orders this one after the bits of the writes it counts, so a
            // relaxed load misses none of them.
            if changed.load(Ordering::Relaxed) != 0 {
                *pending |= changed.swap(0, Ordering::Acquire);
            }
            let mut bits = *pending;
            while bits != 0 {
                let bit = bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let slot = word * BITS + bit;
                match self.cells[slot].read_once() {
                    Attempt::Stable(sequence, stamped) => {
                        *pending &= !(1 << bit);
                        // The same write again: its copy was taken before its bit.
                        if sequence != self.seen[slot] {
                            self.seen[slot] = sequence;
                            // At most one per slot, within the reserved room.
                            self.scratch.push((slot, stamped));
                        }
                    }
                    // A bit is set after its slot's first write, so only `Torn`
                    // comes here.
                    Attempt::Unwritten | Attempt::Torn => contended = true,
                }
            }
        }
        if !contended {
            self.generation = generation;
        }
    }

    /// Phases two and three: loads the epoch once, after every read, and applies
    /// the collected cells it does not make stale. `before` is the generation
    /// from before they were collected.
    fn finish(&mut self, before: u32, mut apply: impl FnMut(usize, T, Epoch)) {
        if self.scratch.is_empty() {
            return;
        }
        // Synchronises with the fence that ends `new_epoch`: the reads are
        // ordered before the epoch load.
        fence(Ordering::SeqCst);
        let epoch = self.epoch.get();
        let mut unapplied = Unapplied {
            cells: self.scratch.drain(..),
            seen: &mut self.seen,
            pending: &mut self.pending,
            generation: &mut self.generation,
            before,
        };
        for (slot, stamped) in unapplied.cells.by_ref() {
            let (value, written) = (stamped.value, Epoch(stamped.epoch));
            if !written.is_before(epoch) {
                apply(slot, value, epoch);
            }
        }
    }
}

/// The collected cells not yet passed on. What is left of them when it drops, which is only
/// when `apply` unwinds, is marked to be read again.
struct Unapplied<'a, T: Pod> {
    cells: std::vec::Drain<'a, (usize, Stamped<T>)>,
    seen: &'a mut [u64],
    pending: &'a mut [u64],
    generation: &'a mut u32,
    before: u32,
}

impl<T: Pod> Drop for Unapplied<'_, T> {
    fn drop(&mut self) {
        for (slot, _) in self.cells.by_ref() {
            // No write has this sequence, so the slot's is new again.
            self.seen[slot] = 0;
            self.pending[slot / BITS] |= 1 << (slot % BITS);
            *self.generation = self.before;
        }
    }
}

impl<T: Pod> std::fmt::Debug for SeqSlotsWriter<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SeqSlotsWriter")
            .field("slots", &self.cells.len())
            .field("epoch", &self.epoch)
            .finish_non_exhaustive()
    }
}

impl<T: Pod> std::fmt::Debug for SeqSlotsReader<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SeqSlotsReader")
            .field("slots", &self.cells.len())
            .finish_non_exhaustive()
    }
}

#[cfg(all(test, not(loom)))]
mod tests;
