//! The hook `install_hook` sets. The hook is process-global, so these tests share one binary
//! that installs it exactly once, through `setup`, after a counting previous hook. That hook
//! counts per thread, and each test runs on a thread of its own, so a test reads only its own
//! calls. The no-hook case is in `tests/no_hook.rs`, a binary that never installs it.

#![cfg(not(loom))]

use std::cell::Cell;
use std::sync::Once;

use tutti_rt_metrics::SharedCounter;
use tutti_rt_panic::{Fuse, Fused, PanicCounter, PanicSite, catch, install_hook};

thread_local! {
    static PREVIOUS_CALLS: Cell<u32> = const { Cell::new(0) };
}

fn previous_calls() -> u32 {
    PREVIOUS_CALLS.with(Cell::get)
}

/// Installs the counting previous hook and then ours, once for the binary.
fn setup() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        std::panic::set_hook(Box::new(|_| PREVIOUS_CALLS.with(|n| n.set(n.get() + 1))));
        install_hook();
    });
}

fn guard() -> PanicCounter<u64> {
    PanicCounter::new(SharedCounter::<u64>::new())
}

/// A guarded panic does not reach the previous hook, and an unguarded one reaches it once.
#[test]
fn a_guarded_panic_skips_the_previous_hook_and_an_unguarded_one_calls_it_once() {
    setup();
    let _ = guard().run(|| -> () { panic!("guarded") }).unwrap_err();
    let fuse = Fuse::new();
    assert!(matches!(
        fuse.run(|| -> () { panic!("fused") }),
        Fused::Panicked(_)
    ));
    assert_eq!(previous_calls(), 0);

    let unguarded = std::panic::catch_unwind(|| panic!("unguarded"));
    assert!(unguarded.is_err());
    assert_eq!(previous_calls(), 1);

    // The guards lowered the depth on their way out: the next unguarded panic is seen too.
    let again = std::panic::catch_unwind(|| panic!("unguarded again"));
    assert!(again.is_err());
    assert_eq!(previous_calls(), 2);
}

/// The site names the panic's file and line and holds the literal message, from every guard.
#[test]
fn the_site_names_the_file_line_and_literal_message() {
    setup();
    let line = line!() + 2;
    let payload = guard()
        .run(|| -> () { panic!("a literal message") })
        .unwrap_err();
    let site = payload.site().expect("the hook is installed");
    assert_eq!(site.file(), file!());
    assert_eq!(site.line(), line);
    assert!(site.column() > 0);
    assert_eq!(site.message(), "a literal message");

    let line = line!() + 1;
    let Fused::Panicked(payload) = Fuse::new().run(|| -> () { panic!("a fused literal") }) else {
        unreachable!("the body panics");
    };
    let site = payload.site().expect("the hook is installed");
    assert_eq!((site.file(), site.line()), (file!(), line));
    assert_eq!(site.message(), "a fused literal");

    let line = line!() + 1;
    let payload = catch(|| -> () { panic!("a caught literal") }).unwrap_err();
    let site = payload.site().expect("the hook is installed");
    assert_eq!((site.file(), site.line()), (file!(), line));
    assert_eq!(site.message(), "a caught literal");
}

/// A site is `Copy` and outlives the payload that carried it.
#[test]
fn a_site_outlives_its_payload() {
    setup();
    let payload = guard().run(|| -> () { panic!("kept") }).unwrap_err();
    let site: PanicSite = payload.site().expect("the hook is installed");
    drop(payload);
    assert_eq!(site.message(), "kept");
}

/// A message longer than the record is cut at a `char` boundary, never inside a character.
#[test]
fn a_long_message_is_cut_at_a_char_boundary() {
    setup();
    // Each 'é' is two bytes, so the byte capacity falls inside one when it is odd.
    let long = "é".repeat(PanicSite::MESSAGE_CAPACITY);
    let payload = guard()
        .run(|| -> () { std::panic::panic_any(long.clone()) })
        .unwrap_err();
    let message = payload
        .site()
        .expect("the hook is installed")
        .message()
        .to_owned();
    assert!(message.len() <= PanicSite::MESSAGE_CAPACITY);
    assert!(long.starts_with(&message));
    assert_eq!(message.len(), PanicSite::MESSAGE_CAPACITY);

    // An odd capacity cut: one ASCII byte first shifts every 'é' by one.
    let shifted = format!("a{long}");
    let payload = guard()
        .run(|| -> () { std::panic::panic_any(shifted.clone()) })
        .unwrap_err();
    let message = payload
        .site()
        .expect("the hook is installed")
        .message()
        .to_owned();
    assert_eq!(message.len(), PanicSite::MESSAGE_CAPACITY - 1);
    assert!(shifted.starts_with(&message));
}

/// A payload that is not text gives a site with an empty message.
#[test]
fn a_payload_that_is_not_text_has_an_empty_message() {
    setup();
    let payload = guard()
        .run(|| -> () { std::panic::panic_any(7_u32) })
        .unwrap_err();
    let site = payload.site().expect("the hook is installed");
    assert_eq!(site.message(), "");
    assert_eq!(site.file(), file!());
}

/// Nested guards keep the thread marked until the outermost ends: a panic in the outer body
/// after an inner guard returned is still recorded, and none reaches the previous hook.
#[test]
fn nested_guards_keep_the_thread_marked_until_the_outermost_ends() {
    setup();
    let outer = guard();
    let inner = guard();
    let payload = outer
        .run(|| {
            let inner_payload = inner.run(|| -> () { panic!("inner") }).unwrap_err();
            assert_eq!(inner_payload.site().expect("recorded").message(), "inner");
            // The inner guard ended; the outer one still runs this body.
            let after = std::panic::catch_unwind(|| panic!("between"));
            assert!(after.is_err());
            panic!("outer");
        })
        .unwrap_err();
    let site = payload.site().expect("the hook is installed");
    assert_eq!(site.message(), "outer");
    // Every panic above ran inside the outer guard.
    assert_eq!(previous_calls(), 0);

    let after = std::panic::catch_unwind(|| panic!("outside"));
    assert!(after.is_err());
    assert_eq!(previous_calls(), 1);
}

/// A guard whose body returns records nothing for the next one: a panic caught later has its
/// own site.
#[test]
fn each_caught_panic_has_its_own_site() {
    setup();
    let guard = guard();
    let first = guard.run(|| -> () { panic!("first") }).unwrap_err();
    let second = guard.run(|| -> () { panic!("second") }).unwrap_err();
    assert_eq!(first.site().expect("recorded").message(), "first");
    assert_eq!(second.site().expect("recorded").message(), "second");
}
