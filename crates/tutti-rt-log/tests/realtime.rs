//! The audio side allocates and frees nothing: setting a thread's level, logging through the macros
//! and `log`, flushing, sending one record, refusing one, and reading the shared level. The binary installs an
//! allocator that counts the allocations and frees a thread makes while its own window is open, so
//! tests that run at once on other threads do not count.

#![cfg(not(loom))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::mpsc::TrySendError;
use tutti_rt_log::{
    BATCH_CAPACITY, Level, LevelFilter, Lost, MaxLevel, Record, TEXT_CAPACITY, TrySendTextError,
    channel,
};
use tutti_rt_scope::RealtimeScope;

thread_local! {
    /// Whether this thread's window is open. Const-initialised: reading it allocates nothing.
    static WINDOW: Cell<bool> = const { Cell::new(false) };
    /// The allocations and frees this thread made while its window was open.
    static COUNTED: Cell<usize> = const { Cell::new(0) };
}

fn record() {
    // `try_with`: a thread that is tearing down has no cells, and allocates outside any window.
    if WINDOW.try_with(Cell::get).unwrap_or(false) {
        let _ = COUNTED.try_with(|counted| counted.set(counted.get() + 1));
    }
}

struct Counting;

// SAFETY: every method forwards to `System` unchanged; the counting touches only statics and a
// const-initialised thread local, which allocate nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record();
        // SAFETY: the caller's obligations for `alloc` are `System`'s.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record();
        // SAFETY: the caller's obligations for `dealloc` are `System`'s.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record();
        // SAFETY: the caller's obligations for `alloc_zeroed` are `System`'s.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record();
        // SAFETY: the caller's obligations for `realloc` are `System`'s.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

/// The allocations and frees `work` makes on this thread.
fn counted(work: impl FnOnce()) -> usize {
    COUNTED.with(|counted| counted.set(0));
    WINDOW.with(|window| window.set(true));
    work();
    WINDOW.with(|window| window.set(false));
    COUNTED.with(Cell::get)
}

/// Runs on a thread of its own, so its first use of the thread's records is inside the window: a
/// thread local that registered a destructor or was lazily boxed would allocate there.
#[test]
fn the_audio_side_allocates_and_frees_nothing() {
    let max_level = MaxLevel::new(LevelFilter::TRACE);
    let (sender, receiver) = channel(2);
    let made = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                counted(|| {
                    tutti_rt_log::set_max_level(max_level.get());
                    // Four distinct records fill the thread's capacity; the fifth value of the loop,
                    // the call on another line and the record with text are three more, lost.
                    for channel in 0..=BATCH_CAPACITY as u32 {
                        tutti_rt_log::warn!(channel = channel, "not finite");
                    }
                    tutti_rt_log::warn!(channel = 0u32, "not finite");
                    tutti_rt_log::log(
                        Record::new(Level::ERROR, "tests::realtime", "copied").with_text("text"),
                    );
                    // The ring holds two of the four: two are refused at the flush, one more after.
                    sender.flush(1, 0);
                    let refused =
                        sender.try_send(Record::new(Level::ERROR, "tests::realtime", "full"));
                    assert!(refused.is_err());
                    assert!(tutti_rt_log::enabled(Level::WARN));
                })
            })
            .join()
            .unwrap()
    });
    assert_eq!(made, 0, "the audio side allocated or freed");
    assert_eq!(receiver.lost().ring_full, 3);
    assert_eq!(receiver.lost().batch_full, 3);
}

/// A foreign callback's sends, from a thread that never used the crate: a text that fits, one the
/// full ring refuses, one too long and one after the receiver is gone, in a realtime scope.
#[test]
fn sending_text_allocates_and_frees_nothing() {
    let (sender, receiver) = channel::<u8, 1024>(1);
    let longest = "x".repeat(1024);
    let too_long = "x".repeat(1025);
    let record = Record::<u8, 1024>::new_sized(3, "tests::realtime", "foreign");
    #[expect(
        clippy::result_large_err,
        reason = "the closure returns the send's own error"
    )]
    let send = |text: &str| {
        let _scope = RealtimeScope::enter();
        sender.try_send_text(record, text)
    };
    let made = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                counted(|| {
                    assert!(send(&longest).is_ok());
                    assert!(matches!(
                        send("full"),
                        Err(TrySendTextError::Send(TrySendError::Full(_)))
                    ));
                    assert!(matches!(send(&too_long), Err(TrySendTextError::TooLong(_))));
                })
            })
            .join()
            .unwrap()
    });
    assert_eq!(made, 0, "a send allocated or freed");
    assert_eq!(
        receiver.lost(),
        Lost {
            ring_full: 1,
            too_long: 1,
            ..Lost::default()
        }
    );
    drop(receiver);
    assert_eq!(
        counted(|| assert!(send("gone").is_err())),
        0,
        "a send to no receiver allocated or freed"
    );
}

/// The counter sees an allocation made in the window: a passing test above is not a blind one.
#[test]
fn the_window_counts_an_allocation() {
    let made = counted(|| drop(std::hint::black_box(Box::new(1u8))));
    assert_eq!(made, 2);
}

/// A sender or a `MaxLevel` dropped inside a realtime scope panics in a debug build: the drop may free.
#[cfg(debug_assertions)]
#[test]
fn dropping_a_sender_or_a_max_level_inside_a_realtime_scope_panics() {
    use std::panic::{AssertUnwindSafe, catch_unwind};

    fn dropped_inside_a_scope_panics<T>(value: T) -> bool {
        catch_unwind(AssertUnwindSafe(|| {
            let _scope = RealtimeScope::enter();
            drop(value);
        }))
        .is_err()
    }

    let (sender, _receiver) = channel::<Level, TEXT_CAPACITY>(1);
    // `sender` stays, so the dropped clone frees nothing and only the check runs.
    assert!(dropped_inside_a_scope_panics(sender.clone()));
    let max_level = MaxLevel::new(LevelFilter::OFF);
    assert!(dropped_inside_a_scope_panics(max_level.clone()));
}
