use super::*;

/// The mark lasts exactly as long as the guard, nests, and is per thread.
#[test]
fn the_mark_is_scoped_nested_and_per_thread() {
    assert!(!RtScope::is_inside());
    {
        let _outer = RtScope::enter();
        assert!(RtScope::is_inside());
        {
            let _inner = RtScope::enter();
            assert!(RtScope::is_inside());
        }
        assert!(RtScope::is_inside(), "the inner guard ends only itself");
        let other = std::thread::spawn(RtScope::is_inside)
            .join()
            .expect("thread ran");
        assert!(!other, "another thread is not marked");
    }
    assert!(!RtScope::is_inside());
}

/// A wait inside a scope panics in a debug build, and never outside one.
#[test]
fn a_wait_inside_a_scope_panics_in_debug_only() {
    let waits = || std::panic::catch_unwind(|| RtScope::check_not_blocking("a lock")).is_ok();
    assert!(waits(), "outside a scope a wait is allowed");
    let _block = RtScope::enter();
    assert_eq!(waits(), !cfg!(debug_assertions));
}

/// A check while the thread already unwinds does not panic again, so a first
/// panic inside a block is never turned into an abort.
#[test]
fn a_check_during_an_unwind_does_not_panic_again() {
    struct DropsInside;
    impl Drop for DropsInside {
        fn drop(&mut self) {
            RtScope::check_outside("a value");
        }
    }
    let unwound = std::panic::catch_unwind(|| {
        let _block = RtScope::enter();
        let _value = DropsInside;
        panic!("the first panic");
    });
    let message = unwound.expect_err("the first panic unwinds");
    assert_eq!(message.downcast_ref::<&str>(), Some(&"the first panic"));
}
