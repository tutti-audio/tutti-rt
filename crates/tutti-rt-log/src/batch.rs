//! [`Batch`], the records of one call before they move into a ring.

use crate::record::Record;
use core::cell::Cell;
use tracing::Level;
use tracing::level_filters::LevelFilter;

/// The most distinct records a batch holds.
pub const BATCH_CAPACITY: usize = 4;

/// The records one call logs, held until its caller moves them into a ring with
/// [`Sender::send_batch`](crate::Sender::send_batch).
///
/// A batch takes records through `&self`, so code that holds only a shared reference can log. It
/// holds [`BATCH_CAPACITY`] distinct records: a record [repeated](Record::repeats) adds to the count
/// of the one it repeats, and a distinct record past the capacity is counted lost. A record above
/// the batch's [maximum level](Self::set_max_level) is not taken; a new batch takes none until its
/// level is set. Every call takes a bounded number of steps and allocates nothing.
///
/// Send or [drain](Self::drain) a batch after every call it collects: records left in it are sent
/// with the next call's source and time.
///
/// A batch is `Send` but not `Sync`: one thread fills it.
///
/// ```compile_fail,E0277
/// fn sync<T: Sync>() {}
/// sync::<tutti_rt_log::Batch>();
/// ```
#[derive(Debug)]
pub struct Batch {
    records: [Cell<Option<Record>>; BATCH_CAPACITY],
    lost: Cell<u64>,
    max_level: Cell<LevelFilter>,
}

impl Default for Batch {
    fn default() -> Self {
        Self::new()
    }
}

impl Batch {
    /// An empty batch that takes no record: its maximum level is [`LevelFilter::OFF`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            records: [const { Cell::new(None) }; BATCH_CAPACITY],
            lost: Cell::new(0),
            max_level: Cell::new(LevelFilter::OFF),
        }
    }

    /// Sets the most verbose level the batch takes, as a [`MaxLevel`](crate::MaxLevel) reads it once per
    /// block.
    pub fn set_max_level(&self, max_level: LevelFilter) {
        self.max_level.set(max_level);
    }

    /// The most verbose level the batch takes.
    #[must_use]
    pub fn max_level(&self) -> LevelFilter {
        self.max_level.get()
    }

    /// Whether a record of `level` would be taken: check it before making a record that costs
    /// something to make.
    #[must_use]
    pub fn enabled(&self, level: Level) -> bool {
        level <= self.max_level.get()
    }

    /// Takes `record`: as a repeat of a record it holds, else into a free slot, else counted
    /// lost. A record above the maximum level is dropped and not counted.
    pub fn push(&self, record: Record) {
        if !self.enabled(record.level()) {
            return;
        }
        for slot in &self.records {
            match slot.get() {
                Some(mut held) if held.repeated_by(&record) => {
                    held.repeat();
                    slot.set(Some(held));
                    return;
                }
                Some(_) => {}
                None => {
                    slot.set(Some(record));
                    return;
                }
            }
        }
        self.lost.set(self.lost.get().saturating_add(1));
    }

    /// Whether the batch holds no record and has counted no loss since it was last drained.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lost.get() == 0 && self.records[0].get().is_none()
    }

    /// Hands each record to `each` in the order they were first pushed, empties the batch, and
    /// returns how many distinct records it counted lost since it was last drained.
    pub fn drain(&self, mut each: impl FnMut(Record)) -> u64 {
        for slot in &self.records {
            match slot.take() {
                Some(record) => each(record),
                None => break,
            }
        }
        self.lost.replace(0)
    }
}
