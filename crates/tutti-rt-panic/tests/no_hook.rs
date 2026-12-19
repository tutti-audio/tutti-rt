//! Without `install_hook` a guard still catches and counts a panic, and its payload has no
//! site. This binary never installs the hook (the hook is process-global, so the tests that
//! do are in `tests/hook.rs`).

#![cfg(not(loom))]

use tutti_rt_metrics::SharedCounter;
use tutti_rt_panic::{Fuse, Fused, PanicCounter};

#[test]
fn without_the_hook_the_site_is_none_and_the_panic_is_counted() {
    let panics = SharedCounter::<u64>::new();
    let guard = PanicCounter::new(panics.clone());
    let payload = guard.run(|| -> () { panic!("no hook") }).unwrap_err();
    assert_eq!(payload.site(), None);
    assert_eq!(payload.message(), "no hook");
    assert_eq!(panics.get(), 1);

    let Fused::Panicked(payload) = Fuse::new().run(|| -> () { panic!("no hook either") }) else {
        unreachable!("the body panics");
    };
    assert_eq!(payload.site(), None);
}
