# tutti-rt-slot

[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](https://github.com/tutti-audio/tutti-rt/blob/main/Cargo.toml)

Lend an object, such as a synthesizer or an effect, to your audio callback, swap it for another and get it back, without a lock.

- The audio callback owns the object while it runs, and never waits for your other threads.
- Swap it for a new one, carrying state across.
- Change the new one for a newer one before the callback has taken it, without a gap.
- Ask for it back to reconfigure it, and say why.
- The object is never destroyed on the audio thread by surprise.

## Example

```toml
[dependencies]
tutti-rt-slot = { git = "https://github.com/tutti-audio/tutti-rt" }
```

Send a value, use it in one callback, replace it, and get the old one back:

```rust
use tutti_rt_slot::{Returned, slot};

fn main() {
    let (mut sender, mut receiver) = slot::<String>();
    sender.send("old".to_owned()).unwrap();

    // In the audio callback, once per call.
    receiver.receive(|_| {}, |_, _| {});

    // From any other thread, later.
    sender.send("new".to_owned()).unwrap();
    let current = receiver.receive(|_| {}, |_, _| {}).unwrap();
    assert_eq!(current, "new");
    assert_eq!(sender.take_back(), Some(Returned::Replaced("old".to_owned())));
}
```

The [documentation of the crate](https://github.com/tutti-audio/tutti-rt/blob/main/crates/tutti-rt-slot/src/lib.rs) has the full API and its guarantees. Build it with `cargo doc --open -p tutti-rt-slot`.

The crate needs `std`. It needs Rust 1.100 or later; that minimum is raised only in a minor release.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
