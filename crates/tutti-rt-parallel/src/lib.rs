//! Running one audio block's work across threads, with the audio thread
//! taking part and never waiting on a lock.
//!
//! - [`TaskGraph`]: a DAG of tasks run once per block by any number of
//!   participants, each task after all its predecessors.
//! - [`JobGate`]: lends a borrowed job to a pool's helper threads for one
//!   call; [`run`](JobGate::run) neither returns nor unwinds until no helper
//!   is inside the job.
//! - [`BlockWaits`]: how long the audio thread and a helper each wait inside
//!   a block before giving way, by the caller's clock.
//!
//! The crate starts no thread and reads no clock: the pool owns the helper
//! threads, and [`BlockWaits`] carries the pool's clock. `loom` models check
//! the gate and the task graph.
//!
//! # Unsafe
//!
//! `JobGate` erases a borrowed job's lifetime for the helpers: `run` neither
//! returns nor unwinds until no helper is inside the job (a store-load pair
//! with `SeqCst` fences).

mod job_gate;
mod spin;
mod sync;
mod task_graph;

pub use job_gate::{JobGate, Served};
pub use spin::BlockWaits;
pub use task_graph::{Participant, TaskGraph, TaskGraphError, TaskId};
