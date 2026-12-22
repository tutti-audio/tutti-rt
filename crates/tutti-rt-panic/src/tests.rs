use super::*;
use std::panic::AssertUnwindSafe;
use tutti_rt_metrics::Count;
use tutti_rt_metrics::SharedCounter;

/// A count of calls, as an owner would name one.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Calls(u64);

impl Calls {
    fn new(count: u64) -> Self {
        Self(count)
    }
}

impl Count for Calls {
    type Words = [u64; 1];
    fn to_words(self) -> [u64; 1] {
        [self.0]
    }
    fn from_words([count]: [u64; 1]) -> Self {
        Self(count)
    }
}

/// **`catch` contains the panic of one call and keeps nothing**: the next call runs.
#[test]
fn catch_returns_the_value_or_the_payload_and_runs_again() {
    assert_eq!(catch(|| 7).ok(), Some(7));
    let payload = catch(|| -> i32 { panic!("a thread's body") }).unwrap_err();
    assert_eq!(payload.message(), "a thread's body");
    assert_eq!(catch(|| 8).ok(), Some(8));
}

/// **Only a body that ran to its end is ran**: not one that panicked, first or beside
/// another, nor one that was skipped.
#[test]
fn only_a_body_that_returned_is_ran() {
    let payload = || catch(|| panic!("a body")).unwrap_err();
    assert!(Fused::Ran(()).is_ran());
    assert!(!Fused::<()>::Panicked(payload()).is_ran());
    assert!(!Fused::<()>::AlsoPanicked(payload()).is_ran());
    assert!(!Fused::<()>::Skipped.is_ran());
}

/// **A contained panic returns its payload and counts one call**: the panic
/// does not unwind out of `run`, and the message reads back.
#[test]
fn a_panicking_body_returns_its_payload_and_counts_one() {
    let panics = SharedCounter::<Calls>::new();
    let guard = PanicCounter::new(panics.clone());
    let payload = guard
        .run(|| -> i32 { panic!("a callback body") })
        .unwrap_err();
    assert_eq!(payload.message(), "a callback body");
    assert_eq!(panics.get(), Calls::new(1));
}

/// **A returning body keeps its value and counts nothing**, and a guard runs
/// again after a contained panic.
#[test]
fn a_returning_body_keeps_its_value_and_counts_nothing() {
    let panics = SharedCounter::<Calls>::new();
    let guard = PanicCounter::new(panics.clone());
    assert_eq!(guard.run(|| 41 + 1).ok(), Some(42));
    assert_eq!(panics.get(), Calls::new(0));
    drop(guard.run(|| panic!("once")).unwrap_err());
    assert_eq!(guard.run(|| 7).ok(), Some(7));
    assert_eq!(panics.get(), Calls::new(1));
}

/// **A shared counter counts each panic once**, whether the caller drops the payload or
/// keeps it.
#[test]
fn the_shared_counter_counts_once_per_panic() {
    let panics = SharedCounter::<Calls>::new();
    let guard = PanicCounter::new(panics.clone());
    let kept = guard.run(|| panic!("first")).unwrap_err();
    assert_eq!(panics.get(), Calls::new(1));
    drop(guard.run(|| panic!("second")).unwrap_err());
    assert_eq!(panics.get(), Calls::new(2));
    assert_eq!(kept.message(), "first");
}

/// **A fuse runs its body until one panics**: a returning body answers
/// `Ran` and leaves the fuse whole.
#[test]
fn a_returning_body_answers_ran_and_leaves_the_fuse_whole() {
    let fuse = Fuse::new();
    assert!(matches!(fuse.run(|| 7), Fused::Ran(7)));
    assert!(matches!(fuse.run(|| 8), Fused::Ran(8)));
    assert!(!fuse.is_blown());
}

/// **The first panic answers `Panicked` with its payload, and no later call runs
/// its body**: every call after it answers `Skipped`.
#[test]
fn the_first_panic_blows_the_fuse_and_later_bodies_do_not_run() {
    let fuse = Fuse::new();
    let Fused::Panicked(payload) = fuse.run(|| -> u32 { panic!("a bug in the callback") }) else {
        panic!("the first panic answers Panicked");
    };
    assert_eq!(payload.message(), "a bug in the callback");
    assert!(
        fuse.is_blown(),
        "the call that answered Panicked has blown it"
    );

    let mut ran = false;
    assert!(matches!(fuse.run(|| ran = true), Fused::Skipped));
    assert!(matches!(
        fuse.run(|| -> u32 { panic!("never runs") }),
        Fused::Skipped
    ));
    assert!(!ran, "a blown fuse runs no body");
}

