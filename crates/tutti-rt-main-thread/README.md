# tutti-rt-main-thread

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-rt/blob/main/Cargo.toml)

Make sure that code which must run on your program's main thread, such as opening a plugin window, does run there.

- A marker value that only exists on the main thread, so a wrong call does not compile or returns nothing.
- Check from a callback on any thread whether it is the main one, without allocating.
- Keep a value in shared data that only the main thread can reach.

## Example

```toml
[dependencies]
tutti-rt-main-thread = { git = "https://github.com/tutti-audio/tutti-rt" }
```

```rust
use tutti_rt_main_thread::MainThreadMarker;

fn open_window(_: MainThreadMarker) {}

fn main() {
    // `main` runs on the program's main thread.
    let main = MainThreadMarker::new().expect("on the main thread");
    open_window(main);
    assert!(std::thread::spawn(|| MainThreadMarker::new().is_none()).join().unwrap());
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-rt/blob/main/crates/tutti-rt-main-thread/src/lib.rs) has the full API and its guarantees. Build it with `cargo doc --open -p tutti-rt-main-thread`.

It works without the standard library (`no_std`). On the web and other targets with no way to ask, no thread counts as the main one. It needs Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
