//! [`SeqSlotsWriter`] and [`SeqSlotsReader`]: an array of sequence cells, keyed
//! by slot index, that one thread overwrites in place and one thread drains,
//! with an epoch that makes every write before it stale.
//!
//! A slot holds the latest `T` written to it, so a newer write replaces an
//! older one nobody has drained: nothing queues, nothing fills. The reader
//! yields each slot written since its last drain once, with the value of its
//! latest write. Neither side allocates, locks or waits after construction.
//!
//! # The epoch
//!
//! [`SeqSlotsWriter::new_epoch`] ends the current epoch. Each write stores the
//! epoch it was made in beside its value, in the same cell, so a copy is one
//! write's value with that write's epoch. A drain loads the epoch once, after
//! it has read every slot, and drops a copy from an earlier epoch. Epochs are
//! 32 bits and compare as serial numbers, so they wrap.
//!
//! # The two fences
//!
//! A slot is a [`SeqWriter`] and [`SeqReader`] pair, so the copy protocol is
//! theirs (loom-checked in `tests/seq_cell_loom.rs`); this module adds the
//! epoch and the generation around it.
//!
//! The reader's `SeqCst` fence, between its slot reads and its epoch load,
//! synchronises with the `SeqCst` fence that ends
//! [`new_epoch`](SeqSlotsWriter::new_epoch), after its epoch store. This is
//! fence-to-fence ordering for a relaxed observation, not a store-then-load
//! pair: the reader's side is a load then a load. The pair orders the epoch store before
//! whatever the caller does after `new_epoch` returns (a plugin's `set_state`
//! the stale writes must not overwrite): a drain that observes that work
//! loads the new epoch, so a copy it read before the work is dropped, never
//! yielded after it. The model in `tests/seq_slots_loom.rs` fails without the
//! writer's fence; loom does not reorder loads, so it cannot show the
//! reader's.
//!
//! # The generation
//!
//! The writer bumps a generation (wrapping, 32 bits) after every cell write.
//! The reader loads it before the reads and sweeps only when it differs from
//! the one it last recorded, so a drain over untouched slots is one load. It
//! records the generation only after a sweep that no write overlapped, so a
//! copy a write tore is read again by the next drain and never missed.
//!
//! Both ends say where they are as a [`Generation`]:
//! [`SeqSlotsWriter::written`] and [`SeqSlotsReader::swept`]. Once `swept` has
//! reached a `written`, every slot's latest write up to it has been collected
//! by a drain, and so handed to the drain's callback or dropped as stale by a
//! new epoch. A sweep a write overlapped does not move `swept`, so it lags
//! and never runs ahead.
//!
//! The `loom` model in `tests/seq_slots_loom.rs` runs this code.

use std::sync::Arc;

use crate::sync::{AtomicU32, Ordering, fence};
use bytemuck::{Pod, Zeroable};
use tutti_rt_atomic_cell::AtomicWord;
use tutti_rt_gauge::{Gauge, GaugeWriter, gauge};

use crate::{Attempt, SeqReader, SeqWriter};

/// A slot's cell: the value and the epoch of the write that stored it. Packed,
/// so the cell has no padding for any `T` and is plain bytes (`Pod`).
#[derive(Clone, Copy, Pod, Zeroable)]
#[repr(C, packed)]
struct Stamped<T> {
    value: T,
    epoch: u32,
}

/// Whether serial `a` is before serial `b`, as 32-bit serial numbers.
const fn before(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) < 0
}

/// A count of a slot array's writes, as a wrapping 32-bit serial.
///
/// The writer's is [`SeqSlotsWriter::written`], the reader's
/// [`SeqSlotsReader::swept`]. It is an [`AtomicWord`] (its serial in the low 32
/// bits), so a `Gauge<Generation>` ([`tutti_rt_gauge::gauge`]) carries one to another thread: the holder of
/// a reader publishes its `swept` there, and the writer's side reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Generation(u32);

