//! The tick's body where something parks for it: the thread running a `Tick` on a native target,
//! the loom model's stepped `Ticker`.

use crate::sync::{fence, thread};
use crate::{Ordering, Shared, State};

impl State {
    /// Whether the tick has a waker to wake: raised, and someone waiting.
    fn wakeable(&self) -> bool {
        self.raised.load(Ordering::Acquire) && self.waiting.load(Ordering::Acquire)
    }
}

impl Shared {
    /// Some notifier is raised and has a waiter: the tick's pending check.
    pub(super) fn pending(&self) -> bool {
        self.notifiers().iter().any(|state| state.wakeable())
    }

    /// Park until a notifier has a waiter to wake or the set is shut, then run
    /// one pass; `false` once shut, after the last pass. `Tick::run` loops on it.
    ///
    /// The first call records the calling thread as the one a notification wakes.
    pub(super) fn tick_once(&self) -> bool {
        self.record_tick_thread();
        // `park` returns at once when a wake-up came since the last park, so
        // one that lands between this check and the park is not lost.
        while !self.has_work() {
            thread::park();
        }
        self.finish_tick()
    }

    /// Records the calling thread as the one a notification wakes, the first time.
    ///
    /// # Panics
    ///
    /// On another thread than the first time: no notification would wake it.
    pub(super) fn record_tick_thread(&self) {
        if let Some(tick_thread) = self.tick_thread.get() {
            assert!(
                tick_thread.id() == thread::current().id(),
                "a tick stays on the thread that it first ran on"
            );
        } else {
            // The notification's fence pairs with this one: a notification that does not find
            // the thread has its `raised` seen by the check below.
            let _ = self.tick_thread.set(thread::current());
            fence(Ordering::SeqCst);
        }
    }

    /// Whether the tick has something to do: a waker to wake, or the last pass.
    pub(super) fn has_work(&self) -> bool {
        self.shut.load(Ordering::Acquire) || self.pending()
    }

    /// The pass at the end of a tick. `false` once shut, after the last pass.
    pub(super) fn finish_tick(&self) -> bool {
        if self.shut.load(Ordering::Acquire) {
            self.last_pass();
            return false;
        }
        self.pass();
        true
    }
}
