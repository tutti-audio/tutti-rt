//! `current_thread_id` and `MainThreadId::is_current` allocate nothing, not even
//! on a thread's first call. Its own binary: it replaces the allocator.
#![cfg(any(unix, windows))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use tutti_rt_main_thread::{MainThreadMarker, current_thread_id};

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

/// The system allocator, counting each thread's allocations.
struct Counting;

// SAFETY: every call is passed to `System` unchanged; counting touches only a
// const-initialised thread local with no destructor, which does not allocate.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|n| n.set(n.get() + 1));
        // SAFETY: the caller's contract, passed on.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract, passed on.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// **A new thread's first questions about its identity allocate nothing.**
#[test]
fn naming_a_thread_does_not_allocate() {
    // SAFETY: no main-thread-only code runs; the token only names this thread.
    let id = unsafe { MainThreadMarker::new_unchecked() }.thread();
    std::thread::spawn(move || {
        let before = ALLOCATIONS.with(Cell::get);
        std::hint::black_box((current_thread_id(), id.is_current()));
        assert_eq!(ALLOCATIONS.with(Cell::get), before);
    })
    .join()
    .unwrap();
}
