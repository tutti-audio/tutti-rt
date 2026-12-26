# tutti-rt-metrics

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-rt/blob/main/Cargo.toml)

Read measurements, such as a level or a count of dropped buffers, out of your audio callback without making it wait.

- A gauge keeps the latest value, for a meter or a status.
- A counter keeps a total that only grows, for one writer or several.
- Writing never allocates or locks, so it is safe in an audio callback.

## Example

```toml
[dependencies]
tutti-rt-metrics = { git = "https://github.com/tutti-audio/tutti-rt" }
```

```rust
use tutti_rt_metrics::{counter, gauge};

fn main() {
    // Build them on any thread but the audio thread.
    let (mut peak_writer, peak) = gauge(0.0_f32);
    let (mut dropped_writer, dropped) = counter::<u64>();

    // The audio thread writes.
    let audio = std::thread::spawn(move || {
        peak_writer.set(0.5);
        dropped_writer.add(2);
        (peak_writer, dropped_writer)
    });

    // Drop the writers here, not on the audio thread.
    drop(audio.join().unwrap());
    assert_eq!(peak.get(), 0.5);
    assert_eq!(dropped.get(), 2);
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-rt/blob/main/crates/tutti-rt-metrics/src/lib.rs) has the full API and its guarantees. Build it with `cargo doc --open -p tutti-rt-metrics`.

The crate needs native 64-bit atomics. It works without the standard library (`no_std`, with `alloc`) when you turn off the default `std` feature. It needs Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
