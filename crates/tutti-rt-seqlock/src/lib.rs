//! Sequence locks: a value one thread overwrites in place and another copies
//! whole, without either side allocating, locking or waiting.
//!
//! The **audio thread** is the thread a sound driver calls to fill each buffer.
//! It has a deadline of a few milliseconds, so code that runs on it must not
//! allocate, free memory, take a lock or wait for another thread. A **block** is
//! one call of the audio callback. These types let the audio thread write a
//! reading every block that any other thread copies.
//!
//! - [`SeqLockWriter`] and [`SeqLockReader`]: one value of a plain-data type (a type
//!   satisfying `NoUninit` and `AnyBitPattern`, which every `Pod` type does),
//!   read by copy from any thread.
//! - [`seq_slots`]: an array of such cells keyed by slot, drained by one reader,
//!   with an [`Epoch`] that makes every earlier write stale and a [`Generation`]
//!   that says how far the reader has swept. `Generation` and `Epoch` are
//!   32-bit `NoUninit` values, so a `tutti_rt_metrics::Gauge` carries either to any thread.
//! - [`SeqCount`]: the sequence word alone, for a block of memory that one side
//!   writes in place and another copies (shared memory between processes).
//!
//! [`Pod`], [`NoUninit`] and [`AnyBitPattern`] are re-exported from `bytemuck`.
//!
//! Every word is an atomic, so a read racing a write copies stale or mixed words
//! that the sequence check discards: there is no data race, and the crate has no
//! `unsafe`. The protocols are checked with the loom model checker.
//!
//! # Compared with the `seqlock` crate
//!
//! The `seqlock` crate on crates.io (version 0.2.0) is the same technique in one object,
//! `SeqLock<T>`. Its writer takes a `parking_lot` mutex (`lock_write`), so a writer can
//! wait for another writer, and it copies the value out with `ptr::read_volatile` inside
//! `unsafe`, racing a concurrent write. Here there is one writer by type
//! ([`SeqLockWriter::write`] takes `&mut self`), so a write never locks or waits; every
//! word of the value is an atomic, so a racing read is not a data race and the crate has no
//! `unsafe`; and the protocols are checked with loom.
//!
//! # Examples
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
//! // Any thread can copy the value whole; this one stands in for the audio thread.
//! let audio = std::thread::spawn(move || reader.read());
//! assert_eq!(audio.join().unwrap(), Some([0.25, -0.5]));
//! ```
//!
//! Slots keyed by index, drained by one reader:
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
//! It needs native 64-bit atomics and refuses to build for a target without them.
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

pub use bytemuck::{AnyBitPattern, NoUninit, Pod};
pub use seq_count::{SeqCount, SeqState};
pub use seq_lock::{Attempt, SeqLockReader, SeqLockWriter};
pub use seq_slots::{
    Epoch, Generation, SeqSlotsReader, SeqSlotsWriter, WriteGuard, WriteGuards, seq_slots,
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
