# tutti-rt-notify

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-rt/blob/main/Cargo.toml)

Wake an `async` task when something happens in your audio callback, without the callback ever waiting.

- The callback raises a flag: no allocation and no wait.
- Keep a list of notifiers, and notify all who want to hear of one change.
- Your `async` code waits for it like any future.
- A loop you run on your own thread does the waking, so the callback never runs executor code.
- Works on the web too, where you drive the loop yourself.

## Example

```toml
[dependencies]
tutti-rt-notify = { git = "https://github.com/tutti-audio/tutti-rt" }
```

```rust
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use tutti_rt_notify::Notifiers;

fn main() {
    let (notifiers, tick) = Notifiers::new();
    let ticker = std::thread::spawn(move || tick.map(|tick| tick.run()));
    let (notifier, mut listener) = notifiers.notifier();

    notifier.notify(); // in the audio callback

    // In async code this is `listener.notified().await`.
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));

    drop(notifiers); // ends the tick
    ticker.join().unwrap();
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-rt/blob/main/crates/tutti-rt-notify/src/lib.rs) has the full API and its guarantees. Build it with `cargo doc --open -p tutti-rt-notify`.

The crate needs `std`. It needs Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
