# tutti-rt-scope

[![crates.io](https://img.shields.io/crates/v/tutti-rt-scope.svg)](https://crates.io/crates/tutti-rt-scope)
[![docs.rs](https://docs.rs/tutti-rt-scope/badge.svg)](https://docs.rs/tutti-rt-scope)
[![license](https://img.shields.io/crates/l/tutti-rt-scope.svg)](#license)

A per-thread marker for "this code is inside an audio callback". A destructor, an allocator or a lock can ask whether it is about to run inside one, and a debug build panics when it should not.

Reach for it when a value must never be freed on the audio thread, or when a checking allocator needs to know whether the current thread is inside a block.

- `RealtimeScope::enter` marks the thread for as long as the returned scope lives; it allocates nothing and scopes nest.
- `ControlDrop` is a field that panics, in a debug build, when its owner is dropped inside a block.
- The optional `rtsan` feature (Linux and macOS) also opens LLVM's RealtimeSanitizer region, so a stray `malloc` or lock inside the scope aborts with its stack.

## Example

```rust
use tutti_rt_scope::{ControlDrop, RealtimeScope};

struct Buffers {
    _control: ControlDrop<Buffers>,
    frames: Vec<f32>,
}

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
```

See the [documentation](https://docs.rs/tutti-rt-scope) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
