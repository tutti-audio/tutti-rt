//! Sequence locks: a value one thread overwrites in place and another copies
//! whole, without either side allocating, locking or waiting.
//!
//! The **audio thread** is the thread a sound driver calls to fill each buffer.
//! It has a deadline of a few milliseconds, so code that runs on it must not
//! allocate, free memory, take a lock or wait for another thread. A **block** is
//! one call of the audio callback. These types let the audio thread write a
//! reading every block that any other thread copies.
//!
//! - [`SeqWriter`] and [`SeqReader`]: one value of a plain-data type (a type
//!   satisfying `NoUninit` and `AnyBitPattern`, which every `Pod` type does),
//!   read by copy from any thread.
//! - [`seq_slots`]: an array of such cells keyed by slot, drained by one reader,
//!   with an [`Epoch`] that makes every earlier write stale and a [`Generation`]
//!   that says how far the reader has swept. `Generation` and `Epoch` are
//!   32-bit `NoUninit` values, so a `tutti_rt_metrics::Gauge` carries either to any thread.
//! - [`BlockSeq`]: the sequence word alone, for a block of memory that one side
//!   writes in place and another copies (shared memory between processes).
//!
//! [`Pod`], [`NoUninit`] and [`AnyBitPattern`] are re-exported from `bytemuck`.
//!
//! Every word is an atomic, so a read racing a write copies stale or mixed words
//! that the sequence check discards: there is no data race, and the crate has no
//! `unsafe`. The protocols are checked with the loom model checker.
//!
//! # Examples
//!
//! ```
//! use tutti_rt_seq::SeqWriter;
//!
//! let mut writer = SeqWriter::<[f32; 2]>::new();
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
//! use tutti_rt_seq::seq_slots;
//!
//! let (mut writer, mut reader) = seq_slots::<u32>(2);
//! writer.write(0, 10);
//! let mut got = Vec::new();
//! reader.drain(|slot, value, _epoch| got.push((slot, value)));
//! assert_eq!(got, [(0, 10)]);
//! ```

#![forbid(unsafe_code)]

mod block_seq;
mod seq_cell;
mod seq_slots;
mod sync;

pub use block_seq::{BlockSeq, SeqState};
pub use bytemuck::{AnyBitPattern, NoUninit, Pod};
pub use seq_cell::{Attempt, SeqReader, SeqWriter};
pub use seq_slots::{
    Epoch, Generation, SeqSlotsReader, SeqSlotsWriter, WriteHold, WriteHolds, seq_slots,
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
