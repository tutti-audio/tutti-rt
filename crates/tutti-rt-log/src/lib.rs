#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod batch;
mod channel;
mod emit;
mod max_level;
mod record;

pub use batch::{BATCH_CAPACITY, Batch};
pub use channel::{Lost, Receiver, Sender, TryIter, channel};
pub use emit::{EMIT_TARGET, emit};
pub use max_level::MaxLevel;
pub use record::{Location, MAX_FIELDS, Record, TEXT_CAPACITY, Value};
