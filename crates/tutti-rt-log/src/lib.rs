#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]

mod batch;
mod channel;
mod macros;
mod max_level;
mod record;

pub use batch::{BATCH_CAPACITY, enabled, log, max_level, set_max_level};
pub use channel::{Lost, Receiver, Sender, TryIter, TrySendTextError, channel};
pub use max_level::MaxLevel;
pub use record::{Location, MAX_FIELDS, Record, TEXT_CAPACITY, Value};
// A record's level and a thread's maximum are `tracing-core`'s types, which the macros name. They
// are the ones `tracing` re-exports.
pub use tracing_core::{Level, LevelFilter};
