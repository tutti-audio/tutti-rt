//! [`channel`]: the ring any number of threads write records into and one reads them from.

use crate::batch::with_batch;
use crate::record::{Record, TEXT_CAPACITY};
use core::fmt;
use core::iter::Sum;
use core::ops::{Add, AddAssign};
use crossbeam_queue::ArrayQueue;
use std::sync::Arc;
use std::sync::mpsc::{TryRecvError, TrySendError};
use tracing_core::Level;
use tutti_rt_metrics::{Count, Gauge, GaugeWriter, SharedCounter, gauge};
use tutti_rt_scope::ControlDrop;

/// The records a log could not carry, counted since its channel was made.
///
/// A record counts once however many [repeats](Record::repeats) it carries. Each total only grows
/// and is exact when read, but they are read one after another, so totals read while a sender
/// counts may come from different moments.
///
/// Adding two sums them field by field, saturating, so an app that reads several logs can total
/// them with [`sum`](Iterator::sum).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Lost {
    /// Distinct records a thread logged past [`BATCH_CAPACITY`](crate::BATCH_CAPACITY) between two
    /// flushes.
    pub batch_full: u64,
    /// Records the ring had no room for.
    pub ring_full: u64,
    /// Texts longer than a record holds: those [`Sender::try_send_text`] refused and those
    /// [`Sender::count_too_long`] counted.
    pub too_long: u64,
}

impl fmt::Display for Lost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} lost to a full batch, {} to a full ring, {} as too long",
            self.batch_full, self.ring_full, self.too_long
        )
    }
}

/// Field by field, saturating at `u64::MAX`.
impl Add for Lost {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self {
            batch_full: self.batch_full.saturating_add(other.batch_full),
            ring_full: self.ring_full.saturating_add(other.ring_full),
            too_long: self.too_long.saturating_add(other.too_long),
        }
    }
}

impl AddAssign for Lost {
    fn add_assign(&mut self, other: Self) {
        *self = *self + other;
    }
}

impl Sum for Lost {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::default(), Add::add)
    }
}

impl<'a> Sum<&'a Lost> for Lost {
    fn sum<I: Iterator<Item = &'a Self>>(iter: I) -> Self {
        iter.copied().sum()
    }
}

impl Count for Lost {
    type Words = [u64; 3];

    fn to_words(self) -> [u64; 3] {
        [self.batch_full, self.ring_full, self.too_long]
    }

    fn from_words([batch_full, ring_full, too_long]: [u64; 3]) -> Self {
        Self {
            batch_full,
            ring_full,
            too_long,
        }
    }
}

/// What the two ends share.
#[derive(Debug)]
struct Ring<S, const TEXT: usize> {
    /// `None` for a ring of no records, which `ArrayQueue` cannot be.
    queue: Option<ArrayQueue<Record<S, TEXT>>>,
    lost: SharedCounter<Lost>,
}

impl<S, const TEXT: usize> Ring<S, TEXT> {
    #[expect(
        clippy::result_large_err,
        reason = "the refused record comes back by value, as from `Sender::try_send`"
    )]
    fn push(&self, record: Record<S, TEXT>) -> Result<(), Record<S, TEXT>> {
        match &self.queue {
            Some(queue) => queue.push(record),
            None => Err(record),
        }
    }

    fn pop(&self) -> Option<Record<S, TEXT>> {
        self.queue.as_ref()?.pop()
    }
}

/// What every clone of a [`Sender`] shares. It is dropped once, with the last clone, which closes
/// `_open` after every clone's last send.
#[derive(Debug)]
struct Senders<S, const TEXT: usize> {
    ring: Arc<Ring<S, TEXT>>,
    /// Closed once the receiver is gone.
    receiver: Gauge<u8>,
    _open: GaugeWriter<u8>,
}

