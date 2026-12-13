//! Shared access that is checked at run time and never blocks.
//!
//! The **audio thread** is the thread a sound driver calls to fill each buffer.
//! It has a deadline of a few milliseconds, so code that runs on it must not
//! allocate, free memory, take a lock or wait for another thread. A **control
//! thread** is any other thread, where all of that is fine.
//!
//! - [`Claim`] hands a value to one holder at a time. The audio thread takes it
//!   if it is free and moves on if not; a control thread can wait for it.
//! - [`SplitMut`] and [`SplitRw`] let several threads claim disjoint elements,
//!   or chunks, of one slice. [`SplitRw`] also allows shared claims on a chunk,
//!   through a per-thread [`RwView`].
//!
//! A claim that would conflict is refused; it does not wait. The protocols are
//! checked with the loom model checker.
//!
//! # Examples
//!
//! ```
//! use std::sync::Arc;
//! use tutti_rt_claim::Claim;
//!
//! let claim = Arc::new(Claim::new(vec![0.0_f32; 4]));
//!
//! // The audio side takes the claim if it is free, and never waits.
//! let audio = std::thread::spawn({
//!     let claim = Arc::clone(&claim);
//!     move || {
//!         let mut frames = claim.try_claim().expect("nobody else holds it");
//!         frames[0] = 1.0;
//!         assert!(claim.try_claim().is_none(), "one holder at a time");
//!     }
//! });
//! audio.join().unwrap();
//!
//! // The control side takes the value out when it is done with the claim.
//! let frames = claim.take().expect("not taken yet");
//! assert_eq!(frames, [1.0, 0.0, 0.0, 0.0]);
//! assert!(claim.try_claim().is_none(), "gone once taken");
//! ```

mod backoff;
mod claim;
mod claim_lock;
mod split;
mod sync;

pub use claim_lock::{Claim, ClaimGuard};
pub use split::{
    Chunk, ChunkRequest, ClaimBuffer, ClaimConflict, ClaimElementGuard, ClaimRunGuard, ClaimTable,
    RwView, SplitMut, SplitRw,
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
