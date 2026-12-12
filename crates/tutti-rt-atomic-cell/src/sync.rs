//! The primitives the cell is written against: `loom`'s under `--cfg loom`,
//! `std`'s otherwise, so a model checks the code that ships.

#[cfg(not(loom))]
pub(crate) use core::sync::atomic::{AtomicU64, Ordering};
#[cfg(loom)]
pub(crate) use loom::sync::atomic::{AtomicU64, Ordering};
