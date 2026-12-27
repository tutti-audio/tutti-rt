use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use super::*;

/// A guard against a hang, never a speed claim.
const HANG: Duration = Duration::from_secs(60);

/// A waker that sends on a channel.
struct Notify(mpsc::Sender<()>);

impl Wake for Notify {
    fn wake(self: std::sync::Arc<Self>) {
        let _ = self.0.send(());
    }
}

/// A waker that counts its wakes.
#[derive(Default)]
struct Count(AtomicUsize);

impl Wake for Count {
    fn wake(self: std::sync::Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// A set with its tick running on a thread of this test.
fn start() -> (Notifiers, std::thread::JoinHandle<()>) {
    let (notifiers, tick) = Notifiers::new();
    (
        notifiers,
        std::thread::spawn(move || tick.expect("a native target has a tick").run()),
    )
}

/// A set nobody ticks, for the tests that run a pass by hand.
/// Drops the set, which ends the tick, and joins the thread running it.
fn end(notifiers: Notifiers, tick: std::thread::JoinHandle<()>) {
    drop(notifiers);
    tick.join().expect("the tick ran to its end");
}

fn untick() -> Notifiers {
    let shared = Notifiers::shared();
    Notifiers { shared }
}

fn poll_once(listener: &mut Listener, waker: &Waker) -> Poll<()> {
    pin!(listener.notified()).poll(&mut Context::from_waker(waker))
}

/// Polls the future on this thread, parking between polls: a minimal executor
/// whose waker sends on a channel.
fn block_on(listener: &mut Listener) {
    let (tx, rx) = mpsc::channel();
    let waker = Waker::from(std::sync::Arc::new(Notify(tx)));
    while poll_once(listener, &waker).is_pending() {
        rx.recv_timeout(HANG)
            .expect("the notifier's waker was woken");
    }
}

#[test]
fn a_notification_from_another_thread_wakes_a_waiting_future() {
    let (notifiers, tick) = start();
    let (notifier, mut listener) = notifiers.notifier();
    let notifying = std::thread::spawn(move || {
        notifier.notify();
        notifier
    });
    block_on(&mut listener);
    drop(notifying.join().unwrap());
    end(notifiers, tick);
}

/// A notification that lands while the tick has not yet recorded its thread, or has
/// recorded it and not yet parked, is not lost: the tick's first check sees the
/// notification, and std's park token covers the rest.
#[test]
fn a_notification_before_the_tick_runs_wakes_a_waiting_future() {
    let (notifiers, tick) = Notifiers::new();
    let (notifier, mut listener) = notifiers.notifier();
    let (tx, rx) = mpsc::channel();
    let waker = Waker::from(std::sync::Arc::new(Notify(tx)));
    assert!(poll_once(&mut listener, &waker).is_pending());
    notifier.notify();
    let ticking = std::thread::spawn(move || tick.expect("a native target has a tick").run());
    rx.recv_timeout(HANG)
        .expect("the tick woke the waiting future");
    assert!(poll_once(&mut listener, &waker).is_ready());
    drop(notifier);
    end(notifiers, ticking);
}

/// Each way out of the wait of `run_once`, on a thread with its own work.
#[test]
fn a_single_pass_ends_with_a_notification_a_timeout_or_an_unpark() {
    let (notifiers, tick) = Notifiers::new();
    let mut tick = tick.expect("a native target has a tick");
    let (notifier, mut listener) = notifiers.notifier();
    let count = std::sync::Arc::new(Count::default());
    let waker = Waker::from(std::sync::Arc::clone(&count));

    assert!(poll_once(&mut listener, &waker).is_pending());
    // It may stop waiting early for no reason, but not each time.
    let timeout = Duration::from_millis(5);
    let waits_that_long = |tick: &mut Tick| {
        let start = std::time::Instant::now();
        assert!(tick.run_once(timeout));
        start.elapsed() >= timeout
    };
    assert!((0..100).any(|_| waits_that_long(&mut tick)));
    assert_eq!(count.0.load(Ordering::SeqCst), 0);

    // It returns at once: a wait of `HANG` would fail the test below.
    let start = std::time::Instant::now();
    std::thread::current().unpark();
    assert!(tick.run_once(HANG));
    assert_eq!(count.0.load(Ordering::SeqCst), 0);

    // The notification can come before the wait or in it.
    let notifying = std::thread::spawn(move || {
        notifier.notify();
        notifier
    });
    while count.0.load(Ordering::SeqCst) == 0 {
        assert!(tick.run_once(HANG));
        assert!(start.elapsed() < HANG);
    }
    assert!(poll_once(&mut listener, &waker).is_ready());
    drop(notifying.join().unwrap());

    // The drop ends a wait too.
    let dropping = std::thread::spawn(move || {
        std::thread::sleep(timeout);
        drop(notifiers);
    });
    while tick.run_once(HANG) {}
    assert!(start.elapsed() < HANG);
    dropping.join().unwrap();
    // It is over, and does not wait again.
    assert!(!tick.run_once(HANG));
    assert!(start.elapsed() < HANG);
}

/// A notification would not wake the second thread.
/// Two threads take turns. A notification wakes the one whose pass is the latest, long before
/// its timeout.
#[test]
fn a_notification_wakes_the_thread_of_the_latest_pass() {
    let (notifiers, tick) = Notifiers::new();
    let mut tick = tick.expect("a native target has a tick");
    let (notifier, mut listener) = notifiers.notifier();
    for _ in 0..3 {
        // A new thread each turn, and this one in between.
        assert!(tick.run_once(Duration::ZERO));
        let (tx, rx) = mpsc::channel();
        let waker = Waker::from(std::sync::Arc::new(Notify(tx)));
        assert!(poll_once(&mut listener, &waker).is_pending());
        let (parked, is_parked) = mpsc::channel();
        let pass = std::thread::spawn(move || {
            assert!(tick.run_once(Duration::ZERO));
            parked.send(()).expect("the test waits");
            assert!(tick.run_once(HANG));
            tick
        });
        is_parked.recv_timeout(HANG).expect("the first pass ran");
        notifier.notify();
        rx.recv_timeout(HANG).expect("the waker was woken");
        tick = pass.join().expect("the pass ran");
        assert!(poll_once(&mut listener, &waker).is_ready());
    }
}

#[test]
fn a_notifier_is_closed_without_its_listener_or_its_set() {
    let (notifiers, _tick) = Notifiers::new();
    let (first, listener) = notifiers.notifier();
    let (second, _listener) = notifiers.notifier();
    assert!(!first.is_closed() && !second.is_closed());
    drop(listener);
    assert!(first.is_closed() && !second.is_closed());
    drop(notifiers);
    assert!(second.is_closed());
}

/// A listener that goes takes its waker with it.
#[test]
fn a_dropped_listener_releases_its_waker() {
    let (notifiers, _tick) = Notifiers::new();
    let (_notifier, mut listener) = notifiers.notifier();
    let count = std::sync::Arc::new(Count::default());
    let waker = Waker::from(std::sync::Arc::clone(&count));
    assert!(poll_once(&mut listener, &waker).is_pending());
    drop(waker);
    assert_eq!(std::sync::Arc::strong_count(&count), 2);
    drop(listener);
    assert_eq!(std::sync::Arc::strong_count(&count), 1);
}

#[test]
fn a_future_resolves_once_for_two_notifications_and_waits_for_the_next() {
    let (notifiers, tick) = start();
    let (notifier, mut listener) = notifiers.notifier();
    let (tx, _rx) = mpsc::channel();
    let waker = Waker::from(std::sync::Arc::new(Notify(tx)));
    notifier.notify();
    notifier.clone().notify();
    assert!(poll_once(&mut listener, &waker).is_ready());
    assert!(poll_once(&mut listener, &waker).is_pending());
    notifier.notify();
    assert!(poll_once(&mut listener, &waker).is_ready());
    drop(notifier);
    end(notifiers, tick);
}

#[test]
fn tick_does_nothing_on_a_native_target() {
    let (notifiers, tick) = start();
    let (notifier, mut listener) = notifiers.notifier();
    let count = std::sync::Arc::new(Count::default());
    let waker = Waker::from(std::sync::Arc::clone(&count));
    assert!(poll_once(&mut listener, &waker).is_pending());
    // Nothing notified, so nothing is woken by the tick task or by this call.
    notifiers.tick();
    assert_eq!(count.0.load(Ordering::SeqCst), 0);
    drop(notifier);
    end(notifiers, tick);
}

#[test]
fn dropping_the_notifiers_ends_the_tick() {
    let (notifiers, tick) = Notifiers::new();
    // The tick holds a clone of the shared state until `run` returns.
    let shared = std::sync::Arc::clone(&notifiers.shared);
    let running = std::thread::spawn(move || tick.expect("a native target has a tick").run());
    drop(notifiers);
    running.join().expect("the tick returned after the drop");
    assert_eq!(
        std::sync::Arc::strong_count(&shared),
        1,
        "the tick released its clone when it ended"
    );
}

/// **Making a notifier forgets the notifiers whose both sides are gone**, with no pass
/// between: a set whose notifications find nobody waiting stays as large as its live
/// notifiers.
#[test]
fn making_a_notifier_forgets_the_dead_ones() {
    let notifiers = untick();
    for _ in 0..3 {
        let (notifier, listener) = notifiers.notifier();
        notifier.notify();
        drop((notifier, listener));
    }
    let (_notifier, _listener) = notifiers.notifier();
    assert_eq!(
        notifiers.shared.notifiers().len(),
        1,
        "only the live notifier is kept"
    );
}

#[test]
fn a_pass_wakes_a_raised_notifier_and_not_an_unraised_one() {
    let notifiers = untick();
    let (raised_notifier, mut raised) = notifiers.notifier();
    let (_quiet_notifier, mut quiet) = notifiers.notifier();
    let (raised_count, quiet_count) = (
        std::sync::Arc::new(Count::default()),
        std::sync::Arc::new(Count::default()),
    );
    assert!(
        poll_once(
            &mut raised,
            &Waker::from(std::sync::Arc::clone(&raised_count))
        )
        .is_pending()
    );
    assert!(
        poll_once(
            &mut quiet,
            &Waker::from(std::sync::Arc::clone(&quiet_count))
        )
        .is_pending()
    );
    raised_notifier.notify();
    notifiers.shared.pass();
    assert_eq!(raised_count.0.load(Ordering::SeqCst), 1);
    assert_eq!(quiet_count.0.load(Ordering::SeqCst), 0);
    // The pass took the waker and left the flag: nothing is pending, and the
    // listener still resolves.
    assert!(!notifiers.shared.pending());
    assert!(poll_once(&mut raised, Waker::noop()).is_ready());
}

#[test]
fn a_notification_then_the_drop_wakes_the_stored_waker_exactly_once() {
    let (notifiers, tick) = start();
    let (notifier, mut listener) = notifiers.notifier();
    let count = std::sync::Arc::new(Count::default());
    let waker = Waker::from(std::sync::Arc::clone(&count));
    assert!(poll_once(&mut listener, &waker).is_pending());
    notifier.notify();
    // Ending joins the tick, whose last pass has run by then.
    end(notifiers, tick);
    assert_eq!(count.0.load(Ordering::SeqCst), 1);
    drop(notifier);
}

#[test]
fn the_drop_releases_an_unraised_listeners_waker() {
    let (notifiers, tick) = start();
    let (notifier, mut listener) = notifiers.notifier();
    let count = std::sync::Arc::new(Count::default());
    let waker = Waker::from(std::sync::Arc::clone(&count));
    assert!(poll_once(&mut listener, &waker).is_pending());
    drop(waker);
    assert_eq!(
        std::sync::Arc::strong_count(&count),
        2,
        "the notifier holds it"
    );
    end(notifiers, tick);
    assert_eq!(
        std::sync::Arc::strong_count(&count),
        1,
        "the drop released it"
    );
    assert_eq!(
        count.0.load(Ordering::SeqCst),
        0,
        "an unraised notifier is not woken"
    );
    drop(notifier);
}

#[test]
fn a_poll_after_the_drop_stores_no_waker() {
    let (notifiers, tick) = start();
    let (notifier, mut listener) = notifiers.notifier();
    end(notifiers, tick);
    let count = std::sync::Arc::new(Count::default());
    let waker = Waker::from(std::sync::Arc::clone(&count));
    assert!(poll_once(&mut listener, &waker).is_pending());
    drop(waker);
    assert_eq!(std::sync::Arc::strong_count(&count), 1);
    // A notification seen before the drop still resolves a later poll.
    notifier.notify();
    assert!(poll_once(&mut listener, Waker::noop()).is_ready());
}
