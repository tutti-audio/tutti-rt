//! The tick where a thread can start: a value the caller runs on a thread of its own, looping
//! [`Shared::tick_once`] until the set is shut.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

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

    /// Runs one pass, on a thread that also has other work. Returns `false` when the [`Notifiers`]
    /// is dropped: that pass was the last one.
    ///
    /// Before the pass it waits until a future is waiting on a raised notifier or the set is
    /// dropped, but not longer than `timeout`. It also stops waiting when some code
    /// [unparks](std::thread::Thread::unpark) this thread, and may do so for no reason.
    ///
    /// Call it until it returns `false`. The last pass wakes the futures on raised notifiers and
    /// releases the others, and without it they wait for ever. A call after that returns `false` at
    /// once.
    ///
    /// # Moving between threads
    ///
    /// Each call may be on another thread, and a notification wakes the thread of the latest one.
    /// A set of threads can so take turns: one that has ticked hands the `Tick` on before it does
    /// something long. A notification made while no thread is in a call is seen by the next.
    ///
    /// # Examples
    ///
    /// A loop that does its own work every 10 ms, and earlier if it is notified:
    ///
    /// ```
    /// use std::thread;
    /// use std::time::Duration;
    /// use tutti_rt_notify::Notifiers;
    ///
    /// let (notifiers, tick) = Notifiers::new();
    /// let mut tick = tick.expect("this target can start a thread");
    /// let worker = thread::spawn(move || {
    ///     while tick.run_once(Duration::from_millis(10)) {
    ///         // Its own work.
    ///     }
    /// });
    /// drop(notifiers); // ends the loop
    /// worker.join().unwrap();
    /// ```
    pub fn run_once(&mut self, timeout: Duration) -> bool {
        self.shared.tick_threads.record();
        // As in `Shared::tick_once`, a wake-up between the check and the park is not lost.
        if !self.shared.has_work() {
            thread::park_timeout(timeout);
        }
        self.shared.finish_tick()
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

/// The tick runs the last pass when it notices the drop: nothing to do here.
pub(super) fn drop_pass(_shared: &Shared) {}
