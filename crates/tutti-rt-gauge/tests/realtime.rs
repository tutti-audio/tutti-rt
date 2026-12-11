//! The audio end of a gauge, a counter and a tally inside an `RtScope`: under
//! the scope's `rtsan` feature, RealtimeSanitizer aborts if any of these calls
//! allocates, frees, locks or waits.

#![cfg(not(loom))]

use tutti_rt_gauge::{counter, gauge, tally};
use tutti_rt_scope::RtScope;

/// A gauge's set, a counter's add and a tally's add and read run inside a
/// scope; the cells are built, read back and dropped outside it.
#[test]
fn a_gauge_counter_and_tally_write_inside_a_scope() {
    let (mut level, reading) = gauge(0.0_f64);
    let (mut lost, total) = counter::<u64>();
    let dropped = tally::<u64>();
    let writer = dropped.writer();
    {
        let _block = RtScope::enter();
        level.set(-6.0);
        lost.add(2);
        lost.add(3);
        writer.add(4);
        assert_eq!(writer.get(), 4);
    }
    assert_eq!(reading.get(), -6.0);
    assert_eq!(total.get(), 5);
    assert_eq!(dropped.get(), 4);
}
