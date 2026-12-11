//! The audio side of a cell inside an `RtScope`: under the scope's `rtsan`
//! feature, RealtimeSanitizer aborts if any of these calls allocates, frees,
//! locks or waits.

#![cfg(not(loom))]

use tutti_rt_atomic_cell::{AtomicCell, AtomicWord};
use tutti_rt_scope::RtScope;

#[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
enum Mode {
    Off,
    On,
}

/// Loads, stores and swaps a cell, every call inside a scope.
#[test]
fn the_audio_side_of_a_cell_runs_inside_a_scope() {
    let mode = AtomicCell::new(Mode::Off);
    let pair = AtomicCell::new([0u32, 0]);
    {
        let _block = RtScope::enter();
        assert_eq!(mode.load(), Mode::Off);
        mode.store(Mode::On);
        assert_eq!(mode.swap(Mode::Off), Mode::On);
        pair.store([1, 2]);
        assert_eq!(pair.load(), [1, 2]);
    }
    assert_eq!(mode.load(), Mode::Off);
}
