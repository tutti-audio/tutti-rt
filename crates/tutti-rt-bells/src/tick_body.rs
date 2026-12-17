//! The tick's body where something parks for it: the thread running a `Tick` on a native target, the
//! loom model's stepped `Ticker`.

use crate::sync::{current, fence, park};
use crate::{Ordering, Shared, State};

impl State {
    /// Whether the tick has a waker to wake: rung, and someone waiting.
    fn wakeable(&self) -> bool {
        self.rung.load(Ordering::Acquire) && self.waiting.load(Ordering::Acquire)
    }
}

impl Shared {
    /// Some bell is rung and has a waiter: the tick's pending check.
    pub(super) fn pending(&self) -> bool {
        self.bells().iter().any(|state| state.wakeable())
    }

    /// Park until a bell has a waiter to wake or the set is shut, then run
    /// one pass; `false` once shut, after the last pass. `Tick::run` loops on it.
    ///
    /// The first call records the calling thread as the one a ring wakes.
    pub(super) fn tick_once(&self) -> bool {
        if self.tick_thread.get().is_none() {
            // The ring's fence pairs with this one: a ring that does not find
            // the thread has its `rung` seen by the check below.
            let _ = self.tick_thread.set(current());
            fence(Ordering::SeqCst);
        }
        // `park` returns at once when a wake-up came since the last park, so
        // one that lands between this check and the park is not lost.
        while !(self.shut.load(Ordering::Acquire) || self.pending()) {
            park();
        }
        if self.shut.load(Ordering::Acquire) {
            self.last_pass();
            return false;
        }
        self.pass();
        true
    }
}
