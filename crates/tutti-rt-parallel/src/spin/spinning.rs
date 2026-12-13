//! The caller's wait where it only spins: every platform but Linux and
//! Android (see the notes above `mod caller` in `spin.rs`).

use super::BlockWaits;
use std::hint::spin_loop;

/// A wait that only spins; neither the counter nor the budget applies.
pub(crate) struct SpinThenYield;

impl SpinThenYield {
    /// A wait on a counter now at `_seen`; `_waits` is ignored, as the
    /// caller never yields here.
    pub(crate) fn new(_seen: u32, _waits: BlockWaits) -> Self {
        Self
    }

    /// One step of the wait; the counter's value `_now` is not consulted.
    pub(crate) fn wait(&mut self, _now: u32) {
        spin_loop();
    }
}
