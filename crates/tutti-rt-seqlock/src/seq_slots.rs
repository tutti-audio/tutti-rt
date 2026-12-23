//! [`seq_slots`] and the two halves it returns; the contract is documented on them.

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

/// A count of a slot array's writes, as a wrapping 32-bit serial.
///
/// The writer reports its count as [`SeqSlotsWriter::written`] and the reader
/// reports how far it has swept as [`SeqSlotsReader::swept`]. Once `swept` has
/// reached a `written` (see [`has_reached`](Self::has_reached)), every slot's
/// latest write up to it has been collected by a drain: handed to the drain's
/// callback, or dropped as stale by a new epoch. A sweep that a write overlapped
/// does not move `swept`, so it lags and never runs ahead.
///
/// It is a `#[repr(transparent)]` 32-bit [`NoUninit`] value, so a
/// `Gauge<Generation>` (from `tutti_rt_metrics::gauge`) carries one to another
/// thread: the holder of a reader publishes its `swept` there, and the writer's
/// side reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, NoUninit)]
#[repr(transparent)]
pub struct Generation(u32);

impl Generation {
    /// Creates a generation from its raw number, for code that receives one from
    /// another thread (for example from a `Gauge<Generation>`). The two ends
    /// make their own.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the raw serial.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Returns the generation one after this one. The serial wraps, so
    /// `u32::MAX` is followed by zero, which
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

    /// Returns `true` if this generation is `other` or later, as serial
    /// numbers: exact while the two are less than `2^31` writes apart.
    #[must_use]
    pub const fn has_reached(self, other: Self) -> bool {
        !before(self.0, other.0)
    }
}

/// A slot array's epoch: the number of [`SeqSlotsWriter::new_epoch`] calls so
/// far, as a wrapping 32-bit serial.
///
/// [`new_epoch`](SeqSlotsWriter::new_epoch) ends the current epoch and makes every
/// write before it stale. Each write stores the epoch it was made in beside its
/// value, so a copy is one write's value with that write's epoch; a drain drops
/// a copy from an earlier epoch. Epochs are 32 bits and compare as serial
/// numbers, so they wrap.
///
/// [`SeqSlotsReader::epoch`] and a `Gauge<Epoch>` ([`SeqSlotsReader::epoch_reader`])
/// read it, and a drain's callback gets the one the drain checked its values
/// against. It is a `#[repr(transparent)]` 32-bit [`NoUninit`] value, like [`Generation`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, NoUninit)]
#[repr(transparent)]
pub struct Epoch(u32);

impl Epoch {
    /// Returns the raw serial.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Returns `true` if this epoch is earlier than `other`, as serial numbers:
    /// exact while the two are less than `2^31` epochs apart.
    #[must_use]
    pub const fn is_before(self, other: Self) -> bool {
        before(self.0, other.0)
    }
}

/// Creates an array of `len` independent latest-value slots, each holding a `T`,
/// and returns its one writer and its one reader.
///
/// The writer overwrites slot `i` with [`write(i, value)`](SeqSlotsWriter::write);
/// the reader's [`drain`](SeqSlotsReader::drain) calls your closure once for each
/// slot written since the last drain, with the newest value. A slot written
/// twice before a drain is yielded once: nothing queues, so nothing fills.
/// [`new_epoch`](SeqSlotsWriter::new_epoch) discards everything written so far:
/// a later `drain` yields none of it, which is how you make an old value stale
/// when state changes (for example after you restore a saved state). Neither
/// side allocates, locks or waits after this call, so the writer can live on the
/// audio thread (the thread a sound driver calls to fill each buffer).
///
/// `T` must be `Pod`: plain data with no padding and any bit pattern valid.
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
///
/// // A write made stale by a new epoch is never yielded.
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

/// The writing half of the slot array from [`seq_slots`]. `write(i, v)` replaces
/// slot `i`; `new_epoch` makes all earlier writes stale. Not `Clone`, and its
/// methods take `&mut self`, so two writes never overlap.
///
/// # Implementation notes
///
/// Each slot is a [`SeqLockWriter`] and [`SeqLockReader`] pair, so the copy protocol is
/// theirs; this type adds the epoch and the generation around it.
///
/// The writer sets the slot's bit in a shared set after every cell write, then
/// bumps a generation (wrapping, 32 bits). The reader loads the generation before
/// its reads and sweeps only when it differs from the one it last recorded, so a
/// drain over untouched slots is one load. A sweep takes the set's bits and reads
/// only the slots they name, so it costs one load per 64 slots and one copy per
/// changed slot. It keeps the bit of a copy a write tore, and records the
/// generation only after a sweep that no write overlapped, so the next drain
/// reads that slot again and never misses it.
///
/// `new_epoch` ends with a `SeqCst` fence, so that a thread that sees anything
/// you do after `new_epoch` returns also sees the new epoch: an old value is
/// never yielded after the update that made it stale. The reader has the
/// matching `SeqCst` fence between its slot reads and its epoch load. This is
/// fence-to-fence ordering for a relaxed observation, not a store-then-load pair.
/// The loom models in `tests/seq_slots_loom.rs` (in the repository) fail without
/// the writer's fence; loom does not reorder loads, so it cannot show the
/// reader's.
pub struct SeqSlotsWriter<T: Pod> {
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
    /// Overwrites slot `index` with `value`, in the current epoch. It does not
    /// allocate, lock or wait.
    ///
    /// # Panics
    ///
    /// If `index` is not below the slot count.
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

