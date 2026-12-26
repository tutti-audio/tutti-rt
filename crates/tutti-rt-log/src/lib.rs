//! Log messages from your audio callback, and read them on another thread.
//!
//! The *audio thread* is the thread a sound driver calls to fill each buffer. If it waits, you hear
//! a click. A normal logger may allocate, lock or write a file, so the audio thread must not call
//! one.
//!
//! Here it makes a small fixed-size [`Record`] instead and passes it through a *ring* (a queue with
//! a fixed number of places). Another thread reads the records and does what it likes with them.
//! The crate logs nothing itself.
//!
//! # Examples
//!
//! Set a level and make a ring, on any thread but the audio thread:
//!
//! ```
//! use tutti_rt_log::{LevelFilter, MaxLevel};
//!
//! let max_level = MaxLevel::new(LevelFilter::WARN);
//! let (sender, receiver) = tutti_rt_log::channel(256);
//!
//! // On the audio thread, once per block: read the level.
//! tutti_rt_log::set_max_level(max_level.get());
//!
//! // Anywhere on that thread, as with `tracing`: named values, then a literal message.
//! for _ in 0..3 {
//!     tutti_rt_log::warn!(channel = 1u32, "a sample was not finite");
//! }
//! tutti_rt_log::debug!("below the level, so never made");
//!
//! // After the block: move the records into the ring, naming who logged them and when.
//! sender.flush(7, 1024);
//!
//! // On the reading thread.
//! let record = receiver.try_recv().unwrap();
//! assert_eq!((record.source(), record.time(), record.repeats()), (7, 1024, 2));
//! assert_eq!(record.target(), module_path!());
//! assert_eq!(record.to_string(), "a sample was not finite channel=1 (repeated 2 more times)");
//! assert!(receiver.try_recv().is_err());
//! ```
//!
//! A callback from C with text of its own, on any thread, sends it straight into a ring. The source
//! chooses its own severities and the longest message:
//!
//! ```
//! use tutti_rt_log::{Record, TrySendTextError, channel};
//!
//! #[derive(Clone, Copy, Debug, PartialEq)]
//! enum Severity {
//!     Error,
//!     Fatal,
//!     HostMisbehaving,
//! }
//!
//! // Made with the plugin: 256 messages of up to 1024 bytes, all allocated here.
//! let (sender, receiver) = channel::<Severity, 1024>(256);
//!
//! // In the callback.
//! let record = Record::new_sized(Severity::Fatal, "my_host::plugin", "plugin log").with_source(3);
//! sender.try_send_text(record, "out of voices").unwrap();
//! let too_long = "x".repeat(1025);
//! assert!(matches!(
//!     sender.try_send_text(record, &too_long),
//!     Err(TrySendTextError::TooLong(_))
//! ));
//!
//! // On the reading thread.
//! let got = receiver.try_recv().unwrap();
//! assert_eq!((got.severity(), got.text()), (Severity::Fatal, Some("out of voices")));
//! assert_eq!(receiver.lost().too_long, 1);
//! ```
//!
//! # Which way in should you use?
//!
//! - Your own code logs about itself: the macros [`error!`], [`warn!`], [`info!`], [`debug!`] and
//!   [`trace!`], then [`Sender::flush`] after each call.
//! - A foreign callback has text of its own: [`Sender::try_send_text`].
//! - You made a [`Record`] by hand: [`Sender::try_send`], or [`log()`] to have it flushed.
//! - A panic was caught: [`Record::from_panic`] makes an error record from the `PanicSite` that
//!   `tutti-rt-panic` records.
//!
//! On the reading side, use [`Receiver::try_recv`] or [`Receiver::try_iter`].
//!
//! # Threads and levels
//!
//! Each thread keeps its own records until it flushes them. It keeps [`BATCH_CAPACITY`] different
//! ones. A record logged again adds to the first one's count.
//!
//! Each thread also has its own level, and starts with logging off. Set it with
//! [`set_max_level`]. [`MaxLevel`] shares one level between threads.
//!
//! # Guarantees
//!
//! - The macros, [`log()`], [`set_max_level`], the three sends and [`MaxLevel::get`] allocate
//!   nothing. Only [`channel()`] and [`MaxLevel::new`] allocate.
//! - No call waits for room. A full ring refuses the newest record and gives it back.
//! - With several threads on one ring, a send is lock-free but not wait-free. Threads that meet on
//!   one place retry until the other has copied its record (`crossbeam_queue`'s `ArrayQueue` yields
//!   while it does).
//! - One thread's records arrive in the order it sent them.
//! - Every loss is counted: [`Receiver::lost`] returns a [`Lost`].
//! - Drop each [`Sender`] and [`MaxLevel`] on a thread that may free memory. A debug build panics
//!   if one is dropped inside a `RealtimeScope`.
//!
//! # Records as `tracing` events
//!
//! `tracing`'s macros take a constant level and target. So your loop picks the level with a `match`
//! and sends the record's target as a field:
//!
//! ```rust,ignore
//! for record in receiver.try_iter() {
//!     macro_rules! send {
//!         ($level:ident) => {
//!             tracing::event!(
//!                 tracing::Level::$level,
//!                 from = record.target(),
//!                 source = record.source(),
//!                 time = record.time(),
//!                 "{record}"
//!             )
//!         };
//!     }
//!     match record.severity() {
//!         tracing::Level::ERROR => send!(ERROR),
//!         tracing::Level::WARN => send!(WARN),
//!         tracing::Level::INFO => send!(INFO),
//!         tracing::Level::DEBUG => send!(DEBUG),
//!         tracing::Level::TRACE => send!(TRACE),
//!     }
//! }
//! ```
//!
//! [`tracing_core`] is re-exported for the levels of a record, and [`tutti_rt_panic`] for the
//! `PanicSite` that [`Record::from_panic`] takes.
//!
//! The crate needs `std` and native 64-bit atomics, and does not build without them. It has no
//! `unsafe` code.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-rt-log needs native 64-bit atomics: it takes records off a real-time thread and \
     counts the lost ones with tutti-rt-metrics. There is no pure form of it: code on one \
     thread returns what it has to report."
);

mod batch;
mod channel;
mod macros;
mod max_level;
mod record;

pub use batch::{BATCH_CAPACITY, enabled, log, max_level, set_max_level};
pub use channel::{Lost, Receiver, Sender, TryIter, TrySendTextError, channel};
pub use max_level::MaxLevel;
pub use record::{Location, MAX_FIELDS, Record, TEXT_CAPACITY, Value};
/// Where [`Level`] and [`LevelFilter`] come from.
pub use tracing_core;
/// Its `PanicSite` is what [`Record::from_panic`] takes.
pub use tutti_rt_panic;
// A record's level and a thread's maximum are `tracing-core`'s types, which the macros name. They
// are the ones `tracing` re-exports.
pub use tracing_core::{Level, LevelFilter};

// The README's examples are compiled as tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
