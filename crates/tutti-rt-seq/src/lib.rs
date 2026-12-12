//! Sequence locks for an audio thread: a value one thread overwrites in place
//! and another copies whole, without either side allocating, locking or
//! waiting.
//!
//! - [`BlockSeq`]: the sequence word alone, for a block of memory that one side
//!   writes in place and another copies (shared memory between processes).
//! - [`SeqWriter`] and [`SeqReader`]: one value of a `Pod`-like type, read by
//!   copy from any thread.
//! - [`seq_slots`]: an array of such cells keyed by slot, drained by one reader,
//!   with an epoch that makes every earlier write stale and a [`Generation`]
//!   that says how far the reader has swept. `Generation` and `Epoch` are
//!   `AtomicWord`s, so a `tutti_rt_gauge::Gauge` carries either to any thread.
//!
//! Every word is an atomic, so a read racing a write copies stale or mixed
//! words that the sequence check discards: there is no data race, and the crate
//! has no `unsafe`. `loom` models check the shipped code.
//!
//! # Example
//!
//! ```
//! use tutti_rt_seq::SeqWriter;
//!
//! let mut writer = SeqWriter::<[f32; 2]>::new();
//! let reader = writer.reader();
//! assert_eq!(reader.read(0), Ok(None), "nothing written yet");
//!
//! writer.write([0.25, -0.5]);
//!
//! // Any thread can copy the value whole; this one stands in for the audio thread.
//! let audio = std::thread::spawn(move || reader.read(8));
//! assert_eq!(audio.join().unwrap(), Ok(Some([0.25, -0.5])));
//! ```

#![forbid(unsafe_code)]

mod block_seq;
mod seq_cell;
mod seq_slots;
mod sync;

pub use block_seq::{BlockSeq, SeqState};
pub use bytemuck::{AnyBitPattern, NoUninit, Pod};
pub use seq_cell::{Attempt, Contended, SeqReader, SeqWriter};
pub use seq_slots::{
    Epoch, Generation, SeqSlotsReader, SeqSlotsWriter, WriteHold, WriteHolds, seq_slots,
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
