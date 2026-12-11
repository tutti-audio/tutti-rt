//! Claims for an audio thread: a value, or elements of a slice, taken without
//! waiting by one holder or by many readers, and checked at run time.
//!
//! - [`Claim`]: a value one holder at a time, taken by the audio side without
//!   waiting or by a control thread that waits; dead for good once a holder
//!   panics.
//! - [`SplitMut`] and [`SplitRw`]: one slice split across threads, with
//!   exclusive claims on single elements, or shared and exclusive claims on
//!   fixed-size chunks through a per-thread [`RwView`].
//! - [`Backoff`]: how a control thread waits for a word another thread changes,
//!   without a lock and without the other side signalling.
//!
//! The claim word is one atomic that grants either any number of shared claims
//! or one exclusive claim, never both. `loom` models check the shipped code.
//!
//! # Example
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

pub use backoff::Backoff;
pub use claim_lock::{Claim, ClaimGuard};
pub use split::{
    Access, Chunk, ClaimConflict, ClaimTable, Claimed, ClaimedRun, Held, Request, RwView, SplitMut,
    SplitRw,
};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
