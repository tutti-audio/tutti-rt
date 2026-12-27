//! [`TickThreads`]: which thread a notification unparks, changed while the audio thread reads it.
//!
//! There are two places for a thread's handle, and an index says which one is current. The thread
//! that ticks writes the other place and then publishes the index, so only the two latest threads
//! are kept, however many tick.
//!
//! One thread at a time writes, the one that holds the `Tick`. The audio thread only tries to read,
//! and gives up if the writer is at its place. The writer is at the place that was not current, so
//! an index published since the audio thread read it is behind that attempt. The fence after that
//! publish follows the notification's fence, so the thread that published sees the notification
//! itself, in the check it makes before it parks.

use std::sync::TryLockError;

use tutti_rt_scope::permit;

use crate::sync::{AtomicUsize, Ordering, RwLock, thread};

pub(crate) struct TickThreads {
    places: [RwLock<Option<thread::Thread>>; 2],
    current: AtomicUsize,
}

impl TickThreads {
    pub(crate) fn new() -> Self {
        Self {
            places: [RwLock::new(None), RwLock::new(None)],
            current: AtomicUsize::new(0),
        }
    }

    /// Unparks the thread of the latest [`record`](Self::record), unless a later one is being
    /// recorded. It neither waits nor allocates, and it frees nothing: the handle stays where it
    /// is.
    pub(crate) fn unpark(&self) {
        let place = match self.places[self.current.load(Ordering::Acquire)].try_read() {
            Ok(place) => place,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        // Letting go of the place wakes a writer that waits for it, as `unpark` wakes a thread.
        permit(move || {
            if let Some(thread) = &*place {
                thread.unpark();
            }
            drop(place);
        });
    }

    /// Makes the calling thread the current one.
    ///
    /// The fence pairs with the notification's: a notification that does not see this thread has
    /// its `raised` seen by the check the caller makes next.
    #[cfg(any(loom, not(target_arch = "wasm32")))]
    pub(crate) fn record(&self) {
        let me = thread::current();
        // Only this thread writes now, so it can read both without waiting.
        let current = self.current.load(Ordering::Relaxed);
        let is_current = self.places[current]
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|thread| thread.id() == me.id());
        if is_current {
            return;
        }
        let next = 1 - current;
        // It waits for a notification that read the index before the last publish.
        let old = self.places[next]
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replace(me);
        // It may be the last handle of a thread that ended: freed here, with no lock held.
        drop(old);
        self.current.store(next, Ordering::Release);
        crate::sync::fence(Ordering::SeqCst);
    }
}
