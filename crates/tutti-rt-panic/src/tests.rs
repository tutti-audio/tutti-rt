use super::*;
use tutti_rt_atomic_cell::Count;
use tutti_rt_gauge::Tally;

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

/// **A contained panic answers the fallback and counts one call**: the
/// panic does not unwind out of `run`.
#[test]
fn a_panicking_body_answers_the_fallback_and_counts_one() {
    let panics = Tally::<Calls>::new();
    let guard = PanicTally::new(panics.clone());
    let answered: i32 = guard.run(-1, || panic!("a callback body"));
    assert_eq!(answered, -1);
    assert_eq!(panics.get(), Calls::new(1));
}

/// **A returning body keeps its value and counts nothing**, and a guard runs
/// again after a contained panic.
#[test]
fn a_returning_body_keeps_its_value_and_counts_nothing() {
    let panics = Tally::<Calls>::new();
    let guard = PanicTally::new(panics.clone());
    assert_eq!(guard.run(0_i32, || 41 + 1), 42);
    assert_eq!(panics.get(), Calls::new(0));
    let _: () = guard.run((), || panic!("once"));
    assert_eq!(guard.run(0_i32, || 7), 7);
    assert_eq!(panics.get(), Calls::new(1));
}

/// **A fuse runs its body until one panics**: a returning body answers
/// `Ran` and leaves the fuse whole.
#[test]
fn a_returning_body_answers_ran_and_leaves_the_fuse_whole() {
    let fuse = Fuse::new();
    assert_eq!(fuse.run(|| 7), Fused::Ran(7));
    assert_eq!(fuse.run(|| 8), Fused::Ran(8));
    assert!(!fuse.is_blown());
}

/// **The first panic answers `Panicked`, and no later call runs its body**:
/// every call after it answers `Skipped`.
#[test]
fn the_first_panic_blows_the_fuse_and_later_bodies_do_not_run() {
    let fuse = Fuse::new();
    assert_eq!(
        fuse.run(|| -> u32 { panic!("a bug in the callback") }),
        Fused::Panicked
    );
    assert!(
        fuse.is_blown(),
        "the call that answered Panicked has blown it"
    );

    let mut ran = false;
    assert_eq!(fuse.run(|| ran = true), Fused::Skipped);
    assert_eq!(fuse.run(|| -> u32 { panic!("never runs") }), Fused::Skipped);
    assert!(!ran, "a blown fuse runs no body");
}

/// **One `Panicked` per fuse**: of bodies that panic side by side on several
/// threads, exactly one call answers `Panicked` and the rest `Skipped`.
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
        let blew = answers.iter().filter(|a| **a == Fused::Panicked).count();
        assert_eq!(blew, 1, "{answers:?}");
    }
}

/// **A payload whose drop panics does not unwind out of the guard**: the
/// guard answers the fallback and counts the one panic of the body.
#[test]
fn a_payload_whose_drop_panics_stays_inside_the_guard() {
    struct Bomb;
    impl Drop for Bomb {
        fn drop(&mut self) {
            panic!("the payload's drop");
        }
    }
    let panics = Tally::<Calls>::new();
    let guard = PanicTally::new(panics.clone());
    let answered: i32 = guard.run(-1, || std::panic::panic_any(Bomb));
    assert_eq!(answered, -1);
    assert_eq!(panics.get(), Calls::new(1));

    let fuse = Fuse::new();
    assert_eq!(
        fuse.run(|| -> u32 { std::panic::panic_any(Bomb) }),
        Fused::Panicked
    );
}

#[test]
fn a_panic_message_is_the_payload_text_or_names_a_non_string() {
    let literal: Box<dyn std::any::Any + Send> = Box::new("static text");
    let owned: Box<dyn std::any::Any + Send> = Box::new(String::from("owned text"));
    let other: Box<dyn std::any::Any + Send> = Box::new(7_u32);
    assert_eq!(panic_message(literal.as_ref()), "static text");
    assert_eq!(panic_message(owned.as_ref()), "owned text");
    assert_eq!(panic_message(other.as_ref()), "(not a string)");
}
