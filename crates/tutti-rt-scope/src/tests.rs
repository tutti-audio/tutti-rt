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
        // The spawn and the join allocate and wait: test scaffolding, sanctioned
        // so the `rtsan` feature does not report it.
        let other =
            sanctioned(|| std::thread::spawn(RtScope::is_inside).join()).expect("thread ran");
        assert!(!other, "another thread is not marked");
    }
    assert!(!RtScope::is_inside());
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
        // Raising a panic allocates; under the `rtsan` feature that is reported
        // inside the scope, so the raise is sanctioned as the crate's own panics are.
        sanctioned(|| panic!("the first panic"));
    });
    let message = unwound.expect_err("the first panic unwinds");
    assert_eq!(message.downcast_ref::<&str>(), Some(&"the first panic"));
}
