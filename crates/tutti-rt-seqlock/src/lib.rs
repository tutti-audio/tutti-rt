//! Pass small values between threads so that neither side ever waits.
//!
//! The *audio thread* is the thread a sound driver calls to fill each buffer. If it waits for
//! another thread and is late, you hear a click. So it cannot share a value behind a lock.
//!
//! A *sequence lock* is the way round that. The writer overwrites the value in place and counts its
//! writes. A reader copies the value and checks the count: if a write got in the way, it throws the
//! copy away. A reader gets one complete write or nothing, never a mix of two.
//!
//! # Examples
//!
//! The audio thread writes a level and another thread copies it:
//!
//! ```
//! use tutti_rt_seqlock::SeqLockWriter;
//!
//! let mut writer = SeqLockWriter::<[f32; 2]>::new();
//! let reader = writer.reader();
//! assert_eq!(reader.read(), None, "nothing written yet");
//!
//! writer.write([0.25, -0.5]);
//!
//! let other = std::thread::spawn(move || reader.read());
//! assert_eq!(other.join().unwrap(), Some([0.25, -0.5]));
//! ```
//!
//! Many values by index, where only the latest of each matters:
//!
//! ```
//! use tutti_rt_seqlock::seq_slots;
//!
//! let (mut writer, mut reader) = seq_slots::<u32>(2);
//! writer.write(0, 10);
//! let mut got = Vec::new();
//! reader.drain(|slot, value, _epoch| got.push((slot, value)));
//! assert_eq!(got, [(0, 10)]);
//! ```
//!
//! # Which type should you use?
//!
//! - One value, read by any number of threads: [`SeqLockWriter`] and [`SeqLockReader`].
//! - An array of values, read by one thread that wants only what changed: [`seq_slots()`].
//! - A block of memory you lay out yourself, such as memory shared between processes: [`SeqCount`].
//!
//! [`seq_slots()`] can also make old values stale, with an [`Epoch`], and say how far its reader
//! has got, with a [`Generation`]. Both are 32-bit values that a `tutti_rt_metrics::Gauge` can
//! carry to any thread.
//!
//! # Which values can cross
//!
//! A value is copied as its bytes, so its type needs [`NoUninit`] (no padding) and
//! [`AnyBitPattern`] (any bytes make a value). Every [`Pod`] type has both. All three traits are
//! re-exported from `bytemuck`, which is itself re-exported as [`bytemuck`]. To derive one without
//! a `bytemuck` line in your `Cargo.toml`, add `#[bytemuck(crate = "tutti_rt_seqlock::bytemuck")]`
//! to the type.
//!
//! [`tutti_rt_metrics`] is re-exported for the `Gauge` that [`SeqSlotsReader::epoch_reader`]
//! returns.
//!
//! # Safety of racing reads
//!
//! A read may overlap a write. Every word of the value is an atomic, so this is not a data race:
//! the reader copies stale or mixed words, and the sequence check discards them. The crate has no
//! `unsafe`, and its protocols are checked with the loom model checker.
//!
//! # Compared with the `seqlock` crate
//!
//! The `seqlock` crate (version 0.2.0) puts the same technique in one object, `SeqLock<T>`.
//!
//! - Its writer takes a `parking_lot` mutex, so one writer can wait for another. Here there is one
//!   writer by type, so a write never locks or waits.
//! - It copies with `ptr::read_volatile` inside `unsafe`, racing a concurrent write. Here a racing
//!   read is not a data race.
//!
//! # Platform support
//!
//! The crate needs `std` and native 64-bit atomics, and does not build without them.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-rt-seqlock needs native 64-bit atomics: it publishes values between threads, \
     without tearing, through 64-bit words and counts. There is no pure form of it: a value \
     that one thread keeps needs no seqlock."
);

mod seq_count;
mod seq_lock;
mod seq_slots;
mod sync;

/// Its traits say which types can be copied between threads.
pub use bytemuck;
pub use bytemuck::{AnyBitPattern, NoUninit, Pod};
pub use seq_count::{SeqCount, SeqState};
pub use seq_lock::{Attempt, SeqLockReader, SeqLockWriter};
pub use seq_slots::{
    Epoch, Generation, SeqSlotsReader, SeqSlotsWriter, WriteGuard, WriteGuards, seq_slots,
};
/// Its `Gauge` carries an [`Epoch`] or a [`Generation`] to another thread.
pub use tutti_rt_metrics;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
