//! Waiting around an audio thread, which itself never waits.
//!
//! - [`Mutex`], [`RwLock`] and [`Condvar`]: std's, except that each panics, in
//!   a debug build, before it waits inside an [`RtScope`](tutti_rt_scope::RtScope),
//!   and a poisoned lock answers its guard. A block that takes a lock fails
//!   every debug test that reaches it.
//! - [`parker()`]: a helper thread parks, and the audio thread wakes it without
//!   waiting, allocating or locking. A `loom` model checks the shipped code.

mod locks;
mod parker;
mod sync;

pub use locks::{Condvar, Mutex, RwLock};
pub use parker::{Parker, Unparker, parker};
