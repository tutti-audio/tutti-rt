//! The tick where no thread can start: the caller's `Bells::tick` runs the pass.

use crate::{Bells, Shared};

impl Bells {
    /// An empty set. There is no thread to tick it: the caller runs
    /// [`Bells::tick`].
    pub fn new() -> Self {
        let (shared, _parker) = Self::shared();
        Self { shared }
    }
}

impl Default for Bells {
    fn default() -> Self {
        Self::new()
    }
}

pub(super) fn inline_pass(shared: &Shared) {
    shared.pass();
}

/// No thread: the drop runs the last pass itself.
pub(super) fn drop_pass(shared: &Shared) {
    shared.last_pass();
}
