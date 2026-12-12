//! A latch's raise and drain inside an `RtScope`: under the scope's `rtsan`
//! feature, RealtimeSanitizer aborts if any of these calls allocates, frees,
//! locks or waits.

#![cfg(not(loom))]

use std::collections::VecDeque;
use tutti_rt_fault_latch::{Drained, FaultLatch};
use tutti_rt_scope::RtScope;

/// The producer raises inside a scope; the consumer drains a queue built and
/// filled outside the scope, inside one, and reads the item, then the failure.
#[test]
fn raise_and_drain_run_inside_a_scope() {
    let latch = FaultLatch::<()>::new();
    let mut queue: VecDeque<u32> = VecDeque::with_capacity(4);
    queue.push_back(7);
    {
        let _block = RtScope::enter();
        latch.raise(());
        latch.raise(());
        assert_eq!(latch.drain(|| queue.pop_front()), Drained::Item(7));
        assert_eq!(latch.drain(|| queue.pop_front()), Drained::Failed(()));
        assert!(latch.cause().is_some());
    }
}
