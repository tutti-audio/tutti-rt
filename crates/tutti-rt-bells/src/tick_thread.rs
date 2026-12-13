//! The tick where a thread can start: a value the caller runs on a thread of
//! its own, looping [`Shared::tick_once`] until the set is shut.

use std::sync::Arc;

use crate::{Bells, Parker, Shared};

/// The tick of a [`Bells`]: the loop that notices a ring and wakes the
/// waiting future's `Waker`. Made by [`Bells::new`]; inert until
/// [`run`](Self::run).
///
/// The caller runs it on a thread of its own and joins that thread after
/// dropping the [`Bells`]. It binds the thread of its first park, so it runs
/// on one thread only.
#[must_use = "a tick does nothing until it runs"]
pub struct Tick {
    shared: Arc<Shared>,
    parker: Parker,
}

impl Tick {
    /// Runs the tick on this thread: park until a bell has a waiter to wake or
    /// the [`Bells`] is dropped, then run one pass over every bell. Once the
    /// [`Bells`] is dropped it runs the last pass, which wakes a rung bell's
    /// waker and releases an unrung one's, and returns.
    ///
    /// It blocks, parked, between passes: run it on a thread that may wait.
    pub fn run(mut self) {
        while self.shared.tick_once(&mut self.parker) {}
    }
}

impl std::fmt::Debug for Tick {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tick").finish_non_exhaustive()
    }
}

impl Bells {
    /// Creates an empty set and its [`Tick`].
    ///
    /// The tick is `Some` here: run it with [`Tick::run`] on a thread of your
    /// own. On a target where no thread can start (`wasm32`) it is `None` and
    /// you call [`Bells::tick`] instead. Drop the set to end the tick, then
    /// join the thread running it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_bells::Bells;
    ///
    /// let (bells, tick) = Bells::new();
    /// let thread = std::thread::spawn(move || tick.map(|tick| tick.run()));
    /// drop(bells); // ends the tick
    /// thread.join().unwrap();
    /// ```
    pub fn new() -> (Self, Option<Tick>) {
        let (shared, parker) = Self::shared();
        let tick = Tick {
            shared: Arc::clone(&shared),
            parker,
        };
        (Self { shared }, Some(tick))
    }
}

/// The tick runs the passes: nothing to do here.
pub(super) fn inline_pass(_shared: &Shared) {}

/// The tick runs the last pass on its way out of `run`: nothing to do here.
pub(super) fn drop_pass(_shared: &Shared) {}
