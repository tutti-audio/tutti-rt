//! The tick where a thread can start: a value the caller runs on a thread of its own, looping
//! [`Shared::tick_once`] until the set is shut.

use std::sync::Arc;

use crate::{Notifiers, Shared};

/// The loop that notices a notification and wakes the waiting future's `Waker`. Made by
/// [`Notifiers::new`].
///
/// It does nothing until [`run`](Self::run). Run it on a thread of your own and join that thread
/// after you drop the [`Notifiers`].
#[must_use = "a tick does nothing until it runs"]
pub struct Tick {
    shared: Arc<Shared>,
}

impl Tick {
    /// Runs the tick on this thread until the [`Notifiers`] is dropped.
    ///
    /// It parks until a future is waiting on a raised notifier, then wakes it. When the set is
    /// dropped it runs the last pass, which wakes the futures on raised notifiers and releases the
    /// others, and returns. It blocks between passes, so run it on a thread that may wait.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_notify::Notifiers;
    ///
    /// let (notifiers, tick) = Notifiers::new();
    /// let ticker = std::thread::spawn(move || tick.map(|tick| tick.run()));
    /// drop(notifiers); // `run` returns
    /// ticker.join().unwrap();
    /// ```
    pub fn run(self) {
        while self.shared.tick_once() {}
    }
}

impl std::fmt::Debug for Tick {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tick").finish_non_exhaustive()
    }
}

impl Notifiers {
    /// Creates an empty set and its [`Tick`].
    ///
    /// The tick is `Some` here: run it with [`Tick::run`] on a thread of your own. On a target
    /// where no thread can start (`wasm32`) it is `None`, and you call [`Notifiers::tick`] instead.
    /// Drop the set to end the tick, then join its thread.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_notify::Notifiers;
    ///
    /// let (notifiers, tick) = Notifiers::new();
    /// let thread = std::thread::spawn(move || tick.map(|tick| tick.run()));
    /// drop(notifiers); // ends the tick
    /// thread.join().unwrap();
    /// ```
    pub fn new() -> (Self, Option<Tick>) {
        let shared = Self::shared();
        let tick = Tick {
            shared: Arc::clone(&shared),
        };
        (Self { shared }, Some(tick))
    }
}

/// The tick runs the passes: nothing to do here.
pub(super) fn inline_pass(_shared: &Shared) {}

/// The tick runs the last pass on its way out of `run`: nothing to do here.
pub(super) fn drop_pass(_shared: &Shared) {}
