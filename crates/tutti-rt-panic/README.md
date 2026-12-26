# tutti-rt-panic

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-rt/blob/main/Cargo.toml)

Keep a crash in one callback, such as a plugin's, from ending your whole program.

- Catch a panic before it leaves a callback that C, the operating system or a plugin calls.
- Count the panics, or stop running the callback after the first.
- Never frees memory on the audio thread on your behalf.

## Example

```toml
[dependencies]
tutti-rt-panic = { git = "https://github.com/tutti-audio/tutti-rt" }
```

```rust
use tutti_rt_panic::{Fuse, Fused};

fn main() {
    let fuse = Fuse::new();
    assert!(matches!(fuse.run(|| 1), Fused::Ran(1)));
    assert!(matches!(fuse.run(|| -> i32 { panic!("the plugin failed") }), Fused::Panicked(_)));
    assert!(matches!(fuse.run(|| 2), Fused::Skipped)); // not called again
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-rt/blob/main/crates/tutti-rt-panic/src/lib.rs) has the full API and its guarantees. Build it with `cargo doc --open -p tutti-rt-panic`.

The crate needs `std` and native 64-bit atomics. It needs Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
