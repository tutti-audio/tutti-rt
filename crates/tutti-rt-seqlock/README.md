# tutti-rt-seqlock

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-rt/blob/main/Cargo.toml)

Pass small values, such as a level or a playback position, from your audio callback to other threads without either side ever waiting.

- Overwrite one value and copy it whole from any number of threads.
- Keep the latest value of each of many settings, and collect only what changed.
- Never lock, so reading cannot make the audio late.

## Example

```toml
[dependencies]
tutti-rt-seqlock = { git = "https://github.com/tutti-audio/tutti-rt" }
```

```rust
use tutti_rt_seqlock::SeqLockWriter;

fn main() {
    let mut writer = SeqLockWriter::<[f32; 2]>::new();
    let reader = writer.reader();
    assert_eq!(reader.read(), None, "nothing written yet");

    writer.write([0.25, -0.5]);

    // Any thread can copy the value whole.
    let other = std::thread::spawn(move || reader.read());
    assert_eq!(other.join().unwrap(), Some([0.25, -0.5]));
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-rt/blob/main/crates/tutti-rt-seqlock/src/lib.rs) has the full API and its guarantees. Build it with `cargo doc --open -p tutti-rt-seqlock`.

The crate needs `std` and native 64-bit atomics. It needs Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
