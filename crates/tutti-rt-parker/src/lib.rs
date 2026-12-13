//! Park a thread until it is woken, where the waking thread never blocks, never
//! locks and never allocates.
//!
//! The **audio thread** is the thread a sound driver calls to fill each buffer.
//! It has a deadline of a few milliseconds, so code that runs on it must not
//! allocate, free memory, take a lock or wait for another thread. This crate lets
//! the audio thread wake a helper thread that has nothing to do and is parked.
//!
//! [`parker()`] returns an [`Unparker`] (the waking half, `Clone`, `Send + Sync`,
//! held by every waker) and a [`Parker`] (the waiting half, one per pair). The
//! `Parker` is not `Clone`, and `park` takes `&mut self`. It binds the thread of
//! its first park and stays on it: a park from another thread panics, since an
//! unpark wakes one thread only.
//!
//! Unlike `std::thread::park`, the parker checks a condition you supply after
//! announcing that it will park, so a wake-up that races with the park is never
//! lost.
//!
//! # Examples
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
//! # Implementation notes
//!
//! `park` announces that it is about to sleep, then checks `pending`; `unpark`
//! first writes, then checks whether a thread announced it: one of the two
//! always sees the other.
//!
//! The waker **writes** what the parker is waiting for (opens a gate, pushes to
//! a ring, sets a flag: any write; the write must be visible to the parker, for
//! instance through a release store or a lock-free queue), then calls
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
//! ## What the unparker costs
//!
//! `unpark` allocates nothing and takes no lock. With no parker parked it is
//! a fence and a load. With one parked it is also a swap and
//! `Thread::unpark`, which is a futex wake on Linux (a system call; the
//! wake-up itself, not a wait: it does not block on the parked thread).
//! [`unpark_first`](Unparker::unpark_first) unparks several parkers after
//! one fence.
//!
//! ## Spurious returns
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
