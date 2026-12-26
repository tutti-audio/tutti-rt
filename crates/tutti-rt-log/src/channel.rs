//! [`channel`]: the ring any number of threads write records into and one reads from.

use crate::batch::with_batch;
use crate::record::{Record, TEXT_CAPACITY};
use core::fmt;
use core::iter::Sum;
use core::ops::{Add, AddAssign};
use crossbeam_queue::ArrayQueue;
use std::sync::Arc;
use std::sync::mpsc::{TryRecvError, TrySendError};
use tracing_core::Level;
use tutti_rt_metrics::{Count, Gauge, GaugeWriter, SharedCounterWriter, gauge, shared_counter};
use tutti_rt_scope::ControlDrop;

/// How many records the ring and the threads could not keep, counted since the channel was made.
///
/// Each total only grows. They are read one after another, so totals read while a sender counts may
/// come from different moments. A record counts once, however many
/// [repeats](Record::repeats) it carries, when the ring or the text refuses it.
///
/// Adding two sums them field by field, so you can total several logs with
/// [`sum`](Iterator::sum).
///
/// # Examples
///
/// ```
/// use tutti_rt_log::Lost;
///
/// let first = Lost { ring_full: 2, ..Lost::default() };
/// let second = Lost { too_long: 1, ..Lost::default() };
/// let total: Lost = [first, second].iter().sum();
/// assert_eq!(total, Lost { batch_full: 0, ring_full: 2, too_long: 1 });
/// ```
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Lost {
    /// Log calls that found their thread's [`BATCH_CAPACITY`](crate::BATCH_CAPACITY) places taken
    /// by other records. Each such call counts, and they are added here at the next
    /// [`flush`](Sender::flush).
    pub batch_full: u64,
    /// Records the ring had no room for.
    pub ring_full: u64,
    /// Texts longer than a record keeps: those [`Sender::try_send_text`] refused and those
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
    lost: SharedCounterWriter<Lost>,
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

/// Creates a ring of `capacity` records, and returns its [`Sender`] and [`Receiver`].
///
/// It allocates every place in the ring; the two ends then never allocate. A ring of 0 records
/// refuses every send.
///
/// `S` is the severity a record carries and `TEXT` the most bytes of text it keeps. Both default to
/// what the macros make: a [`Level`] and [`TEXT_CAPACITY`] bytes. A source with its own severities
/// or longer messages names them.
///
/// A record is `TEXT` bytes and about two hundred more, so 256 records of 1024 bytes use about
/// 300 KiB.
///
/// # Examples
///
/// A ring of one record refuses the second send and gives it back:
///
/// ```
/// use std::sync::mpsc::TrySendError;
/// use tutti_rt_log::{Level, Record, channel};
///
/// let (sender, receiver) = channel(1);
/// let first = Record::new(Level::INFO, "app", "first");
/// let second = Record::new(Level::INFO, "app", "second");
/// assert!(sender.try_send(first).is_ok());
/// assert_eq!(sender.try_send(second), Err(TrySendError::Full(second)));
/// assert_eq!(receiver.try_recv(), Ok(first));
/// ```
#[must_use]
pub fn channel<S: Copy + Send, const TEXT: usize>(
    capacity: usize,
) -> (Sender<S, TEXT>, Receiver<S, TEXT>) {
    let ring = Arc::new(Ring {
        queue: (capacity > 0).then(|| ArrayQueue::new(capacity)),
        lost: shared_counter().0,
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

/// The end of a [`channel`] that threads send into.
///
/// Any number of threads may send through one `Sender` or its clones at once. It never allocates or
/// locks, and never waits for room: a record with no room is counted in [`Lost::ring_full`] and
/// given back.
///
/// Dropping the last sender may free the ring. So drop every one on a thread that may free: in a
/// debug build, dropping one inside a [`RealtimeScope`](tutti_rt_scope::RealtimeScope) panics.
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
    /// Sends `record` to the receiver without waiting.
    ///
    /// # Errors
    ///
    /// - [`TrySendError::Full`] with the record, if the ring has no room. It is counted in
    ///   [`Lost::ring_full`], again each time a resend is refused.
    /// - [`TrySendError::Disconnected`] with the record, if the receiver is gone. Nothing counts
    ///   it, since no one is left to read a count.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::sync::mpsc::TrySendError;
    /// use tutti_rt_log::{Level, Record, channel};
    ///
    /// let (sender, receiver) = channel(4);
    /// let record = Record::new(Level::WARN, "app", "buffer late");
    /// assert!(sender.try_send(record).is_ok());
    /// drop(receiver);
    /// assert_eq!(sender.try_send(record), Err(TrySendError::Disconnected(record)));
    /// ```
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

    /// Sends `record` with all of `text`, or nothing.
    ///
    /// A text of more than `TEXT` bytes is refused whole, never cut. Use it for text whose length
    /// you do not choose, such as a foreign callback's message. To cut instead, use
    /// [`Record::with_text`].
    ///
    /// # Errors
    ///
    /// - [`TrySendTextError::TooLong`] with the record as given, if `text` does not fit. It is
    ///   counted in [`Lost::too_long`].
    /// - [`TrySendTextError::Send`] with the record and its text, when [`try_send`](Self::try_send)
    ///   would fail.
    ///
    /// # Examples
    ///
    /// Exactly `TEXT` bytes fit, and one more does not:
    ///
    /// ```
    /// use tutti_rt_log::{Level, Record, TrySendTextError, channel};
    ///
    /// let (sender, receiver) = channel::<Level, 4>(8);
    /// let record = Record::new_sized(Level::INFO, "app", "text");
    /// assert!(sender.try_send_text(record, "four").is_ok());
    /// assert!(matches!(
    ///     sender.try_send_text(record, "five!"),
    ///     Err(TrySendTextError::TooLong(_))
    /// ));
    /// assert_eq!(receiver.try_recv().unwrap().text(), Some("four"));
    /// assert_eq!(receiver.lost().too_long, 1);
    /// ```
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

    /// Adds one to [`Lost::too_long`] for a text you found too long yourself.
    ///
    /// Use it when you never had the text as a `str`, such as a C string that you scanned only so
    /// far, whose cut end need not be UTF-8. It never allocates, locks or waits.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_log::{Level, channel};
    ///
    /// let (sender, receiver) = channel::<Level, 4>(8);
    /// sender.count_too_long();
    /// assert_eq!(receiver.lost().too_long, 1);
    /// ```
    pub fn count_too_long(&self) {
        self.shared.ring.lost.add(Lost {
            too_long: 1,
            ..Lost::default()
        });
    }

    /// Returns `true` if the receiver is gone.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_log::{Level, channel};
    ///
    /// let (sender, receiver) = channel::<Level, 4>(8);
    /// assert!(!sender.is_disconnected());
    /// drop(receiver);
    /// assert!(sender.is_disconnected());
    /// ```
    #[must_use]
    pub fn is_disconnected(&self) -> bool {
        self.shared.receiver.is_closed()
    }
}

impl Sender {
    /// Moves this thread's records into the ring, naming who logged them and when.
    ///
    /// The records go in the order they were first logged, each with `source`, and with `time`
    /// added to its own time (stopping at `u64::MAX`). A record the ring has no room for counts in
    /// [`Lost::ring_full`], and calls past [`BATCH_CAPACITY`](crate::BATCH_CAPACITY) in
    /// [`Lost::batch_full`]. It makes at most `BATCH_CAPACITY` sends, and empties the thread's
    /// records even if the receiver is gone.
    ///
    /// Flush after every call whose records one source owns, on the thread that made the call:
    /// records logged before are sent with this source. Only the records of the macros and
    /// [`log`](crate::log) are flushed, so this method is on the sender of their type.
    ///
    /// # Examples
    ///
    /// One flush per block, at the block's first frame:
    ///
    /// ```
    /// use tutti_rt_log::{LevelFilter, channel, set_max_level};
    ///
    /// let (sender, receiver) = channel(8);
    /// set_max_level(LevelFilter::INFO);
    /// tutti_rt_log::info!("a voice started");
    /// sender.flush(1, 48_000); // source 1, one second in at 48 kHz
    ///
    /// let record = receiver.try_recv().unwrap();
    /// assert_eq!((record.source(), record.time()), (1, 48_000));
    ///
    /// sender.flush(1, 48_480); // nothing new was logged
    /// assert!(receiver.try_recv().is_err());
    /// ```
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
    /// The text is longer than a record keeps. The record is as given, without the text.
    TooLong(Record<S, TEXT>),
    /// The ring did not take the record, which has the text.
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

/// The end of a [`channel`] that reads records.
///
/// Records of one thread come in the order that thread sent them.
#[derive(Debug)]
pub struct Receiver<S = Level, const TEXT: usize = TEXT_CAPACITY> {
    ring: Arc<Ring<S, TEXT>>,
    /// Closed once every sender is gone.
    senders: Gauge<u8>,
    _open: GaugeWriter<u8>,
}

impl<S: Copy, const TEXT: usize> Receiver<S, TEXT> {
    /// Returns the oldest record, without waiting.
    ///
    /// # Errors
    ///
    /// - [`TryRecvError::Empty`] if the ring has no record.
    /// - [`TryRecvError::Disconnected`] if it has none and every sender is gone, so none will come.
    ///
    /// # Examples
    ///
    /// An empty ring, then a ring whose senders are gone:
    ///
    /// ```
    /// use std::sync::mpsc::TryRecvError;
    /// use tutti_rt_log::{Level, channel};
    ///
    /// let (sender, receiver) = channel::<Level, 4>(8);
    /// assert_eq!(receiver.try_recv(), Err(TryRecvError::Empty));
    /// drop(sender);
    /// assert_eq!(receiver.try_recv(), Err(TryRecvError::Disconnected));
    /// ```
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

    /// Returns an iterator over the records in the ring, oldest first.
    ///
    /// It ends when the ring is empty, whether or not the senders are gone;
    /// [`try_recv`](Self::try_recv) tells the two apart.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_log::{Level, Record, channel};
    ///
    /// let (sender, receiver) = channel(8);
    /// for message in ["one", "two"] {
    ///     sender.try_send(Record::new(Level::INFO, "app", message)).unwrap();
    /// }
    /// let messages: Vec<_> = receiver.try_iter().map(|r| r.message()).collect();
    /// assert_eq!(messages, ["one", "two"]);
    /// ```
    pub fn try_iter(&self) -> TryIter<'_, S, TEXT> {
        TryIter { receiver: self }
    }

    /// Returns the counts of what was lost so far. Reading does not reset them.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_log::{Level, Record, channel};
    ///
    /// let (sender, receiver) = channel(0); // no room at all
    /// assert!(sender.try_send(Record::new(Level::INFO, "app", "lost")).is_err());
    /// assert_eq!(receiver.lost().ring_full, 1);
    /// assert_eq!(receiver.lost().ring_full, 1);
    /// ```
    #[must_use]
    pub fn lost(&self) -> Lost {
        self.ring.lost.reader().get()
    }
}

/// The iterator that [`Receiver::try_iter`] returns.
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