    /// Returns the generation of the last [`write`](Self::write): how many writes
    /// there have been, wrapping.
    #[must_use]
    pub const fn written(&self) -> Generation {
        Generation(self.generation)
    }

    /// Ends the epoch: every write made so far is stale, and no drain that
    /// observes this yields it.
    ///
    /// The `SeqCst` fence at the end orders the epoch store before anything the
    /// caller does after the call, and pairs with the reader's.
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

/// Lets one thread tell the draining thread that it is in the middle of a
/// multi-step update.
///
/// A thread calls [`begin`](Self::begin) before it starts writing and drops the
/// returned [`WriteGuard`] when done; [`SeqSlotsReader::drain_guarded`] reports
/// whether any guard was active after it read the slots, so the drainer can keep,
/// rather than act on, values that belong to an unfinished update. Clones share
/// one count.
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
/// assert!(reader.drain_guarded(&guards, |_, v, _| seen = v)); // a guard is active: keep the value
/// assert_eq!(seen, 7);
///
/// drop(guard);
/// assert!(!reader.drain_guarded(&guards, |_, _, _| {}));
/// ```
#[derive(Clone, Debug, Default)]
pub struct WriteGuards(Arc<AtomicU32>);

impl WriteGuards {
    /// Begins a write guard, which lasts until the returned [`WriteGuard`] is dropped. Call it
    /// before the writes it must cover are made, with the writer ordered after
    /// it (under a lock, say): the release makes the count visible to a drain
    /// that yields any of those writes.
    pub fn begin(&self) -> WriteGuard {
        self.0.fetch_add(1, Ordering::AcqRel);
        WriteGuard(Arc::clone(&self.0))
    }

    fn in_force(&self) -> bool {
        self.0.load(Ordering::Acquire) != 0
    }
}

/// A write guard [`WriteGuards::begin`] began: it ends when this is dropped, so a guard
/// never outlives its owner.
#[derive(Debug)]
#[must_use = "a write guard ends when it is dropped"]
pub struct WriteGuard(Arc<AtomicU32>);

impl Drop for WriteGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The reading half of the slot array from [`seq_slots`]: [`drain`](Self::drain)
/// yields each slot written since the last drain.
///
/// A drain reads each slot once and never retries: a slot that a write overlaps
/// is read on the next drain.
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
    /// Hands `apply` each slot written since the last drain, by index, with the
    /// value of its latest write, skipping what
    /// [`new_epoch`](SeqSlotsWriter::new_epoch) made stale. Reads each slot once
    /// and never retries: a slot a write overlaps is read on the next drain.
    /// Does not allocate, lock or wait.
    ///
    /// `apply` also gets the epoch the drain observed beside each value: the
    /// one every value it yields was checked against, so a caller that keeps a
    /// value past the drain knows which epoch it is valid in
    /// ([`epoch`](Self::epoch) says which is current later).
    pub fn drain(&mut self, apply: impl FnMut(usize, T, Epoch)) {
        self.collect();
        self.finish(apply);
    }

    /// Drains as [`drain`](Self::drain), then returns `true` if a guard of `guards`
    /// is in force **after** the drain's reads: a write the drain yields that
    /// was made after a guard began ([`WriteGuards::begin`], then the write) finds
    /// the guard in force here, so the caller keeps it rather than acting on it.
    pub fn drain_guarded(
        &mut self,
        guards: &WriteGuards,
        apply: impl FnMut(usize, T, Epoch),
    ) -> bool {
        self.drain(apply);
        guards.in_force()
    }

    /// Returns the generation of the last drain no write overlapped. Once it
    /// [has reached](Generation::has_reached) a [`SeqSlotsWriter::written`],
    /// every slot's latest write up to that one has been handed to a drain's
    /// callback, or dropped as stale by a new epoch.
    #[must_use]
    pub const fn swept(&self) -> Generation {
        Generation(self.generation)
    }

    /// Returns the epoch now: the number of [`new_epoch`](SeqSlotsWriter::new_epoch)
    /// calls so far, as a wrapping serial.
    #[must_use]
    pub fn epoch(&self) -> Epoch {
        self.epoch.get()
    }

    /// Returns a `Gauge` that shows the current epoch, for a thread that does
    /// not own the reader: the writer's `new_epoch` sets it, so that thread still
    /// learns that a reset happened.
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
    /// the collected cells it does not make stale.
    fn finish(&mut self, mut apply: impl FnMut(usize, T, Epoch)) {
        if self.scratch.is_empty() {
            return;
        }
        // Synchronises with the fence that ends `new_epoch`: the reads are
        // ordered before the epoch load.
        fence(Ordering::SeqCst);
        let epoch = self.epoch.get();
        for (slot, stamped) in self.scratch.drain(..) {
            let (value, written) = (stamped.value, Epoch(stamped.epoch));
            if !written.is_before(epoch) {
                apply(slot, value, epoch);
            }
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
