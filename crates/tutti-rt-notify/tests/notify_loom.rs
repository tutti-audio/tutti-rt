//! A `loom` model of [`Notifiers`]: the shipped notify, tick step and wait poll,
//! whose atomics, fences, mutexes and park are loom's under the flag (see
//! `src/sync.rs`).
//!
//! ```text
//! cargo test -p tutti-rt-notify --release --test notify_loom   # with the loom cfg flag set
//! ```
//!
//! The tick task's body is `Ticker::tick_once` in a loop, run here as a
//! loom thread. The waiting side polls a `Listener` future and parks between
//! polls; its `Waker` unparks it. Loom reports a lost wake as a deadlock (the
//! waiter parked with the flag set and its waker never woken):
//!
//! - `a_notification_is_never_a_lost_wake`: one notification on the audio side, the tick and
//!   one wait poll in every interleaving;
//! - `two_notifications_resolve_once_and_the_tick_parks`: two notifications before the wait
//!   resolves it once (a further poll is `Pending`), and the tick parks (the
//!   model ends only if it does);
//! - `a_notification_after_a_resolve_is_never_a_lost_wake`: the wait resolves, polls
//!   again and parks, and a second notification, made once the first resolved, wakes it;
//! - `a_raised_notifier_with_no_waiter_lets_the_tick_park`: nobody waits, the tick
//!   parks rather than spins, and a later wait resolves at once;
//! - `a_waiter_racing_the_shutdown_is_woken_or_released`: a notification, then the
//!   shut and its last pass on the tick, race one wait poll. The poll is
//!   `Ready`, or `Pending` and woken, and no waker stays stored in the notifier;
//! - `a_notification_is_not_lost_while_the_tick_moves_to_another_thread`: one thread has
//!   ticked and hands the tick on while the notification is made;
//! - `a_shut_is_not_lost_while_the_tick_moves_to_another_thread`: the same, with the shut and its
//!   last pass racing the hand-over;
//! - `a_notification_is_not_lost_when_its_thread_is_being_replaced`: three threads take turns, so
//!   that the place a notification reads is written again.

#![cfg(loom)]

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};

use loom::thread;
use tutti_rt_notify::{Listener, Notifiers};

// The waiter is a spawned thread: loom's park on the model's main thread trips
// an assertion of its own (`Notify::wait`).

