//! The tick where no thread can start: the caller's `Notifiers::tick` runs the pass.

use crate::{Notifiers, Shared};

/// The tick of a [`Notifiers`] where no thread can start: there is none, so no
/// value of this type exists and [`Notifiers::new`] returns `None` for it. The
/// caller runs [`Notifiers::tick`] instead.
#[derive(Debug)]
pub enum Tick {}

impl Tick {
    /// Runs the tick on this thread. Unreachable here, as no `Tick` is made.
    pub fn run(self) {
        match self {}
    }
}

impl Notifiers {
    /// Creates an empty set and no [`Tick`]: there is no thread to run one, so
    /// call [`Notifiers::tick`] yourself. On a target where a thread can start the
    /// tick is `Some`.
    pub fn new() -> (Self, Option<Tick>) {
        let shared = Self::shared();
        (Self { shared }, None)
    }
}

pub(super) fn inline_pass(shared: &Shared) {
    shared.pass();
}

/// No thread: the drop runs the last pass itself.
pub(super) fn drop_pass(shared: &Shared) {
    shared.last_pass();
}
