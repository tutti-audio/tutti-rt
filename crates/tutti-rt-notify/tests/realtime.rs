//! A notifier's notification inside a `RealtimeScope`: under the scope's `rtsan` feature,
//! RealtimeSanitizer aborts if the notification allocates, frees, locks or waits. The
//! tick it wakes, and the future waiting on the listener, live outside the
//! scope.

#![cfg(not(loom))]

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::mpsc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use tutti_rt_notify::{NotifierList, Notifiers};
use tutti_rt_scope::RealtimeScope;

/// A waker that sends on a channel.
struct Notify(mpsc::Sender<()>);

impl Wake for Notify {
    fn wake(self: Arc<Self>) {
        let _ = self.0.send(());
    }
}

/// A future waits on a notifier with a running tick; the audio thread notifies it
/// inside a scope, with the tick parked (the notification unparks it) and again with
/// nobody waiting (the notification only sets its flag). Every clone notifies.
#[test]
fn notifying_runs_inside_a_scope() {
    let (notifiers, tick) = Notifiers::new();
    let ticking = std::thread::spawn(move || tick.expect("a native target has a tick").run());
    let (notifier, mut listener) = notifiers.notifier();
    let (tx, rx) = mpsc::channel();
    let waker = Waker::from(Arc::new(Notify(tx)));
    let mut cx = Context::from_waker(&waker);

    assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Pending);
    {
        let _block = RealtimeScope::enter();
        notifier.notify();
    }
    // A guard against a hang, never a speed claim.
    rx.recv_timeout(Duration::from_secs(60))
        .expect("the tick woke the waiting future");
    assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));

    {
        let _block = RealtimeScope::enter();
        notifier.notify();
        notifier.notify();
    }
    assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));
    assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Pending);

    drop(notifier);
    drop(notifiers);
    ticking.join().expect("the tick ran to its end");
}

/// The audio thread notifies the copies of a list, taken before.
#[test]
fn notifying_the_copies_of_a_list_runs_inside_a_scope() {
    let (notifiers, _tick) = Notifiers::new();
    let (notifier, mut listener) = notifiers.notifier();
    let list = NotifierList::new();
    list.add(notifier);
    let copies = list.to_vec();
    {
        let _scope = RealtimeScope::enter();
        copies.iter().for_each(tutti_rt_notify::Notifier::notify);
    }
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));
}

/// Each takes a lock, so none is for the audio thread. Without RealtimeSanitizer, which stops the
/// program at the panic itself.
#[cfg(all(debug_assertions, not(feature = "rtsan")))]
#[test]
fn the_list_panics_inside_a_scope() {
    let (notifiers, _tick) = Notifiers::new();
    let list = NotifierList::new();
    let (notifier, _listener) = notifiers.notifier();
    let panics = |call: &mut dyn FnMut()| {
        let _scope = RealtimeScope::enter();
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(call)).is_err()
    };
    let mut notifier = Some(notifier);
    assert!(panics(
        &mut || list.add(notifier.take().expect("called once"))
    ));
    assert!(panics(&mut || list.notify()));
    assert!(panics(&mut || drop(list.to_vec())));
}
