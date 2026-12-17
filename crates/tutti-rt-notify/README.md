# tutti-rt-notify

[![crates.io](https://img.shields.io/crates/v/tutti-rt-notify.svg)](https://crates.io/crates/tutti-rt-notify)
[![docs.rs](https://docs.rs/tutti-rt-notify/badge.svg)](https://docs.rs/tutti-rt-notify)
[![license](https://img.shields.io/crates/l/tutti-rt-notify.svg)](#license)

Wake a future from an audio thread. (The audio thread is the thread a sound driver calls to fill each buffer; it must not allocate, lock or wait. A control thread is any other thread.) The audio thread notifies through a `Notifier`; a `Listener` is a future that resolves once it has been notified. A `Tick` that you run on a thread of your own notices the notification and calls the `Waker`, so the audio thread never calls into an executor, which may lock or allocate.

Reach for it when async code must react to something the audio thread did (a buffer filled, a device stopped):

- Notifying never allocates, locks or waits, and never touches a `Waker`.
- Two notifications before the future resolves resolve it once: a notifier is a flag, not a queue.
- The crate starts no thread. On `wasm32`, where none can start, you call `Notifiers::tick` yourself; elsewhere it does nothing.

## Example

```rust
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread;

use tutti_rt_notify::Notifiers;

/// A waker that unparks the thread blocked on the future.
struct Unpark(thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

// The tick is a loop the caller runs on a thread of its own.
let (notifiers, tick) = Notifiers::new();
let tick = thread::spawn(move || tick.expect("this target can start a thread").run());
let (notifier, mut listener) = notifiers.notifier();

// The audio thread notifies; it never touches the waker.
let audio = thread::spawn(move || notifier.notify());

// A future waits for the notification (a real program awaits it on an executor).
let waker = Waker::from(Arc::new(Unpark(thread::current())));
let mut cx = Context::from_waker(&waker);
let mut raised = pin!(listener.notified());
while raised.as_mut().poll(&mut cx) == Poll::Pending {
    thread::park();
}

audio.join().unwrap();
drop(notifiers); // ends the tick
tick.join().unwrap();
```

See the [documentation](https://docs.rs/tutti-rt-notify) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
