# tutti-rt-atomic-cell

[![crates.io](https://img.shields.io/crates/v/tutti-rt-atomic-cell.svg)](https://crates.io/crates/tutti-rt-atomic-cell)
[![docs.rs](https://docs.rs/tutti-rt-atomic-cell/badge.svg)](https://docs.rs/tutti-rt-atomic-cell)
[![license](https://img.shields.io/crates/l/tutti-rt-atomic-cell.svg)](#license)

A small value (a mode, a set of switches, a pair of counts) stored whole in one atomic word, so a control thread can set it and the audio thread read it without locking, and never see half of an update.

Use it for a setting that is more than one number but still fits in 64 bits (a mode, a set of switches), written by one thread and read by another without a lock.

The **audio thread** is the thread a sound driver calls to fill each buffer; it must not allocate, free memory, take a lock or wait. A **control thread** is any other thread, such as a UI thread. A **block** is one call of the audio callback.

- `AtomicWord` is the encoding to and from a `u64`; `#[derive(AtomicWord)]` writes it for a fieldless enum, and it is implemented for `()` and `[u32; 2]`. A bare number is a std atomic.
- `AtomicCell::store` is one `Release` store and `load` one `Acquire` load: neither allocates, locks or waits.
- `Count` lets a counter hold a value made of several `u64` totals (`Words` is the array that holds them).
- A cell only ever holds a word its type decodes, so `load` cannot fail.

## Example

```rust
use std::sync::Arc;
use tutti_rt_atomic_cell::{AtomicCell, AtomicWord};

#[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
enum Mode {
    Off,
    On,
}

let mode = Arc::new(AtomicCell::new(Mode::Off));
let audio = std::thread::spawn({
    let mode = Arc::clone(&mode);
    move || {
        // The audio thread reads it once per block.
        while mode.load() == Mode::Off {
            std::thread::yield_now();
        }
        mode.load()
    }
});

mode.store(Mode::On);
assert_eq!(audio.join().unwrap(), Mode::On);
```

See the [documentation](https://docs.rs/tutti-rt-atomic-cell) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
