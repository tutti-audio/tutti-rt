//! The atomics the slot is written against: `loom`'s under `--cfg loom`, `std`'s
//! otherwise, so a model checks the code that ships.

#[cfg(loom)]
pub(crate) use loom::sync::atomic::{AtomicBool, AtomicU8, Ordering};

#[cfg(not(loom))]
pub(crate) use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

#[cfg(not(loom))]
use crossbeam_queue::ArrayQueue;

/// One of the cells a sent value travels in: a queue of capacity 1.
///
/// `crossbeam_queue::ArrayQueue` makes no system call, but its `pop` spins while a `push` into the
/// same place is unfinished, and its `push` while a `pop` is. The slot's protocol keeps the two
/// apart.
#[cfg(not(loom))]
pub(crate) struct CellQueue<T>(ArrayQueue<T>);

#[cfg(not(loom))]
impl<T> CellQueue<T> {
    pub(crate) fn new() -> Self {
        Self(ArrayQueue::new(1))
    }

    pub(crate) fn push(&self, value: T) -> Result<(), T> {
        self.0.push(value)
    }

    pub(crate) fn pop(&self) -> Option<T> {
        self.0.pop()
    }
}

/// The model of a cell. `ArrayQueue` has no loom support, so this stands for it, and fails the
/// model where the real one would spin: a `push` and a `pop` of one cell at the same time.
#[cfg(loom)]
pub(crate) struct CellQueue<T>(loom::sync::Mutex<Option<T>>, loom::cell::UnsafeCell<()>);

#[cfg(loom)]
impl<T> CellQueue<T> {
    pub(crate) fn new() -> Self {
        Self(
            loom::sync::Mutex::new(None),
            loom::cell::UnsafeCell::new(()),
        )
    }

    pub(crate) fn push(&self, value: T) -> Result<(), T> {
        let mut contents = self.enter();
        if contents.is_some() {
            return Err(value);
        }
        *contents = Some(value);
        Ok(())
    }

    pub(crate) fn pop(&self) -> Option<T> {
        self.enter().take()
    }

    /// Opens the cell. A model in which another thread uses it at the same time fails here, with
    /// loom's "Causality violation".
    fn enter(&self) -> loom::sync::MutexGuard<'_, Option<T>> {
        // Before the lock, which would put the two uses in an order.
        self.1.with_mut(|_| ());
        self.0
            .try_lock()
            .expect("a push and a pop of one cell never meet")
    }
}
