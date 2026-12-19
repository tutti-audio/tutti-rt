#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod batch;
mod channel;
mod emit;
mod gate;
mod record;

pub use batch::{BATCH_CAPACITY, Batch};
pub use channel::{Lost, Reader, TryIter, Writer, channel};
pub use emit::{EMIT_TARGET, emit};
pub use gate::Gate;
pub use record::{Location, MAX_FIELDS, Record, TEXT_CAPACITY, Value};
