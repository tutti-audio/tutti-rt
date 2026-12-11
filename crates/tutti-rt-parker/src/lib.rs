//! [`parker()`]: wake one parked thread from another, without the waker
//! ever waiting.
//!
//! A helper thread that has nothing to do parks; the audio thread, which
//! must not lock, allocate or wait, unparks it when work arrives. This is
//! the pair of fences and the park that a pool of helper threads carries, as
//! one primitive with a `loom` model over the shipped code.
//!
//! [`parker()`] makes the pair: an [`Unparker`], the waking side (`Clone`,
//! `Send + Sync`, held by every waker), and a [`Parker`], the waiting side.
//! There is one `Parker` per pair, by type: it is not `Clone`, and `park`
//! takes `&mut self`. It binds the thread of its first park and stays on
//! it: a park from another thread panics, since an unpark wakes one thread
//! only.
//!
//! # Example
//!
//! ```
//! use std::sync::Arc;
//! use std::sync::atomic::{AtomicBool, Ordering};
//! use tutti_rt_parker::parker;
//!
//! let (unparker, mut parker) = parker();
//! let work = Arc::new(AtomicBool::new(false));
//!
//! let helper = std::thread::spawn({
//!     let work = Arc::clone(&work);
//!     move || {
//!         // Park until there is work. `park` runs the closure after announcing the
//!         // park, so a wake-up between the check and the park is not lost.
//!         while !work.load(Ordering::Acquire) {
//!             parker.park(|| work.load(Ordering::Acquire));
//!         }
//!     }
//! });
//!
//! // The waker publishes the work, then unparks; it never waits.
//! work.store(true, Ordering::Release);
//! unparker.unpark();
//! helper.join().unwrap();
//! ```
//!
//! # The protocol
//!
//! The waker **publishes** what the parker is waiting for (opens a gate,
//! pushes to a ring, sets a flag: any write), then calls
//! [`unpark`](Unparker::unpark). The parker calls [`park`](Parker::park)
//! with a closure that reads what the waker publishes:
//!
//! 1. `park` stores `parked = true`, issues a `SeqCst` fence, then runs the
//!    closure; only if it says nothing is pending does it park the thread;
//! 2. `unpark` issues a `SeqCst` fence, then reads `parked`; only if it is
//!    set does it clear it and unpark the thread.
//!
//! The two `SeqCst` fences are totally ordered (this is the store-load
//! Dekker pattern), so either the closure sees the waker's write and the
//! parker does not park, or `unpark` sees `parked` and unparks. An unpark
//! that lands before the park is not lost either: `unpark` before `park`
//! makes the park return at once. Fences rather than `SeqCst` accesses
//! because `loom` models a fence exactly and treats a `SeqCst` access as
//! `AcqRel`.
//!
//! # What the unparker costs
//!
//! `unpark` allocates nothing and takes no lock. With no parker parked it is
//! a fence and a load. With one parked it is also a swap and
//! `Thread::unpark`, which is a futex wake on Linux (a system call; the
//! wake-up itself, not a wait: it does not block on the parked thread).
//! [`unpark_first`](Unparker::unpark_first) unparks several parkers after
//! one fence.
//!
//! # Spurious returns
//!
//! `park` may return with nothing pending: the thread's park can return
//! spuriously, an `unpark` that found the closure already true leaves its
//! token for the next park, and a timeout ends it. The caller loops and
//! rechecks what it waits for, as with any park.

#![forbid(unsafe_code)]

mod parker;
mod sync;

pub use parker::{Parker, Unparker, parker};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
