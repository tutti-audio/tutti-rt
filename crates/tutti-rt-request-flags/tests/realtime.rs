//! A set's raise and take inside an `RealtimeScope`: under the scope's `rtsan`
//! feature, RealtimeSanitizer aborts if any of these calls allocates, frees,
//! locks or waits.

#![cfg(not(loom))]

use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlag};
use tutti_rt_scope::RealtimeScope;

const RESTART: RequestFlag = RequestFlag::new(0).unwrap();
const LATENCY: RequestFlag = RequestFlag::new(31).unwrap();

/// A callee raises, and the taker takes, each inside a scope: the empty take is
/// one load, the full take one swap.
#[test]
fn raise_and_take_run_inside_a_scope() {
    let flags = AtomicRequestFlags::new();
    let _block = RealtimeScope::enter();
    assert!(flags.take().is_empty());
    flags.raise(RESTART);
    flags.raise(LATENCY);
    flags.raise(RESTART);
    let taken = flags.take();
    assert!(taken.contains(RESTART) && taken.contains(LATENCY));
    assert!(flags.take().is_empty(), "taken once");
}
