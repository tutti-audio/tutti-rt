# tutti-rt-parker

[![crates.io](https://img.shields.io/crates/v/tutti-rt-parker.svg)](https://crates.io/crates/tutti-rt-parker)
[![docs.rs](https://docs.rs/tutti-rt-parker/badge.svg)](https://docs.rs/tutti-rt-parker)
[![license](https://img.shields.io/crates/l/tutti-rt-parker.svg)](#license)

Wakes a parked thread from another without the waker ever waiting: a helper thread with nothing to do parks, and the audio thread, which must not lock or allocate, wakes it when work arrives.

Reach for it for the idle side of a pool of helper threads, in place of a condition variable that the audio thread would have to lock.

- `parker()` makes an `Unparker` (`Clone`, `Send + Sync`, held by wakers) and a `Parker` (the one waiting thread).
- `unpark` allocates nothing and takes no lock: a fence and a load when nobody is parked, plus a futex wake when someone is.
- The pair of fences closes the lost-wake-up race: either the parker sees the work before it parks, or the waker sees that it is parked. A `loom` model checks the shipped code.

## Example

```rust
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tutti_rt_parker::parker;

let (unparker, mut parker) = parker();
let work = Arc::new(AtomicBool::new(false));

let helper = std::thread::spawn({
    let work = Arc::clone(&work);
    move || {
        // Park until there is work. `park` runs the closure after announcing the
        // park, so a wake-up between the check and the park is not lost.
        while !work.load(Ordering::Acquire) {
            parker.park(|| work.load(Ordering::Acquire));
        }
    }
});

// The waker publishes the work, then unparks; it never waits.
work.store(true, Ordering::Release);
unparker.unpark();
helper.join().unwrap();
```

See the [documentation](https://docs.rs/tutti-rt-parker) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