/// Unparks the thread that polls.
struct Unpark(thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn poll_once(listener: &mut Listener, waker: &Waker) -> Poll<()> {
    pin!(listener.notified()).poll(&mut Context::from_waker(waker))
}

/// Polls until ready, parking between polls, then returns the listener.
fn wait(mut listener: Listener) -> Listener {
    let waker = Waker::from(Arc::new(Unpark(thread::current())));
    while poll_once(&mut listener, &waker).is_pending() {
        thread::park();
    }
    listener
}

#[test]
fn a_notification_is_never_a_lost_wake() {
    loom::model(|| {
        let (notifiers, mut ticker) = Notifiers::stepped();
        let (notifier, listener) = notifiers.notifier();
        let tick = thread::spawn(move || while ticker.tick_once() {});
        let waiter = thread::spawn(move || wait(listener));
        notifier.notify();
        drop(waiter.join().unwrap());
        notifiers.shut();
        tick.join().unwrap();
        drop(notifier);
    });
}

#[test]
fn two_notifications_resolve_once_and_the_tick_parks() {
    loom::model(|| {
        let (notifiers, mut ticker) = Notifiers::stepped();
        let (notifier, listener) = notifiers.notifier();
        let tick = thread::spawn(move || while ticker.tick_once() {});
        notifier.notify();
        notifier.notify();
        let waiter = thread::spawn(move || {
            let mut listener = wait(listener);
            // The one resolve took both notifications.
            let waker = Waker::from(Arc::new(Unpark(thread::current())));
            assert!(poll_once(&mut listener, &waker).is_pending());
        });
        waiter.join().unwrap();
        // `shut` ends the tick task only if it parked rather than spun.
        notifiers.shut();
        tick.join().unwrap();
        drop(notifier);
    });
}

#[test]
fn a_raised_notifier_with_no_waiter_lets_the_tick_park() {
    loom::model(|| {
        let (notifiers, mut ticker) = Notifiers::stepped();
        let (notifier, listener) = notifiers.notifier();
        let tick = thread::spawn(move || while ticker.tick_once() {});
        notifier.notify();
        notifiers.shut();
        tick.join().unwrap();
        // A later wait resolves at once: the tick left the flag.
        let waiter = thread::spawn(move || wait(listener));
        drop(waiter.join().unwrap());
        drop(notifier);
    });
}

#[test]
fn a_notification_after_a_resolve_is_never_a_lost_wake() {
    loom::model(|| {
        let (notifiers, mut ticker) = Notifiers::stepped();
        let (notifier, listener) = notifiers.notifier();
        let tick = thread::spawn(move || while ticker.tick_once() {});
        let resolved = Arc::new(AtomicBool::new(false));
        let waiter = {
            let resolved = Arc::clone(&resolved);
            thread::spawn(move || {
                let listener = wait(listener);
                resolved.store(true, Ordering::SeqCst);
                // The second wait polls again, storing its waker anew.
                wait(listener)
            })
        };
        notifier.notify();
        // The second notification follows the first resolve.
        while !resolved.load(Ordering::SeqCst) {
            thread::yield_now();
        }
        notifier.notify();
        drop(waiter.join().unwrap());
        notifiers.shut();
        tick.join().unwrap();
        drop(notifier);
    });
}

/// Records its wake.
#[derive(Default)]
struct Probe(AtomicBool);

impl Wake for Probe {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[test]
fn a_waiter_racing_the_shutdown_is_woken_or_released() {
    loom::model(|| {
        let (notifiers, mut ticker) = Notifiers::stepped();
        let (notifier, listener) = notifiers.notifier();
        let tick = thread::spawn(move || while ticker.tick_once() {});
        let probe = Arc::new(Probe::default());
        let waiter = {
            let probe = Arc::clone(&probe);
            thread::spawn(move || {
                let mut listener = listener;
                let waker = Waker::from(probe);
                let ready = poll_once(&mut listener, &waker).is_ready();
                (listener, ready)
            })
        };
        // The notification lands before the shut, whatever the poll does.
        notifier.notify();
        notifiers.shut();
        tick.join().unwrap();
        let (listener, ready) = waiter.join().unwrap();
        assert!(
            ready || probe.0.load(Ordering::SeqCst),
            "a poll that waited is woken by the notification before the shut"
        );
        assert_eq!(
            Arc::strong_count(&probe),
            1,
            "no waker stays stored in the notifier after the shut"
        );
        drop(listener);
        drop(notifier);
    });
}

#[test]
fn a_notification_is_not_lost_while_the_tick_moves_to_another_thread() {
    loom::model(|| {
        let (notifiers, mut ticker) = Notifiers::stepped();
        let (notifier, listener) = notifiers.notifier();
        let waiter = thread::spawn(move || wait(listener));
        let first = thread::spawn(move || {
            ticker.record();
            thread::spawn(move || while ticker.tick_once() {})
        });
        notifier.notify();
        drop(waiter.join().unwrap());
        notifiers.shut();
        first.join().unwrap().join().unwrap();
        drop(notifier);
    });
}

#[test]
fn a_shut_is_not_lost_while_the_tick_moves_to_another_thread() {
    loom::model(|| {
        let (notifiers, mut ticker) = Notifiers::stepped();
        let (notifier, listener) = notifiers.notifier();
        let probe = Arc::new(Probe::default());
        let waker = Waker::from(Arc::clone(&probe));
        ticker.record();
        let second = thread::spawn(move || while ticker.tick_once() {});
        let waiter = thread::spawn(move || {
            let mut listener = listener;
            let ready = poll_once(&mut listener, &waker).is_ready();
            (listener, ready)
        });
        notifier.notify();
        notifiers.shut();
        second.join().unwrap();
        let (listener, ready) = waiter.join().unwrap();
        assert!(ready || probe.0.load(Ordering::SeqCst));
        assert_eq!(Arc::strong_count(&probe), 1);
        drop(listener);
        drop(notifier);
    });
}

#[test]
fn a_notification_is_not_lost_when_its_thread_is_being_replaced() {
    loom::model(|| {
        let (notifiers, mut ticker) = Notifiers::stepped();
        let (notifier, listener) = notifiers.notifier();
        ticker.record();
        let waiter = thread::spawn(move || wait(listener));
        let second = thread::spawn(move || {
            ticker.record();
            // Writes the place the first one is in.
            thread::spawn(move || while ticker.tick_once() {})
        });
        notifier.notify();
        drop(waiter.join().unwrap());
        notifiers.shut();
        second.join().unwrap().join().unwrap();
        drop(notifier);
    });
}
