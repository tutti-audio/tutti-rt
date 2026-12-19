//! [`channel`]: the ring one thread writes records into and another reads them from.

use crate::batch::with_batch;
use crate::record::Record;
use core::fmt;
use std::sync::mpsc::{TryRecvError, TrySendError};
use tutti_rt_metrics::{Count, Counter, CounterWriter, counter};
use tutti_rt_scope::ControlDrop;

/// The records a log could not carry, counted since its channel was made.
///
/// A record counts once however many [repeats](Record::repeats) it carries. Each total only grows
/// and is exact when read, but the two are read one after the other, so a pair read while the
/// sender counts may come from two moments.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Lost {
    /// Distinct records a thread logged past [`BATCH_CAPACITY`](crate::BATCH_CAPACITY) between two
    /// flushes.
    pub batch_full: u64,
    /// Records the ring had no room for.
    pub ring_full: u64,
}

impl fmt::Display for Lost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} lost to a full batch, {} to a full ring",
            self.batch_full, self.ring_full
        )
    }
}

impl Count for Lost {
    type Words = [u64; 2];

    fn to_words(self) -> [u64; 2] {
        [self.batch_full, self.ring_full]
    }

    fn from_words([batch_full, ring_full]: [u64; 2]) -> Self {
        Self {
            batch_full,
            ring_full,
        }
    }
}

/// A ring of `capacity` records: the [`Sender`] for the thread that logs and the [`Receiver`] for the
/// thread that reads. Allocates the ring; the two ends then never allocate, lock or wait.
///
/// ```
/// use tracing::Level;
/// use tutti_rt_log::{Record, channel};
///
/// let (mut sender, mut receiver) = tutti_rt_log::channel(64);
/// sender.try_send(Record::new(Level::INFO, "app", "started")).unwrap();
/// assert_eq!(receiver.try_recv().unwrap().message(), "started");
/// ```
#[must_use]
pub fn channel(capacity: usize) -> (Sender, Receiver) {
    let (ring, records) = rtrb::RingBuffer::new(capacity);
    let (counting, lost) = counter();
    (
        Sender {
            ring,
            lost: counting,
            _control: ControlDrop::new(),
        },
        Receiver {
            ring: records,
            lost,
        },
    )
}

/// The end of a [`channel`] a thread logs into. It never allocates, locks or waits: a record it has
/// no room for is counted in [`Lost::ring_full`] and given back.
///
/// Dropping the sender may free the ring and the count, so drop it on the control side: in a debug
/// build, dropping it inside a [`RealtimeScope`](tutti_rt_scope::RealtimeScope) panics.
#[derive(Debug)]
pub struct Sender {
    ring: rtrb::Producer<Record>,
    lost: CounterWriter<Lost>,
    _control: ControlDrop<Sender>,
}

impl Sender {
    /// Sends `record` to the receiver.
    ///
    /// # Errors
    ///
    /// [`TrySendError::Full`] with the record when the ring has no room, counted in
    /// [`Lost::ring_full`] when it is refused (a record sent again and refused again counts again),
    /// and [`TrySendError::Disconnected`] with the record when the receiver is gone, which nothing
    /// counts: no one is left to read a count.
    #[expect(
        clippy::result_large_err,
        reason = "the refused record comes back by value: boxing it would allocate on the audio thread"
    )]
    pub fn try_send(&mut self, record: Record) -> Result<(), TrySendError<Record>> {
        if self.ring.is_abandoned() {
            return Err(TrySendError::Disconnected(record));
        }
        self.ring
            .push(record)
            .map_err(|rtrb::PushError::Full(record)| {
                self.lost.add(Lost {
                    ring_full: 1,
                    ..Lost::default()
                });
                TrySendError::Full(record)
            })
    }

    /// Moves every record this thread has logged since its last flush into the ring, in the order
    /// they were first logged, each with `source` and with `time` added to its own time
    /// (saturating). A record the ring has no room for is counted in [`Lost::ring_full`], and the
    /// records past [`BATCH_CAPACITY`](crate::BATCH_CAPACITY) in [`Lost::batch_full`]. Takes at most
    /// `BATCH_CAPACITY` steps of the ring; the thread's records are taken whether or not the
    /// receiver is still there to read them.
    ///
    /// Flush after every call whose records one source owns, on the thread that made the call:
    /// records logged before are sent with this source.
    pub fn flush(&mut self, source: u64, time: u64) {
        let mut ring_full = 0;
        let ring = &mut self.ring;
        let batch_full = with_batch(0, |batch| {
            batch.drain(|record| {
                let record = record
                    .with_source(source)
                    .with_time(time.saturating_add(record.time()));
                if ring.push(record).is_err() {
                    ring_full += 1;
                }
            })
        });
        if batch_full != 0 || ring_full != 0 {
            self.lost.add(Lost {
                batch_full,
                ring_full,
            });
        }
    }

    /// Whether the receiver is gone.
    #[must_use]
    pub fn is_disconnected(&self) -> bool {
        self.ring.is_abandoned()
    }
}

/// The end of a [`channel`] the control side reads, oldest record first.
#[derive(Debug)]
pub struct Receiver {
    ring: rtrb::Consumer<Record>,
    lost: Counter<Lost>,
}

impl Receiver {
    /// The oldest record, if there is one.
    ///
    /// # Errors
    ///
    /// [`TryRecvError::Empty`] when the ring holds no record, and [`TryRecvError::Disconnected`]
    /// when it holds none and the sender is gone, so none will come.
    pub fn try_recv(&mut self) -> Result<Record, TryRecvError> {
        if let Ok(record) = self.ring.pop() {
            return Ok(record);
        }
        if !self.ring.is_abandoned() {
            return Err(TryRecvError::Empty);
        }
        // The sender may have sent a last record between the first pop and the check: rtrb's ring
        // is abandoned only once its sender is dropped, after the sender's last push.
        self.ring.pop().map_err(|_| TryRecvError::Disconnected)
    }

    /// An iterator over the records the ring holds now, oldest first. It ends when the ring is
    /// empty, whether or not the sender is gone: [`try_recv`](Self::try_recv) tells the two apart.
    pub fn try_iter(&mut self) -> TryIter<'_> {
        TryIter { receiver: self }
    }

    /// The records the log could not carry, so far.
    #[must_use]
    pub fn lost(&self) -> Lost {
        self.lost.get()
    }
}

/// The iterator of [`Receiver::try_iter`].
#[derive(Debug)]
pub struct TryIter<'a> {
    receiver: &'a mut Receiver,
}

impl Iterator for TryIter<'_> {
    type Item = Record;

    fn next(&mut self) -> Option<Record> {
        self.receiver.try_recv().ok()
    }
}
