# tutti-rt-metrics

[![crates.io](https://img.shields.io/crates/v/tutti-rt-metrics.svg)](https://crates.io/crates/tutti-rt-metrics)
[![docs.rs](https://docs.rs/tutti-rt-metrics/badge.svg)](https://docs.rs/tutti-rt-metrics)
[![license](https://img.shields.io/crates/l/tutti-rt-metrics.svg)](#license)

Readings an audio thread writes and any thread reads: a `Gauge` is a latest value (a level), a `Counter` is a count that only grows (dropped events), and a `SharedCounter` is a count with many writers. Reading never blocks the writer, and writing never allocates, locks or waits.

Reach for it to get a measurement out of audio code without a mutex:

- One writer by type: it writes through `&mut self`, so there is no read-modify-write race.
- A read is one atomic load per word and takes nothing: nothing resets on read.
- A closed flag says when the writer is gone, and the last value is then final.
- The cell is allocated once, on the control side, and you drop the writer on a control thread (any thread but the audio thread).

With `default-features = false` the crate is `#![no_std]` and needs only `alloc`; the `std` feature (on by default) adds the debug check that a writer is not dropped inside an audio block.

## Example

```rust
use std::thread;

use tutti_rt_metrics::{NoUninit, counter, gauge};

#[derive(Clone, Copy, Debug, PartialEq, NoUninit)]
#[repr(u8)]
enum Level {
    Quiet,
    Loud,
}

// Built once, on the control side.
let (mut level_writer, level) = gauge(Level::Quiet);
let (mut dropped_writer, dropped) = counter::<u64>();

// The audio thread writes: no allocation, no lock, no wait.
let audio = thread::spawn(move || {
    for _block in 0..4 {
        level_writer.set(Level::Loud);
        dropped_writer.add(2);
    }
    (level_writer, dropped_writer)
});

// Any thread reads, as often as it likes; a read takes nothing.
let _now = (level.get(), dropped.get());

// Writers drop here, on the control side, once the audio thread is done.
let writers = audio.join().unwrap();
drop(writers);
assert!(level.is_closed() && dropped.is_closed());
assert_eq!(level.get(), Level::Loud); // the latest value
assert_eq!(dropped.get(), 8); // the cumulative count
```

See the [documentation](https://docs.rs/tutti-rt-metrics) for the full API and its guarantees.

It needs native 64-bit atomics and refuses to build for a target without them.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
