# tutti-rt-fault-latch

[![crates.io](https://img.shields.io/crates/v/tutti-rt-fault-latch.svg)](https://crates.io/crates/tutti-rt-fault-latch)
[![docs.rs](https://docs.rs/tutti-rt-fault-latch/badge.svg)](https://docs.rs/tutti-rt-fault-latch)
[![license](https://img.shields.io/crates/l/tutti-rt-fault-latch.svg)](#license)

A flag that tells a consumer that a producer has stopped for good. A capture callback pushes audio into a queue and raises the latch when its device disappears. A consumer that checks the queue and then the flag can report a failure while the last blocks are still queued; `FaultLatch::drain` reads the flag before it pops, so it answers `Failed` only after every item pushed before the raise has been taken.

Use it beside a ring or queue fed by a live source (a capture callback) whose device can go away:

- `raise` is one compare-exchange; the first cause stays.
- `drain` reads the flag, then pops, and answers `Failed` only for a raised flag and an empty pop.
- The cause is any `AtomicWord` type whose word is below `u64::MAX`. Nothing allocates, locks or waits.

## Example

```rust
use std::sync::{Arc, mpsc};
use std::thread;

use tutti_rt_fault_latch::{Drained, FaultLatch};

let latch = Arc::new(FaultLatch::<()>::new());
let (tx, rx) = mpsc::channel();

// A capture callback pushes frames, then raises the latch when its device goes away.
let producer = {
    let latch = Arc::clone(&latch);
    thread::spawn(move || {
        for frame in 0..3 {
            tx.send(frame).unwrap();
        }
        latch.raise(());
    })
};

// The consumer drains: the latch is read before the pop, so `Failed` is only
// answered once every frame pushed before the raise has been taken.
let mut got = Vec::new();
loop {
    match latch.drain(|| rx.try_recv().ok()) {
        Drained::Item(frame) => got.push(frame),
        Drained::Empty => thread::yield_now(), // the producer is late, not gone
        Drained::Failed(()) => break,
    }
}
producer.join().unwrap();
assert_eq!(got, [0, 1, 2]);
```

See the [documentation](https://docs.rs/tutti-rt-fault-latch) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
