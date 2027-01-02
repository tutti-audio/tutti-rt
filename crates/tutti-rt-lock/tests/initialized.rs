//! A `Mutex` made with `new_initialized` is locked once already: the first `lock` or `try_lock`
//! after it allocates nothing, and the value is kept and the lock free.
//!
//! The two counts can fail only where std's mutex allocates on first use, which of the targets
//! tested is macOS. On Linux and Windows they pass whatever `new_initialized` does.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use tutti_rt_lock::Mutex;

struct CountingAllocator;

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every call forwards to `System` unchanged; the counter is a thread-local `Cell`
// with a const initializer, so counting neither allocates nor takes a lock.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.with(|count| count.set(count.get() + 1));
        // SAFETY: the caller's contract for `alloc` is `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` came from `alloc` above, which is `System`'s.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn allocations() -> usize {
    ALLOCATIONS.with(Cell::get)
}

#[test]
fn the_first_lock_after_new_initialized_allocates_nothing() {
    let mutex = Mutex::new_initialized(7_u32);
    let before = allocations();
    *mutex.lock() += 1;
    drop(mutex.lock());
    assert_eq!(allocations(), before);
}

/// The call an audio callback makes. On a mutex of its own: a `lock` first would hide it.
#[test]
fn the_first_try_lock_after_new_initialized_allocates_nothing() {
    let mutex = Mutex::new_initialized(7_u32);
    let before = allocations();
    let guard = mutex.try_lock();
    assert!(guard.is_some());
    drop(guard);
    assert_eq!(allocations(), before);
}

#[test]
fn new_initialized_keeps_the_value_and_leaves_the_lock_free() {
    let mutex = Mutex::new_initialized(String::from("kept"));
    let guard = mutex
        .try_lock()
        .expect("the lock is free after construction");
    assert_eq!(*guard, "kept");
}
