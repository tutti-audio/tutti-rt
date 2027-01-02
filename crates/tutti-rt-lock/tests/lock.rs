//! The locks recover poison everywhere, panic on a wait inside a `RealtimeScope` in a debug
//! build, and let the `try_*` calls through.
//!
//! The tests of the debug panic are compiled out with the `rtsan` feature: raising a panic
//! allocates, and RealtimeSanitizer aborts on an allocation inside a `RealtimeScope`. The default
//! test run, without the feature, runs them.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::Duration;

use tutti_rt_lock::{Condvar, Mutex, RwLock};
use tutti_rt_scope::{RealtimeScope, permit};

#[cfg(all(debug_assertions, not(feature = "rtsan")))]
fn panic_text(result: std::thread::Result<()>) -> String {
    let payload = result.expect_err("the call panicked");
    payload
        .downcast_ref::<String>()
        .cloned()
        .expect("a formatted panic message")
}

#[cfg(all(debug_assertions, not(feature = "rtsan")))]
#[test]
fn locking_inside_a_scope_panics_naming_the_lock_call() {
    let m = Mutex::new(0);
    let _block = RealtimeScope::enter();
    let text = panic_text(catch_unwind(AssertUnwindSafe(|| drop(m.lock()))));
    assert!(text.contains("Mutex::lock on the audio thread"), "{text}");
}

#[cfg(all(debug_assertions, not(feature = "rtsan")))]
#[test]
fn waiting_on_a_condvar_inside_a_scope_panics_for_every_wait() {
    let m = Mutex::new(false);
    let cv = Condvar::new();
    let _block = RealtimeScope::enter();
    let text = panic_text(catch_unwind(AssertUnwindSafe(|| {
        drop(cv.wait(m.lock()));
    })));
    // The panic comes from the lock call first; take the guard outside the scope.
    assert!(text.contains("Mutex::lock"), "{text}");
    drop(_block);

    let guard = m.lock();
    let block = RealtimeScope::enter();
    let text = panic_text(catch_unwind(AssertUnwindSafe(|| {
        drop(cv.wait_timeout(guard, Duration::ZERO));
    })));
    assert!(text.contains("Condvar::wait_timeout"), "{text}");
    drop(block);

    let guard = m.lock();
    let block = RealtimeScope::enter();
    let text = panic_text(catch_unwind(AssertUnwindSafe(|| {
        drop(cv.wait_while(guard, |ready| !*ready));
    })));
    assert!(text.contains("Condvar::wait_while"), "{text}");
    drop(block);
}

#[cfg(all(debug_assertions, not(feature = "rtsan")))]
#[test]
fn reading_or_writing_an_rwlock_inside_a_scope_panics_naming_the_call() {
    let l = RwLock::new(0);
    let _block = RealtimeScope::enter();
    let read = panic_text(catch_unwind(AssertUnwindSafe(|| drop(l.read()))));
    assert!(read.contains("RwLock::read on the audio thread"), "{read}");
    let write = panic_text(catch_unwind(AssertUnwindSafe(|| drop(l.write()))));
    assert!(
        write.contains("RwLock::write on the audio thread"),
        "{write}"
    );
}

#[test]
fn try_lock_inside_a_scope_answers_without_panicking() {
    let m = Mutex::new_initialized(1);
    let _block = RealtimeScope::enter();
    {
        let guard = m.try_lock().expect("the lock is free");
        assert_eq!(*guard, 1);
        assert!(m.try_lock().is_none(), "a locked lock is not taken twice");
    }
    assert!(m.try_lock().is_some());
}

#[test]
fn try_read_and_try_write_inside_a_scope_answer_without_panicking() {
    let l = RwLock::new(1);
    let _block = RealtimeScope::enter();
    {
        let a = l.try_read().expect("free");
        let b = l.try_read().expect("readers share");
        assert_eq!((*a, *b), (1, 1));
        assert!(l.try_write().is_none(), "a reader excludes a writer");
    }
    {
        let mut w = l.try_write().expect("free");
        *w = 2;
        assert!(l.try_read().is_none(), "a writer excludes a reader");
    }
    assert_eq!(*l.try_read().expect("free"), 2);
}

#[test]
fn a_poisoned_mutex_answers_its_guard_with_the_last_store() {
    let m = Mutex::new(1);
    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut g = m.lock();
        *g = 2;
        panic!("holder panics");
    }));
    assert!(result.is_err());
    assert_eq!(*m.lock(), 2);
    assert_eq!(*m.try_lock().expect("free"), 2);
    assert_eq!(m.into_inner(), 2);
}

#[test]
fn a_poisoned_mutex_get_mut_answers_the_value() {
    let mut m = Mutex::new(1);
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let mut g = m.lock();
        *g = 5;
        panic!("holder panics");
    }));
    assert_eq!(*m.get_mut(), 5);
}

#[test]
fn a_poisoned_rwlock_answers_its_guards_with_the_last_store() {
    let l = RwLock::new(0);
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let mut g = l.write();
        *g = 7;
        panic!("poison the lock");
    }));
    assert_eq!(*l.read(), 7);
    assert_eq!(*l.try_read().expect("free"), 7);
    *l.write() = 8;
    assert_eq!(*l.try_write().expect("free"), 8);
}

