//! The primitives the parker is written against: `loom`'s under `--cfg loom`,
//! `std`'s otherwise, so a model checks the code that ships.

#[cfg(loom)]
pub(crate) use loom::sync::atomic::{AtomicBool, Ordering, fence};
#[cfg(loom)]
pub(crate) use loom::thread::{Thread, ThreadId, current, park};

#[cfg(not(loom))]
pub(crate) use std::sync::atomic::{AtomicBool, Ordering, fence};
#[cfg(not(loom))]
pub(crate) use std::thread::{Thread, ThreadId, current, park};