/// A ring of `capacity` records: the [`Sender`] for the threads that log and the [`Receiver`] for
/// the thread that reads. Allocates the ring, every slot of it; the two ends then never allocate.
///
/// `S` is the severity a record carries and `TEXT` the most bytes of text it holds. Both default,
/// where the ends' types are named or follow from use, to what the macros make: a [`Level`] and
/// [`TEXT_CAPACITY`] bytes. A source with its own severities or longer messages names them:
///
/// ```
/// use tutti_rt_log::{Record, channel};
///
/// #[derive(Clone, Copy, Debug, PartialEq)]
/// enum Severity {
///     Info,
///     Fatal,
/// }
///
/// let (sender, receiver) = channel::<Severity, 1024>(64);
/// let record = Record::new_sized(Severity::Fatal, "my_host::plugin", "plugin log");
/// sender.try_send_text(record, "out of memory").unwrap();
/// let got = receiver.try_recv().unwrap();
/// assert_eq!((got.severity(), got.text()), (Severity::Fatal, Some("out of memory")));
/// ```
#[must_use]
pub fn channel<S: Copy + Send, const TEXT: usize>(
    capacity: usize,
) -> (Sender<S, TEXT>, Receiver<S, TEXT>) {
    let ring = Arc::new(Ring {
        queue: (capacity > 0).then(|| ArrayQueue::new(capacity)),
        lost: SharedCounter::new(),
    });
    let (senders_open, senders) = gauge(0u8);
    let (receiver_open, receiver) = gauge(0u8);
    (
        Sender {
            shared: Arc::new(Senders {
                ring: Arc::clone(&ring),
                receiver,
                _open: senders_open,
            }),
            _control: ControlDrop::new(),
        },
        Receiver {
            ring,
            senders,
            _open: receiver_open,
        },
    )
}

/// The end of a [`channel`] threads log into. A clone sends into the same ring, and any number of
/// threads may send through one `Sender` or its clones at once. It never allocates or locks, and
/// never waits for room: a record it has no room for is counted in [`Lost::ring_full`] and given
/// back.
///
/// Dropping a sender may free the ring, so drop every one on the control side: in a debug build,
/// dropping one inside a [`RealtimeScope`](tutti_rt_scope::RealtimeScope) panics.
#[derive(Debug)]
pub struct Sender<S = Level, const TEXT: usize = TEXT_CAPACITY> {
    shared: Arc<Senders<S, TEXT>>,
    _control: ControlDrop<Sender>,
}

impl<S, const TEXT: usize> Clone for Sender<S, TEXT> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            _control: ControlDrop::new(),
        }
    }
}

impl<S: Copy, const TEXT: usize> Sender<S, TEXT> {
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
    pub fn try_send(&self, record: Record<S, TEXT>) -> Result<(), TrySendError<Record<S, TEXT>>> {
        if self.is_disconnected() {
            return Err(TrySendError::Disconnected(record));
        }
        self.shared.ring.push(record).map_err(|record| {
            self.shared.ring.lost.add(Lost {
                ring_full: 1,
                ..Lost::default()
            });
            TrySendError::Full(record)
        })
    }

    /// Sends `record` carrying all of `text`, or nothing: a text of more than `TEXT` bytes is
    /// refused whole, never cut. For text whose length the caller does not choose, such as a
    /// foreign callback's message.
    ///
    /// # Errors
    ///
    /// [`TrySendTextError::TooLong`] with the record as given when `text` does not fit, counted in
    /// [`Lost::too_long`], and [`TrySendTextError::Send`] as [`try_send`](Self::try_send) errs,
    /// with the record and its text.
    #[expect(
        clippy::result_large_err,
        reason = "the refused record comes back by value: boxing it would allocate on the audio thread"
    )]
    pub fn try_send_text(
        &self,
        record: Record<S, TEXT>,
        text: &str,
    ) -> Result<(), TrySendTextError<S, TEXT>> {
        if text.len() > TEXT {
            self.count_too_long();
            return Err(TrySendTextError::TooLong(record));
        }
        self.try_send(record.with_text(text))
            .map_err(TrySendTextError::Send)
    }

    /// Counts one text in [`Lost::too_long`] that the caller found longer than `TEXT` bytes and
    /// so never had as a `str` to send: a C string scanned only so far, whose cut end need not be
    /// UTF-8. Never allocates, locks or waits.
    pub fn count_too_long(&self) {
        self.shared.ring.lost.add(Lost {
            too_long: 1,
            ..Lost::default()
        });
    }

    /// Whether the receiver is gone.
    #[must_use]
    pub fn is_disconnected(&self) -> bool {
        self.shared.receiver.is_closed()
    }
}

