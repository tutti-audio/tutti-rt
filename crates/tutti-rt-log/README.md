# tutti-rt-log

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-rt/blob/main/Cargo.toml)

Log messages from your audio callback without making it wait, and read them on another thread.

- Macros that read like `tracing`'s, with no formatting or allocation.
- Messages from a foreign callback, such as a plugin's log function, on any thread.
- Every message that is lost is counted, so you know.
- Your program decides where the records go.

## Example

```toml
[dependencies]
tutti-rt-log = { git = "https://github.com/tutti-audio/tutti-rt" }
```

```rust
use tutti_rt_log::{LevelFilter, MaxLevel};

fn main() {
    // Made before the audio starts: the level, and a ring of 256 records.
    let max_level = MaxLevel::new(LevelFilter::WARN);
    let (sender, receiver) = tutti_rt_log::channel(256);

    // In the audio callback: read the level, log, then pass the records on.
    tutti_rt_log::set_max_level(max_level.get());
    tutti_rt_log::warn!(channel = 1u32, "a sample was not finite");
    sender.flush(7, 1024); // who logged, and when

    // On your own thread.
    for record in receiver.try_iter() {
        assert_eq!(record.to_string(), "a sample was not finite channel=1");
    }
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-rt/blob/main/crates/tutti-rt-log/src/lib.rs) has the full API and its guarantees. Build it with `cargo doc --open -p tutti-rt-log`.

The crate needs `std` and native 64-bit atomics. It needs Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
