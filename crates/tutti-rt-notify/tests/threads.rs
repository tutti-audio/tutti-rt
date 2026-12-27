//! Many threads taking turns at one `Tick` leave a notification as fast, and the set as small, as
//! one thread does.

#![cfg(not(loom))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::task::{Context, Poll, Waker};
use std::thread;
use std::time::{Duration, Instant};

use tutti_rt_notify::{Notifier, Notifiers, Tick};

/// The bytes that are allocated and not freed.
static BYTES: AtomicIsize = AtomicIsize::new(0);

struct Counting;

// SAFETY: every call goes to `System` as it came.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        BYTES.fetch_add(layout.size() as isize, Ordering::SeqCst);
        // SAFETY: the caller's.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        BYTES.fetch_sub(layout.size() as isize, Ordering::SeqCst);
        // SAFETY: the caller's.
        unsafe { System.dealloc(pointer, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The shortest of many runs of a thousand notifications that unpark.
fn time_to_notify(notifier: &Notifier) -> Duration {
    (0..200)
        .map(|_| {
            let start = Instant::now();
            for _ in 0..1_000 {
                notifier.notify();
            }
            start.elapsed()
        })
        .min()
        .expect("there are runs")
}

/// Each on a thread of its own, one after another.
fn take_turns(mut tick: Tick, threads: usize) -> Tick {
    for _ in 0..threads {
        tick = thread::spawn(move || {
            assert!(tick.run_once(Duration::ZERO));
            tick
        })
        .join()
        .expect("the pass");
    }
    tick
}

#[test]
fn many_threads_leave_a_notification_as_fast_and_the_set_as_small() {
    let (notifiers, tick) = Notifiers::new();
    let tick = tick.expect("this target can start a thread");
    let (notifier, mut listener) = notifiers.notifier();
    // A future that waits, so that each notification unparks the thread of the latest pass.
    let mut context = Context::from_waker(Waker::noop());
    assert_eq!(pin!(listener.notified()).poll(&mut context), Poll::Pending);

    let tick = take_turns(tick, 4);
    let few = time_to_notify(&notifier);
    // The pass took the waker, so wait again.
    assert_eq!(
        pin!(listener.notified()).poll(&mut context),
        Poll::Ready(())
    );
    assert_eq!(pin!(listener.notified()).poll(&mut context), Poll::Pending);
    let bytes = BYTES.load(Ordering::SeqCst);

    let _tick = take_turns(tick, 5_000);
    let grown = BYTES.load(Ordering::SeqCst) - bytes;
    let many = time_to_notify(&notifier);

    // A handle that is kept for each thread is some hundred kilobytes, and walking to the last
    // of them some hundred times as slow.
    assert!(grown < 20_000, "{grown} bytes more");
    assert!(many < few * 10, "{many:?}, {few:?} before");
}
