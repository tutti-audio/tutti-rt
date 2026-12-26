//! The audio end of a gauge, a counter and a shared counter inside a `RealtimeScope`: under
//! the scope's `rtsan` feature, RealtimeSanitizer aborts if any of these calls
//! allocates, frees, locks or waits.

// The writers' scope check, and `tutti_rt_scope` with it, comes with `std`.
#![cfg(all(feature = "std", not(loom)))]

use tutti_rt_metrics::{NoUninit, counter, gauge, shared_counter};
use tutti_rt_scope::RealtimeScope;

#[derive(Clone, Copy, Debug, PartialEq, NoUninit)]
#[repr(u8)]
enum Level {
    Quiet,
    Loud,
}

/// A gauge's set, a counter's add and a shared counter's add and read run inside a
/// scope; the cells are built, read back and dropped outside it.
#[test]
fn a_gauge_counter_and_shared_counter_write_inside_a_scope() {
    let (mut level, reading) = gauge(Level::Quiet);
    let (mut lost, total) = counter::<u64>();
    let (drops, dropped) = shared_counter::<u64>();
    {
        let _block = RealtimeScope::enter();
        level.set(Level::Loud);
        lost.add(2);
        lost.add(3);
        drops.add(4);
        assert_eq!(dropped.get(), 4);
    }
    assert_eq!(reading.get(), Level::Loud);
    assert_eq!(total.get(), 5);
    assert_eq!(dropped.get(), 4);
}