impl Sender {
    /// Moves every record this thread has logged since its last flush into the ring, in the order
    /// they were first logged, each with `source` and with `time` added to its own time
    /// (saturating). A record the ring has no room for is counted in [`Lost::ring_full`], and the
    /// records past [`BATCH_CAPACITY`](crate::BATCH_CAPACITY) in [`Lost::batch_full`]. Takes at most
    /// `BATCH_CAPACITY` sends; the thread's records are taken whether or not the receiver is still
    /// there to read them.
    ///
    /// Flush after every call whose records one source owns, on the thread that made the call:
    /// records logged before are sent with this source. Only the records the macros and
    /// [`log`](crate::log) hold are flushed, so this is on the sender of their type.
    pub fn flush(&self, source: u64, time: u64) {
        let ring = &self.shared.ring;
        let mut ring_full = 0;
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
            ring.lost.add(Lost {
                batch_full,
                ring_full,
                too_long: 0,
            });
        }
    }
}

/// Why [`Sender::try_send_text`] sent nothing, with the record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrySendTextError<S = Level, const TEXT: usize = TEXT_CAPACITY> {
    /// The text is longer than a record holds. The record is as it was given, without the text.
    TooLong(Record<S, TEXT>),
    /// The ring did not take the record, which carries the text.
    Send(TrySendError<Record<S, TEXT>>),
}

impl<S, const TEXT: usize> fmt::Display for TrySendTextError<S, TEXT> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLong(_) => write!(f, "the text is longer than {TEXT} bytes"),
            Self::Send(TrySendError::Full(_)) => f.write_str("the log ring is full"),
            Self::Send(TrySendError::Disconnected(_)) => f.write_str("the log's receiver is gone"),
        }
    }
}

impl<S: fmt::Debug, const TEXT: usize> std::error::Error for TrySendTextError<S, TEXT> {}

/// The end of a [`channel`] the control side reads. Records of one thread come in the order it
/// sent them.
#[derive(Debug)]
pub struct Receiver<S = Level, const TEXT: usize = TEXT_CAPACITY> {
    ring: Arc<Ring<S, TEXT>>,
    /// Closed once every sender is gone.
    senders: Gauge<u8>,
    _open: GaugeWriter<u8>,
}

impl<S: Copy, const TEXT: usize> Receiver<S, TEXT> {
    /// The oldest record, if there is one.
    ///
    /// # Errors
    ///
    /// [`TryRecvError::Empty`] when the ring holds no record, and [`TryRecvError::Disconnected`]
    /// when it holds none and every sender is gone, so none will come.
    pub fn try_recv(&self) -> Result<Record<S, TEXT>, TryRecvError> {
        if let Some(record) = self.ring.pop() {
            return Ok(record);
        }
        if !self.senders.is_closed() {
            return Err(TryRecvError::Empty);
        }
        // A sender may have sent a last record between the first pop and the check. Closed is
        // seen only after every send, so this pop finds it.
        self.ring.pop().ok_or(TryRecvError::Disconnected)
    }

    /// An iterator over the records the ring holds, oldest first. It ends when the ring is
    /// empty, whether or not the senders are gone: [`try_recv`](Self::try_recv) tells the two
    /// apart.
    pub fn try_iter(&self) -> TryIter<'_, S, TEXT> {
        TryIter { receiver: self }
    }

    /// The records the log could not carry, so far.
    #[must_use]
    pub fn lost(&self) -> Lost {
        self.ring.lost.get()
    }
}

/// The iterator of [`Receiver::try_iter`].
#[derive(Debug)]
pub struct TryIter<'a, S = Level, const TEXT: usize = TEXT_CAPACITY> {
    receiver: &'a Receiver<S, TEXT>,
}

impl<S: Copy, const TEXT: usize> Iterator for TryIter<'_, S, TEXT> {
    type Item = Record<S, TEXT>;

    fn next(&mut self) -> Option<Record<S, TEXT>> {
        self.receiver.try_recv().ok()
    }
}
