//! A `PanicCounter` and a `Fuse` running a body that does not panic inside an
//! `RealtimeScope`: under the scope's `rtsan` feature, RealtimeSanitizer aborts if
//! either guard allocates, frees, locks or waits on the path that returns.

#![cfg(not(loom))]

use tutti_rt_metrics::Count;
use tutti_rt_metrics::SharedCounter;
use tutti_rt_panic::{Fuse, Fused, PanicCounter};
use tutti_rt_scope::RealtimeScope;

/// A count of contained panics.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Panics(u64);

impl Count for Panics {
    type Words = [u64; 1];
    fn to_words(self) -> [u64; 1] {
        [self.0]
    }
    fn from_words([count]: [u64; 1]) -> Self {
        Self(count)
    }
}

/// A returning body keeps its value in both guards, and counts and blows
/// nothing.
#[test]
fn a_returning_body_runs_inside_a_scope() {
    let panics = SharedCounter::<Panics>::new();
    let guard = PanicCounter::new(panics.clone());
    let fuse = Fuse::new();
    {
        let _block = RealtimeScope::enter();
        assert_eq!(guard.run(|| 41 + 1).ok(), Some(42));
        assert!(matches!(fuse.run(|| 7), Fused::Ran(7)));
        assert!(!fuse.is_blown());
    }
    assert_eq!(panics.get(), Panics(0));
}
