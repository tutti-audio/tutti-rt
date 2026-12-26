# tutti-rt-scope

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-rt/blob/main/Cargo.toml)

Catch code that frees memory or locks inside your audio callback, where it can cause clicks.

- Mark the callback, and let a value panic in a debug build if it is freed there.
- Ask from anywhere, a memory allocator too, whether the current thread is in the callback.
- Turn on LLVM's RealtimeSanitizer to catch a stray `malloc` or lock (Linux and macOS).

## Example

```toml
[dependencies]
tutti-rt-scope = { git = "https://github.com/tutti-audio/tutti-rt" }
```

A check that fails inside the callback:

```rust
use tutti_rt_scope::{ControlDrop, RealtimeScope};

struct Buffers {
    _control: ControlDrop<Buffers>,
    frames: Vec<f32>,
}

fn main() {
    let buffers = Buffers { _control: ControlDrop::new(), frames: vec![0.0; 64] };
    assert_eq!(buffers.frames.len(), 64);

    assert!(!RealtimeScope::is_inside());
    let block = RealtimeScope::enter();
    assert!(RealtimeScope::is_inside());

    // Freeing the buffers inside a block is a bug: a debug build panics.
    let dropped = std::panic::catch_unwind(move || drop(buffers));
    assert_eq!(dropped.is_err(), cfg!(debug_assertions));

    drop(block);
    assert!(!RealtimeScope::is_inside());
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-rt/blob/main/crates/tutti-rt-scope/src/lib.rs) has the full API and its guarantees. Build it with `cargo doc --open -p tutti-rt-scope`.

The crate needs `std`. The optional `rtsan` feature works on Linux and macOS. It needs Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
