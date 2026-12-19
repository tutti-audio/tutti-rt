//! The records a thread has logged since its last flush, and the functions the macros call.

use crate::record::Record;
use core::cell::Cell;
use tracing::Level;
use tracing::level_filters::LevelFilter;

/// The most distinct records a thread holds between two flushes.
pub const BATCH_CAPACITY: usize = 4;

/// The records one thread logs between two flushes.
///
/// It holds [`BATCH_CAPACITY`] distinct records: a record [repeated](Record::repeats) adds to the
/// count of the one it repeats, and a distinct record past the capacity is counted lost. Every call
/// takes a bounded number of steps and allocates nothing.
#[derive(Debug)]
pub(crate) struct Batch {
    records: [Cell<Option<Record>>; BATCH_CAPACITY],
    lost: Cell<u64>,
    max_level: Cell<LevelFilter>,
}

impl Batch {
    const fn new() -> Self {
        Self {
            records: [const { Cell::new(None) }; BATCH_CAPACITY],
            lost: Cell::new(0),
            max_level: Cell::new(LevelFilter::OFF),
        }
    }

    fn push(&self, record: Record) {
        if record.level() > self.max_level.get() {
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

    /// Hands each record to `each` in the order they were first logged, empties the batch, and
    /// returns how many distinct records it counted lost since it was last drained.
    pub(crate) fn drain(&self, mut each: impl FnMut(Record)) -> u64 {
        for slot in &self.records {
            match slot.take() {
                Some(record) => each(record),
                None => break,
            }
        }
        self.lost.replace(0)
    }
}

thread_local! {
    /// This thread's records. Const-initialised, and with no destructor: reaching it allocates
    /// nothing and registers nothing.
    static BATCH: Batch = const { Batch::new() };
}

// A thread local whose type needs dropping registers a destructor on its first use, which may
// allocate on some platforms: the batch holds only `Copy` cells, so it has none.
const _: () = assert!(!core::mem::needs_drop::<Batch>());

/// Runs `f` with this thread's batch, or returns `default` on a thread that is tearing down.
pub(crate) fn with_batch<R>(default: R, f: impl FnOnce(&Batch) -> R) -> R {
    BATCH.try_with(f).unwrap_or(default)
}

/// Logs `record` on this thread, as the level macros do: it is held until a
/// [`Sender::flush`](crate::Sender::flush) on this thread moves it into a ring. Records a thread
/// never flushes, and the count of those it lost, end with the thread. A record above this
/// thread's [maximum level](max_level) is dropped, uncounted.
///
/// Never allocates, locks or waits.
pub fn log(record: Record) {
    with_batch((), |batch| batch.push(record));
}

/// Whether a record of `level` would be logged on this thread: check it before making a value
/// that costs something to make, as `tracing::enabled!` is used.
#[must_use]
pub fn enabled(level: Level) -> bool {
    level <= max_level()
}

/// Sets the most verbose level this thread logs at, as `log::set_max_level` does for a process.
/// A thread starts at [`LevelFilter::OFF`]: on a thread whose level was never set, nothing is
/// logged. Read a [`MaxLevel`](crate::MaxLevel) once per block and pass it here.
pub fn set_max_level(max_level: LevelFilter) {
    with_batch((), |batch| batch.max_level.set(max_level));
}

/// The most verbose level this thread logs at.
#[must_use]
pub fn max_level() -> LevelFilter {
    with_batch(LevelFilter::OFF, |batch| batch.max_level.get())
}
