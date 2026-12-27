//! [`TickThreads`]: which thread a notification unparks, changed without a lock.
//!
//! A thread that ticks gets a place in a list that only grows, and an index says whose turn it
//! is. The audio thread reads the index and walks to the place: loads alone. The list is as long
//! as the number of different threads that have ticked.
//!
//! One thread at a time writes, the one that holds the `Tick`.

use std::sync::OnceLock;

use crate::sync::{AtomicUsize, Ordering, thread};

#[derive(Default)]
struct Place {
    thread: OnceLock<thread::Thread>,
    next: OnceLock<Box<Place>>,
}

pub(crate) struct TickThreads {
    first: Place,
    current: AtomicUsize,
}

impl TickThreads {
    pub(crate) fn new() -> Self {
        Self {
            first: Place::default(),
            current: AtomicUsize::new(0),
        }
    }

    /// The thread of the latest [`record`](Self::record). Neither locks nor allocates.
    pub(crate) fn current(&self) -> Option<&thread::Thread> {
        let mut place = &self.first;
        for _ in 0..self.current.load(Ordering::Acquire) {
            place = place.next.get()?;
        }
        place.thread.get()
    }

    /// Makes the calling thread the current one.
    ///
    /// The fence pairs with the notification's: a notification that does not see this thread has
    /// its `raised` seen by the check the caller makes next.
    #[cfg(any(loom, not(target_arch = "wasm32")))]
    pub(crate) fn record(&self) {
        let me = thread::current();
        if self.current().is_some_and(|thread| thread.id() == me.id()) {
            return;
        }
        let mut place = &self.first;
        let mut index = 0;
        while place.thread.get_or_init(|| me.clone()).id() != me.id() {
            place = place.next.get_or_init(Box::default);
            index += 1;
        }
        self.current.store(index, Ordering::Release);
        crate::sync::fence(Ordering::SeqCst);
    }
}