#[test]
fn a_condvar_wait_recovers_a_lock_poisoned_while_waiting() {
    let m = Mutex::new(false);
    let cv = Condvar::new();
    std::thread::scope(|s| {
        let guard = m.lock();
        let panicker = s.spawn(|| {
            let mut g = m.lock();
            *g = true;
            cv.notify_all();
            panic!("holder panics");
        });
        let guard = cv.wait_while(guard, |done| !*done);
        assert!(*guard);
        drop(guard);
        assert!(panicker.join().is_err());
    });
    assert!(*m.lock());
    let (guard, timeout) = cv.wait_timeout(m.lock(), Duration::from_millis(1));
    assert!(*guard && timeout.timed_out());
}

#[test]
fn a_condvar_wait_outside_a_scope_returns_when_the_condition_clears() {
    let m = Mutex::new(false);
    let cv = Condvar::new();
    std::thread::scope(|s| {
        s.spawn(|| {
            *m.lock() = true;
            cv.notify_all();
        });
        let guard = cv.wait_while(m.lock(), |done| !*done);
        assert!(*guard);
    });
}

#[cfg(all(debug_assertions, not(feature = "rtsan")))]
#[test]
fn condvar_wait_inside_a_scope_panics_naming_the_call() {
    let m = Mutex::new(false);
    let cv = Condvar::new();
    let guard = m.lock();
    let _block = RealtimeScope::enter();
    let text = panic_text(catch_unwind(AssertUnwindSafe(|| drop(cv.wait(guard)))));
    assert!(text.contains("Condvar::wait on the audio thread"), "{text}");
}

#[cfg(all(debug_assertions, not(feature = "rtsan")))]
#[test]
fn condvar_wait_timeout_while_inside_a_scope_panics_naming_the_call() {
    let m = Mutex::new(false);
    let cv = Condvar::new();
    let guard = m.lock();
    let _block = RealtimeScope::enter();
    let text = panic_text(catch_unwind(AssertUnwindSafe(|| {
        drop(cv.wait_timeout_while(guard, Duration::ZERO, |ready| !*ready));
    })));
    assert!(
        text.contains("Condvar::wait_timeout_while on the audio thread"),
        "{text}"
    );
}

#[cfg(all(debug_assertions, not(feature = "rtsan")))]
#[test]
fn a_first_try_lock_inside_a_scope_panics_naming_new_initialized() {
    for mutex in [Mutex::new(1), Mutex::default(), Mutex::from(1)] {
        let _block = RealtimeScope::enter();
        // Twice: the refused call has used nothing.
        for _ in 0..2 {
            let text = panic_text(catch_unwind(AssertUnwindSafe(|| drop(mutex.try_lock()))));
            assert!(
                text.contains("Mutex::try_lock on the audio thread"),
                "{text}"
            );
            assert!(text.contains("Mutex::new_initialized"), "{text}");
        }
    }
}

#[test]
fn a_mutex_used_outside_a_scope_is_tried_inside_one() {
    let (locked, tried, written) = (Mutex::new(1), Mutex::new(2), Mutex::new(3));
    drop(locked.lock());
    drop(tried.try_lock());
    assert!(format!("{written:?}").contains('3'));
    let _block = RealtimeScope::enter();
    assert!(locked.try_lock().is_some());
    assert!(tried.try_lock().is_some());
    assert!(written.try_lock().is_some());
}

#[cfg(all(debug_assertions, not(feature = "rtsan")))]
#[test]
fn get_mut_is_no_first_use() {
    let mut mutex = Mutex::new(1);
    *mutex.get_mut() = 2;
    let _block = RealtimeScope::enter();
    assert!(catch_unwind(AssertUnwindSafe(|| drop(mutex.try_lock()))).is_err());
}

#[cfg(all(debug_assertions, not(feature = "rtsan")))]
#[test]
fn a_first_notify_inside_a_scope_panics_naming_the_call() {
    let (one, all) = (Condvar::new(), Condvar::default());
    let _block = RealtimeScope::enter();
    let text = panic_text(catch_unwind(AssertUnwindSafe(|| one.notify_one())));
    assert!(
        text.contains("Condvar::notify_one on the audio thread"),
        "{text}"
    );
    let text = panic_text(catch_unwind(AssertUnwindSafe(|| all.notify_all())));
    assert!(
        text.contains("Condvar::notify_all on the audio thread"),
        "{text}"
    );
}

#[test]
fn a_condvar_used_outside_a_scope_is_notified_inside_one() {
    let (notified, waited) = (Condvar::new(), Condvar::new());
    let mutex = Mutex::new(());
    notified.notify_one();
    drop(waited.wait_timeout(mutex.lock(), Duration::ZERO));
    let _block = RealtimeScope::enter();
    // Waking is a system call, which the sanitizer reports unless it is permitted.
    permit(|| {
        notified.notify_all();
        waited.notify_one();
    });
}

/// The record of a first use is kept in debug builds alone.
#[cfg(not(debug_assertions))]
#[test]
fn a_release_lock_is_the_size_of_std_s() {
    assert_eq!(size_of::<Mutex<u64>>(), size_of::<std::sync::Mutex<u64>>());
    assert_eq!(size_of::<Condvar>(), size_of::<std::sync::Condvar>());
}
