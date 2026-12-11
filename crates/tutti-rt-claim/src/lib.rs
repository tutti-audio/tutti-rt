//! Claims for an audio thread: a value, or elements of a slice, taken without
//! waiting by one holder or by many readers, and checked at run time.
//!
//! - [`AudioThreadCell`]: a `&self`-reachable value the audio callback borrows
//!   mutably, with a claim word that turns an overlapping borrow into a refusal
//!   instead of undefined behaviour.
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

mod backoff;
mod cell;
mod claim;
mod claim_lock;
mod split;
mod sync;

pub use backoff::Backoff;
pub use cell::{AudioThreadCell, BorrowGuard, BorrowRef};
pub use claim_lock::{Claim, ClaimGuard};
pub use split::{ClaimConflict, ClaimTable, Claimed, ClaimedRun, Held, RwView, SplitMut, SplitRw};
