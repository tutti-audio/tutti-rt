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
fn start() -> (Bells, std::thread::JoinHandle<()>) {
    let (bells, tick) = Bells::new();
    (
        bells,
        std::thread::spawn(move || tick.expect("a native target has a tick").run()),
    )
}

/// A set nobody ticks, for the tests that run a pass by hand.
/// Drops the set, which ends the tick, and joins the thread running it.
fn end(bells: Bells, tick: std::thread::JoinHandle<()>) {
    drop(bells);
    tick.join().expect("the tick ran to its end");
}

fn untick() -> Bells {
    let shared = Bells::shared();
    Bells { shared }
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
        rx.recv_timeout(HANG).expect("the bell's waker was woken");
    }
}

#[test]
fn a_ring_from_another_thread_wakes_a_waiting_future() {
    let (bells, tick) = start();
    let (bell, mut listener) = bells.bell();
    let ringer = std::thread::spawn(move || {
        bell.ring();
        bell
    });
    block_on(&mut listener);
    drop(ringer.join().unwrap());
    end(bells, tick);
}

/// A ring that lands while the tick has not yet recorded its thread, or has
/// recorded it and not yet parked, is not lost: the tick's first check sees the
/// ring, and std's park token covers the rest.
#[test]
fn a_ring_before_the_tick_runs_wakes_a_waiting_future() {
    let (bells, tick) = Bells::new();
    let (bell, mut listener) = bells.bell();
    let (tx, rx) = mpsc::channel();
    let waker = Waker::from(std::sync::Arc::new(Notify(tx)));
    assert!(poll_once(&mut listener, &waker).is_pending());
    bell.ring();
    let ticking = std::thread::spawn(move || tick.expect("a native target has a tick").run());
    rx.recv_timeout(HANG)
        .expect("the tick woke the waiting future");
    assert!(poll_once(&mut listener, &waker).is_ready());
    drop(bell);
    end(bells, ticking);
}

#[test]
fn a_future_resolves_once_for_two_rings_and_waits_for_the_next() {
    let (bells, tick) = start();
    let (bell, mut listener) = bells.bell();
    let (tx, _rx) = mpsc::channel();
    let waker = Waker::from(std::sync::Arc::new(Notify(tx)));
    bell.ring();
    bell.clone().ring();
    assert!(poll_once(&mut listener, &waker).is_ready());
    assert!(poll_once(&mut listener, &waker).is_pending());
    bell.ring();
    assert!(poll_once(&mut listener, &waker).is_ready());
    drop(bell);
    end(bells, tick);
}

#[test]
fn tick_does_nothing_on_a_native_target() {
    let (bells, tick) = start();
    let (bell, mut listener) = bells.bell();
    let count = std::sync::Arc::new(Count::default());
    let waker = Waker::from(std::sync::Arc::clone(&count));
    assert!(poll_once(&mut listener, &waker).is_pending());
    // Nothing rang, so nothing is woken by the tick task or by this call.
    bells.tick();
    assert_eq!(count.0.load(Ordering::SeqCst), 0);
    drop(bell);
    end(bells, tick);
}

#[test]
fn dropping_the_bells_ends_the_tick() {
    let (bells, tick) = Bells::new();
    // The tick holds a clone of the shared state until `run` returns.
    let shared = std::sync::Arc::clone(&bells.shared);
    let running = std::thread::spawn(move || tick.expect("a native target has a tick").run());
    drop(bells);
    running.join().expect("the tick returned after the drop");
    assert_eq!(
        std::sync::Arc::strong_count(&shared),
        1,
        "the tick released its clone when it ended"
    );
}

/// **Making a bell forgets the bells whose both sides are gone**, with no pass
/// between: a set whose rings find nobody waiting stays as large as its live
/// bells.
#[test]
fn making_a_bell_forgets_the_dead_ones() {
    let bells = untick();
    for _ in 0..3 {
        let (bell, listener) = bells.bell();
        bell.ring();
        drop((bell, listener));
    }
    let (_bell, _listener) = bells.bell();
    assert_eq!(bells.shared.bells().len(), 1, "only the live bell is kept");
}

#[test]
fn a_pass_wakes_a_rung_bell_and_not_an_unrung_one() {
    let bells = untick();
    let (rung_bell, mut rung) = bells.bell();
    let (_quiet_bell, mut quiet) = bells.bell();
    let (rung_count, quiet_count) = (
        std::sync::Arc::new(Count::default()),
        std::sync::Arc::new(Count::default()),
    );
    assert!(poll_once(&mut rung, &Waker::from(std::sync::Arc::clone(&rung_count))).is_pending());
    assert!(
        poll_once(
            &mut quiet,
            &Waker::from(std::sync::Arc::clone(&quiet_count))
        )
        .is_pending()
    );
    rung_bell.ring();
    bells.shared.pass();
    assert_eq!(rung_count.0.load(Ordering::SeqCst), 1);
    assert_eq!(quiet_count.0.load(Ordering::SeqCst), 0);
    // The pass took the waker and left the flag: nothing is pending, and the
    // listener still resolves.
    assert!(!bells.shared.pending());
    assert!(poll_once(&mut rung, Waker::noop()).is_ready());
}

#[test]
fn a_ring_then_the_drop_wakes_the_stored_waker_exactly_once() {
    let (bells, tick) = start();
    let (bell, mut listener) = bells.bell();
    let count = std::sync::Arc::new(Count::default());
    let waker = Waker::from(std::sync::Arc::clone(&count));
    assert!(poll_once(&mut listener, &waker).is_pending());
    bell.ring();
    // Ending joins the tick, whose last pass has run by then.
    end(bells, tick);
    assert_eq!(count.0.load(Ordering::SeqCst), 1);
    drop(bell);
}

#[test]
fn the_drop_releases_an_unrung_listeners_waker() {
    let (bells, tick) = start();
    let (bell, mut listener) = bells.bell();
    let count = std::sync::Arc::new(Count::default());
    let waker = Waker::from(std::sync::Arc::clone(&count));
    assert!(poll_once(&mut listener, &waker).is_pending());
    drop(waker);
    assert_eq!(std::sync::Arc::strong_count(&count), 2, "the bell holds it");
    end(bells, tick);
    assert_eq!(
        std::sync::Arc::strong_count(&count),
        1,
        "the drop released it"
    );
    assert_eq!(
        count.0.load(Ordering::SeqCst),
        0,
        "an unrung bell is not woken"
    );
    drop(bell);
}

#[test]
fn a_poll_after_the_drop_stores_no_waker() {
    let (bells, tick) = start();
    let (bell, mut listener) = bells.bell();
    end(bells, tick);
    let count = std::sync::Arc::new(Count::default());
    let waker = Waker::from(std::sync::Arc::clone(&count));
    assert!(poll_once(&mut listener, &waker).is_pending());
    drop(waker);
    assert_eq!(std::sync::Arc::strong_count(&count), 1);
    // A ring seen before the drop still resolves a later poll.
    bell.ring();
    assert!(poll_once(&mut listener, Waker::noop()).is_ready());
}
