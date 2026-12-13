//! Run one audio block's work on several threads at once, with the audio thread
//! taking part.
//!
//! The **audio thread** is the thread a sound driver calls to fill each buffer.
//! It has a deadline of a few milliseconds, so code that runs on it must not
//! allocate, free memory, take a lock or wait for another thread. A **block** is
//! one call of the audio callback. A **participant** is a thread that works on a
//! block: the audio thread (the caller) or a **helper thread** that you start and
//! own. A pool is the set of helper threads you own.
//!
//! - [`TaskGraph`] runs tasks that depend on one another, each exactly once per
//!   block and after all its predecessors.
//! - [`JobGate`] lends one closure to helper threads for one call.
//! - [`BlockWaits`] sets how long the audio thread and a helper each wait inside
//!   a block before giving way, by a clock you supply.
//!
//! You supply the helper threads and a clock; the crate starts no thread and
//! reads no clock. The protocols are checked with the loom model checker.
//!
//! # Examples
//!
//! ```
//! use std::sync::atomic::{AtomicU32, Ordering};
//! use std::time::{Duration, Instant};
//! use tutti_rt_parallel::{BlockWaits, Participant, TaskGraph, TaskId};
//!
//! fn since_start() -> Duration {
//!     static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
//!     START.get_or_init(Instant::now).elapsed()
//! }
//!
//! // A diamond: task 0, then 1 and 2, then 3.
//! let edges = [(0, 1), (0, 2), (1, 3), (2, 3)];
//! let mut graph =
//!     TaskGraph::new(4, edges.map(|(a, b)| (TaskId::new(a), TaskId::new(b)))).expect("no cycle");
//! let ran: [AtomicU32; 4] = Default::default();
//! let run = |task: TaskId| {
//!     if task.index() == 3 {
//!         // Both predecessors have run by now.
//!         assert_eq!(ran[1].load(Ordering::Acquire), 1);
//!         assert_eq!(ran[2].load(Ordering::Acquire), 1);
//!     }
//!     ran[task.index()].fetch_add(1, Ordering::Release);
//! };
//!
//! graph.begin();
//! let graph = &graph;
//! std::thread::scope(|scope| {
//!     // A pool's helper and the audio thread work the same block.
//!     scope.spawn(|| graph.work(Participant::Helper(1), BlockWaits::new(since_start), run));
//!     graph.work(Participant::Caller, BlockWaits::new(since_start), run);
//! });
//!
//! assert!(graph.done());
//! assert!(ran.iter().all(|n| n.load(Ordering::Acquire) == 1), "each task ran once");
//! ```
//!
//! # Implementation notes
//!
//! `JobGate` erases a borrowed job's lifetime for the helpers; that is the only
//! `unsafe` here, and `JobGate::run` neither returns nor unwinds until no helper
//! is inside the job.

mod job_gate;
mod spin;
mod sync;
mod task_graph;

pub use job_gate::{JobGate, Served};
pub use spin::BlockWaits;
pub use task_graph::{Participant, TaskGraph, TaskGraphError, TaskId};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