/// **One `Panicked` per fuse**: of bodies that panic side by side on several
/// threads, exactly one call answers `Panicked` and the rest `AlsoPanicked`, each with
/// its payload.
#[test]
fn bodies_that_panic_side_by_side_blow_the_fuse_once() {
    use std::sync::{Arc, Barrier};
    for _ in 0..if cfg!(miri) { 4 } else { 50 } {
        let fuse = Arc::new(Fuse::new());
        let start = Arc::new(Barrier::new(4));
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let (fuse, start) = (Arc::clone(&fuse), Arc::clone(&start));
                std::thread::spawn(move || {
                    fuse.run(|| -> u32 {
                        start.wait();
                        panic!("side by side")
                    })
                })
            })
            .collect();
        let answers: Vec<Fused<u32>> = threads.into_iter().map(|t| t.join().unwrap()).collect();
        let blew = answers
            .iter()
            .filter(|a| matches!(a, Fused::Panicked(_)))
            .count();
        let also = answers
            .iter()
            .filter(|a| matches!(a, Fused::AlsoPanicked(p) if p.message() == "side by side"))
            .count();
        assert_eq!((blew, also), (1, 3), "{answers:?}");
    }
}

/// **A payload whose drop panics does not unwind**: dropping the `Payload` runs
/// the payload's drop to the end, each panic it raises included.
#[test]
fn a_payload_whose_drop_panics_is_dropped_without_unwinding() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static DROPS: AtomicUsize = AtomicUsize::new(0);
    static AFTERMATH: AtomicUsize = AtomicUsize::new(0);
    /// The payload of the panic the bomb's drop raises.
    struct Aftermath;
    impl Drop for Aftermath {
        fn drop(&mut self) {
            if AFTERMATH.fetch_add(1, Ordering::Relaxed) == 0 {
                panic!("the aftermath's drop");
            }
        }
    }
    struct Bomb;
    impl Drop for Bomb {
        fn drop(&mut self) {
            DROPS.fetch_add(1, Ordering::Relaxed);
            std::panic::panic_any(Aftermath);
        }
    }
    let guard = PanicCounter::new(SharedCounter::<Calls>::new());
    let payload = guard
        .run(|| -> i32 { std::panic::panic_any(Bomb) })
        .unwrap_err();
    assert_eq!(payload.message(), "(not a string)");
    assert_eq!(
        DROPS.load(Ordering::Relaxed),
        0,
        "the guard did not free it"
    );
    // The bomb's drop panics, and that panic's payload is dropped too.
    let dropped = std::panic::catch_unwind(AssertUnwindSafe(|| drop(payload)));
    assert!(dropped.is_ok(), "nothing unwinds out of Payload's drop");
    assert_eq!(DROPS.load(Ordering::Relaxed), 1);
    assert_eq!(
        AFTERMATH.load(Ordering::Relaxed),
        1,
        "the panic the drop raised is freed too"
    );

    let fuse = Fuse::new();
    let Fused::Panicked(payload) = fuse.run(|| -> u32 { std::panic::panic_any(Bomb) }) else {
        panic!("the body panics");
    };
    drop(payload);
    assert_eq!(DROPS.load(Ordering::Relaxed), 2);
}

/// **The guards free nothing**: a payload that records its drop is still alive
/// when `run` returns, and is freed when the caller drops the `Payload`.
#[test]
fn the_guards_leave_the_free_to_the_caller() {
    use std::sync::Arc;
    let marker = Arc::new(());
    let guard = PanicCounter::new(SharedCounter::<Calls>::new());
    let sent = Arc::clone(&marker);
    let payload = guard
        .run(move || -> i32 { std::panic::panic_any(sent) })
        .unwrap_err();
    assert_eq!(Arc::strong_count(&marker), 2, "the payload still holds it");
    drop(payload);
    assert_eq!(Arc::strong_count(&marker), 1);
}

/// **Dropping a payload inside an audio block is caught in a debug build**, and
/// the payload is freed before the check fires.
///
/// Not built with the `rtsan` feature: there the sanitizer aborts on the free
/// inside the block itself, which is the stronger form of the same check.
#[test]
#[cfg(all(debug_assertions, not(feature = "rtsan")))]
fn dropping_a_payload_inside_a_block_panics_in_a_debug_build() {
    use std::sync::Arc;
    let marker = Arc::new(());
    let sent = Arc::clone(&marker);
    let payload = PanicCounter::new(SharedCounter::<Calls>::new())
        .run(move || -> i32 { std::panic::panic_any(sent) })
        .unwrap_err();
    let dropped = {
        let _block = tutti_rt_scope::RealtimeScope::enter();
        std::panic::catch_unwind(AssertUnwindSafe(move || drop(payload)))
    };
    assert!(dropped.is_err(), "a drop inside a block panics");
    assert_eq!(
        Arc::strong_count(&marker),
        1,
        "the payload was freed anyway"
    );
}

/// **A message is the payload text or names a non-string.**
#[test]
fn a_message_is_the_payload_text_or_names_a_non_string() {
    let guard = PanicCounter::new(SharedCounter::<Calls>::new());
    let literal = guard.run(|| -> () { panic!("static text") }).unwrap_err();
    let owned = guard
        .run(|| -> () { panic!("{} text", "owned") })
        .unwrap_err();
    let other = guard
        .run(|| -> () { std::panic::panic_any(7_u32) })
        .unwrap_err();
    assert_eq!(literal.message(), "static text");
    assert_eq!(owned.message(), "owned text");
    assert_eq!(other.message(), "(not a string)");
}
