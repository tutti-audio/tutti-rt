# tutti-rt-bells

[![crates.io](https://img.shields.io/crates/v/tutti-rt-bells.svg)](https://crates.io/crates/tutti-rt-bells)
[![docs.rs](https://docs.rs/tutti-rt-bells/badge.svg)](https://docs.rs/tutti-rt-bells)
[![license](https://img.shields.io/crates/l/tutti-rt-bells.svg)](#license)

Wake a future from an audio thread. (The audio thread is the thread a sound driver calls to fill each buffer; it must not allocate, lock or wait. A control thread is any other thread.) The audio thread rings a `Bell`; a `Listener` is a future that resolves once it has rung. A `Tick` that you run on a thread of your own notices the ring and calls the `Waker`, so the audio thread never calls into an executor, which may lock or allocate.

Reach for it when async code must react to something the audio thread did (a buffer filled, a device stopped):

- Ringing never allocates, locks or waits, and never touches a `Waker`.
- Two rings before the future resolves resolve it once: a bell is a flag, not a queue.
- The crate starts no thread. On `wasm32`, where none can start, you call `Bells::tick` yourself; elsewhere it does nothing.

## Example

```rust
use std::pin::pin;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::thread;

use tutti_rt_bells::Bells;

/// A waker that unparks the thread blocked on the future.
struct Unpark(thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

// The tick is a loop the caller runs on a thread of its own.
let (bells, tick) = Bells::new();
let tick = thread::spawn(move || tick.expect("this target can start a thread").run());
let (bell, mut listener) = bells.bell();

// The audio thread rings; it never touches the waker.
let audio = thread::spawn(move || bell.ring());

// A future waits for the ring (a real program awaits it on an executor).
let waker = Waker::from(Arc::new(Unpark(thread::current())));
let mut cx = Context::from_waker(&waker);
let mut rung = pin!(listener.notified());
while rung.as_mut().poll(&mut cx) == Poll::Pending {
    thread::park();
}

audio.join().unwrap();
drop(bells); // ends the tick
tick.join().unwrap();
```

See the [documentation](https://docs.rs/tutti-rt-bells) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