impl Generation {
    /// The generation a raw serial names: for the side that receives one
    /// another thread published. The two ends make their own.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// The raw serial.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Whether this generation is `other` or later, as serial numbers: exact
    /// while the two are less than `2^31` writes apart.
    #[must_use]
    pub const fn has_reached(self, other: Self) -> bool {
        !before(self.0, other.0)
    }
}

/// A slot array's epoch: the number of [`SeqSlotsWriter::new_epoch`] calls so
/// far, as a wrapping 32-bit serial.
///
/// [`SeqSlotsReader::epoch`] and a `Gauge<Epoch>` ([`SeqSlotsReader::epoch_watch`])
/// read it, and a drain's callback gets the one the drain checked its values
/// against. It is an [`AtomicWord`] (its serial in the low 32 bits).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Epoch(u32);

impl Epoch {
    /// The raw serial.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Whether this epoch is earlier than `other`, as serial numbers: exact
    /// while the two are less than `2^31` epochs apart.
    #[must_use]
    pub const fn is_before(self, other: Self) -> bool {
        before(self.0, other.0)
    }
}

impl AtomicWord for Generation {
    fn to_word(self) -> u64 {
        u64::from(self.0)
    }

    fn from_word(word: u64) -> Option<Self> {
        u32::try_from(word).ok().map(Self)
    }
}

impl AtomicWord for Epoch {
    fn to_word(self) -> u64 {
        u64::from(self.0)
    }

    fn from_word(word: u64) -> Option<Self> {
        u32::try_from(word).ok().map(Self)
    }
}

/// `len` empty slots holding a `T` each, as the writer and the reader.
#[must_use]
pub fn seq_slots<T: Pod>(len: usize) -> (SeqSlotsWriter<T>, SeqSlotsReader<T>) {
    let cells: Vec<SeqWriter<Stamped<T>>> = (0..len).map(|_| SeqWriter::new()).collect();
    let readers = cells.iter().map(SeqWriter::reader).collect();
    let (epoch_writer, epoch) = gauge(Epoch(0));
    let dirty = Arc::new(AtomicU32::new(0));
    (
        SeqSlotsWriter {
            cells,
            epoch: 0,
            epoch_word: epoch_writer,
            generation: 0,
            dirty: Arc::clone(&dirty),
        },
        SeqSlotsReader {
            cells: readers,
            seen: vec![0; len],
            scratch: Vec::with_capacity(len),
            epoch,
            generation: 0,
            dirty,
        },
    )
}

/// The one writer of an array of sequence slots. Not `Clone`, and its methods
/// take `&mut self`, so two writes never overlap.
pub struct SeqSlotsWriter<T: Pod> {
    cells: Vec<SeqWriter<Stamped<T>>>,
    /// The epoch of the writes made now.
    epoch: u32,
    /// The epoch of the last [`new_epoch`](Self::new_epoch), which the reader loads.
    epoch_word: GaugeWriter<Epoch>,
    /// Counts the writes (wrapping), stored after each cell write.
    generation: u32,
    dirty: Arc<AtomicU32>,
}

impl<T: Pod> SeqSlotsWriter<T> {
    /// Overwrites slot `index` with `value`, in the current epoch. Wait-free;
    /// allocates nothing.
    ///
    /// # Panics
    ///
    /// If `index` is not below the slot count.
    pub fn write(&mut self, index: usize, value: T) {
        self.cells[index].write(Stamped {
            value,
            epoch: self.epoch,
        });
        // After the cell write: a reader that loads this generation and then
        // reads the cells sees the write.
        self.generation = self.generation.wrapping_add(1);
        self.dirty.store(self.generation, Ordering::Release);
    }

    /// The generation of the last [`write`](Self::write): how many writes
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
    pub fn new_epoch(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.epoch_word.set(Epoch(self.epoch));
        // Synchronises with the reader's fence before its epoch load.
        fence(Ordering::SeqCst);
    }
}

/// A count of holds on a slot array's writes, shared by the thread that begins
/// and ends holds and the one that drains: [`SeqSlotsReader::drain_held`] says
/// whether any hold is in force once the drain's reads are done.
#[derive(Clone, Debug, Default)]
pub struct WriteHolds(Arc<AtomicU32>);

