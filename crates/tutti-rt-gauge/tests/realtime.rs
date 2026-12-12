//! The audio end of a gauge, a counter and a tally inside an `RtScope`: under
//! the scope's `rtsan` feature, RealtimeSanitizer aborts if any of these calls
//! allocates, frees, locks or waits.

#![cfg(not(loom))]

use tutti_rt_atomic_cell::AtomicWord;
use tutti_rt_gauge::{Tally, counter, gauge};
use tutti_rt_scope::RtScope;

#[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
enum Level {
    Quiet,
    Loud,
}

/// A gauge's set, a counter's add and a tally's add and read run inside a
/// scope; the cells are built, read back and dropped outside it.
#[test]
fn a_gauge_counter_and_tally_write_inside_a_scope() {
    let (mut level, reading) = gauge(Level::Quiet);
    let (mut lost, total) = counter::<u64>();
    let dropped = Tally::<u64>::new();
    {
        let _block = RtScope::enter();
        level.set(Level::Loud);
        lost.add(2);
        lost.add(3);
        dropped.add(4);
        assert_eq!(dropped.get(), 4);
    }
    assert_eq!(reading.get(), Level::Loud);
    assert_eq!(total.get(), 5);
    assert_eq!(dropped.get(), 4);
}
