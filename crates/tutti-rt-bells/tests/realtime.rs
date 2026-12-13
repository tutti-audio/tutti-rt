//! A bell's ring inside an `RtScope`: under the scope's `rtsan` feature,
//! RealtimeSanitizer aborts if the ring allocates, frees, locks or waits. The
//! tick it wakes, and the future waiting on the listener, live outside the
//! scope.

#![cfg(not(loom))]

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::sync::mpsc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use tutti_rt_bells::Bells;
use tutti_rt_scope::RtScope;

/// A waker that sends on a channel.
struct Notify(mpsc::Sender<()>);

impl Wake for Notify {
    fn wake(self: Arc<Self>) {
        let _ = self.0.send(());
    }
}

/// A future waits on a bell with a running tick; the audio thread rings it
/// inside a scope, with the tick parked (the ring unparks it) and again with
/// nobody waiting (the ring only sets its flag). Every clone rings.
#[test]
fn ringing_a_bell_runs_inside_a_scope() {
    let (bells, tick) = Bells::new();
    let ticking = std::thread::spawn(move || tick.expect("a native target has a tick").run());
    let (bell, mut listener) = bells.bell();
    let (tx, rx) = mpsc::channel();
    let waker = Waker::from(Arc::new(Notify(tx)));
    let mut cx = Context::from_waker(&waker);

    assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Pending);
    {
        let _block = RtScope::enter();
        bell.ring();
    }
    // A guard against a hang, never a speed claim.
    rx.recv_timeout(Duration::from_secs(60))
        .expect("the tick woke the waiting future");
    assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));

    {
        let _block = RtScope::enter();
        bell.ring();
        bell.ring();
    }
    assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));
    assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Pending);

    drop(bell);
    drop(bells);
    ticking.join().expect("the tick ran to its end");
}