impl WriteHolds {
    /// Begins a hold, which lasts until the returned guard is dropped. Call it
    /// before the writes it must cover are made, with the writer ordered after
    /// it (under a lock, say): the release makes the count visible to a drain
    /// that yields any of those writes.
    pub fn begin(&self) -> WriteHold {
        self.0.fetch_add(1, Ordering::AcqRel);
        WriteHold(Arc::clone(&self.0))
    }

    fn in_force(&self) -> bool {
        self.0.load(Ordering::Acquire) != 0
    }
}

/// A hold [`WriteHolds::begin`] began: it ends when this is dropped, so a hold
/// never outlives its owner.
#[derive(Debug)]
#[must_use = "a hold ends when its guard is dropped"]
pub struct WriteHold(Arc<AtomicU32>);

impl Drop for WriteHold {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The one reader of an array of sequence slots.
pub struct SeqSlotsReader<T: Pod> {
    cells: Vec<SeqReader<Stamped<T>>>,
    /// The sequence of the last write each slot gave up, per slot.
    seen: Vec<u64>,
    /// The cells [`collect`](Self::collect) read, reserved for every slot.
    scratch: Vec<(usize, Stamped<T>)>,
    epoch: Gauge<Epoch>,
    /// The generation of the last sweep that no write overlapped.
    generation: u32,
    dirty: Arc<AtomicU32>,
}

impl<T: Pod> SeqSlotsReader<T> {
    /// Hands `apply` each slot written since the last drain, by index, with the
    /// value of its latest write, skipping what [`new_epoch`](SeqSlotsWriter::new_epoch)
    /// made stale. Reads each slot once and never retries: a slot a write
    /// overlaps is read on the next drain. Never allocates, locks or waits.
    ///
    /// `apply` also gets the epoch the drain observed beside each value: the
    /// one every value it yields was checked against, so a caller that keeps a
    /// value past the drain knows which epoch it is valid in
    /// ([`epoch`](Self::epoch) says which is current later).
    pub fn drain_in_epoch(&mut self, apply: impl FnMut(usize, T, Epoch)) {
        self.collect();
        self.finish(apply);
    }

    /// [`drain_in_epoch`](Self::drain_in_epoch), then whether a hold of `holds`
    /// is in force **after** the drain's reads: a write the drain yields that
    /// was made after a hold began ([`WriteHolds::begin`], then the write) finds
    /// the hold in force here, so the caller keeps it rather than sending it
    /// past the hold.
    pub fn drain_held(&mut self, holds: &WriteHolds, apply: impl FnMut(usize, T, Epoch)) -> bool {
        self.drain_in_epoch(apply);
        holds.in_force()
    }

    /// The generation of the last drain no write overlapped. Once it
    /// [has reached](Generation::has_reached) a [`SeqSlotsWriter::written`],
    /// every slot's latest write up to that one has been handed to a drain's
    /// callback, or dropped as stale by a new epoch.
    #[must_use]
    pub const fn swept(&self) -> Generation {
        Generation(self.generation)
    }

    /// The epoch now: the number of [`new_epoch`](SeqSlotsWriter::new_epoch)
    /// calls so far, as a wrapping serial.
    #[must_use]
    pub fn epoch(&self) -> Epoch {
        self.epoch.get()
    }

    /// A handle that reads the epoch without the reader: the gauge the writer's
    /// `new_epoch` sets, so a thread that does not hold the reader (the reader
    /// is claimed elsewhere) still learns that a reset happened.
    #[must_use]
    pub fn epoch_watch(&self) -> Gauge<Epoch> {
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
        for (slot, cell) in self.cells.iter().enumerate() {
            match cell.try_read() {
                Attempt::Stable(sequence, stamped) => {
                    if sequence != self.seen[slot] {
                        self.seen[slot] = sequence;
                        // At most one per slot, within the reserved room.
                        self.scratch.push((slot, stamped));
                    }
                }
                Attempt::Never => {}
                Attempt::Torn => contended = true,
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
