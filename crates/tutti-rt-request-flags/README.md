# tutti-rt-request-flags

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-rt/blob/main/Cargo.toml)

Note in a callback that something happened, such as a plugin asking to restart, and act on it later from your own thread.

- Up to 32 kinds of request.
- Noting one never waits or allocates, so it is safe on any thread, the audio callback too.
- Asking twice before you look counts once.

## Example

```toml
[dependencies]
tutti-rt-request-flags = { git = "https://github.com/tutti-audio/tutti-rt" }
```

```rust
use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlag};

const RESTART: RequestFlag = RequestFlag::new(0).unwrap();

fn main() {
    let flags = AtomicRequestFlags::new();
    flags.raise(RESTART); // in the callback
    flags.raise(RESTART); // asking again changes nothing

    let taken = flags.take(); // on your own thread
    assert!(taken.contains(RESTART));
    assert!(flags.take().is_empty());
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-rt/blob/main/crates/tutti-rt-request-flags/src/lib.rs) has the full API and its guarantees. Build it with `cargo doc --open -p tutti-rt-request-flags`.

The crate needs `std`. It needs Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
