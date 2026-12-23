//! A guarded panic frees nothing the payload owns on inside a `RealtimeScope`: what the
//! panic allocated and the guard did not free is the payload's box, and only a drop of the
//! payload frees it (the second test).
//!
//! The binary counts allocations and frees made inside a scope with its own global allocator.
//! It installs the hook, so the panic does no I/O of its own to count.

#![cfg(not(loom))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use tutti_rt_metrics::SharedCounter;
use tutti_rt_panic::{Fuse, Fused, PanicCounter, PayloadBin, catch, install_hook};
use tutti_rt_scope::{RealtimeScope, permit};

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
    static FREES: Cell<usize> = const { Cell::new(0) };
    static CLEARING: Cell<bool> = const { Cell::new(false) };
}

// SAFETY: every call forwards to `System` unchanged; the counters are thread-locals with a
// const initializer and no destructor, so counting neither allocates nor takes a lock.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if RealtimeScope::is_inside() {
            let _ = ALLOCATIONS.try_with(|n| n.set(n.get() + 1));
        }
        // SAFETY: the caller's contract for `alloc` is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if RealtimeScope::is_inside() || CLEARING.try_with(Cell::get).unwrap_or(false) {
            let _ = FREES.try_with(|n| n.set(n.get() + 1));
        }
        // SAFETY: `ptr` came from `alloc` above, which is `System`'s.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn counts() -> (usize, usize) {
    (ALLOCATIONS.with(Cell::get), FREES.with(Cell::get))
}

/// Allocations and frees made inside a scope while `call` runs. The sanitizer, when the
/// `rtsan` feature is on, aborts on the panic's own allocations, so it is suspended around
/// the call; the counting allocator is what this test reads.
fn inside_a_scope<R>(call: impl FnOnce() -> R) -> (R, usize, usize) {
    let (allocations_before, frees_before) = counts();
    let value = {
        let _block = RealtimeScope::enter();
        permit(call)
    };
    let (allocations, frees) = counts();
    (
        value,
        allocations - allocations_before,
        frees - frees_before,
    )
}

#[test]
fn a_guarded_panic_in_a_scope_leaves_the_payload_allocated_until_it_is_dropped() {
    install_hook();
    let guard = PanicCounter::new(SharedCounter::<u64>::new());
    let fuse = Fuse::new();

    // A first panic and a first thread-local use may allocate once; measure the second.
    let _ = guard.run(|| -> () { panic!("warm up") });

    let (result, allocations, frees) =
        inside_a_scope(|| guard.run(|| -> () { panic!("literal") }).err());
    let payload = result.expect("the body panics");
    // The panic allocated its payload's box and the unwinder's exception object; the guard's
    // catch freed the exception object. What stays allocated is the payload's box: the guard
    // freed nothing of it.
    assert_eq!(
        allocations - frees,
        1,
        "{allocations} allocations, {frees} frees"
    );

    drop(payload);

    let (result, allocations, frees) = inside_a_scope(|| fuse.run(|| -> () { panic!("literal") }));
    let Fused::Panicked(payload) = result else {
        unreachable!("the body panics");
    };
    assert_eq!(
        allocations - frees,
        1,
        "{allocations} allocations, {frees} frees"
    );
    drop(payload);
}

/// The drop of a `Payload` is the free: inside a scope it is refused in a debug build, and
/// the counting allocator sees the free there only if the drop ran there.
#[test]
fn dropping_the_payload_inside_a_scope_is_the_only_free_of_its_box() {
    install_hook();
    let guard = PanicCounter::new(SharedCounter::<u64>::new());
    let _ = guard.run(|| -> () { panic!("warm up") });
    let payload = guard.run(|| -> () { panic!("literal") }).unwrap_err();

    let ((), _, frees) = inside_a_scope(|| {
        // `Payload`'s `ControlDrop` panics in a debug build; the box is freed first.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(payload)));
    });
    assert!(frees >= 1, "the payload's box is freed by its drop");
}

/// Frees made while the bin is cleared, outside any scope.
fn clear(bin: &PayloadBin) -> usize {
    let (_, before) = counts();
    CLEARING.with(|on| on.set(true));
    bin.clear();
    CLEARING.with(|on| on.set(false));
    counts().1 - before
}

#[test]
fn a_bin_frees_its_payloads_when_it_is_cleared_and_leaks_the_rest() {
    install_hook();
    let bin = PayloadBin::new();
    let _ = catch(|| -> () { panic!("warm up") });
    let panics = PayloadBin::CAPACITY + 2;

    let payloads: Vec<_> = (0..panics)
        .map(|_| catch(|| -> () { panic!("literal") }).unwrap_err())
        .collect();
    let (rest, allocations, frees) = inside_a_scope(|| {
        let mut payloads = payloads.into_iter();
        for payload in payloads.by_ref() {
            bin.put(payload);
        }
        payloads
    });
    assert_eq!((allocations, frees), (0, 0), "the scope allocated or freed");
    drop(rest);

    assert_eq!(clear(&bin), PayloadBin::CAPACITY);
    assert_eq!(clear(&bin), 0, "a payload is freed once");

    // A cleared bin has room again.
    bin.put(catch(|| -> () { panic!("literal") }).unwrap_err());
    assert_eq!(clear(&bin), 1);
}
