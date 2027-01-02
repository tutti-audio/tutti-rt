# tutti-rt-lock

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-rt/blob/main/Cargo.toml)

Locks that tell you when your audio callback waits on one, which can cause clicks.

- `Mutex`, `RwLock` and `Condvar` that work like the standard library's.
- A debug build panics when an audio callback would wait, so tests find the mistake.
- It also panics when the first use of a `Mutex` or `Condvar` is in an audio callback: on some targets that use allocates.
- A panic in one thread does not leave the lock unusable for the others.

## Example

```toml
[dependencies]
tutti-rt-lock = { git = "https://github.com/tutti-audio/tutti-rt" }
```

```rust
use tutti_rt_lock::Mutex;

fn main() {
    let counter = Mutex::new(0);
    *counter.lock() += 1;
    assert_eq!(counter.into_inner(), 1);
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-rt/blob/main/crates/tutti-rt-lock/src/lib.rs) has the full API and its guarantees. Build it with `cargo doc --open -p tutti-rt-lock`.

The crate needs `std`. Mark your audio callback with [`tutti-rt-scope`](https://github.com/tutti-audio/tutti-rt/tree/main/crates/tutti-rt-scope) for the check to apply. It needs Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
