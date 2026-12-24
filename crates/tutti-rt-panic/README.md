# tutti-rt-panic

[![crates.io](https://img.shields.io/crates/v/tutti-rt-panic.svg)](https://crates.io/crates/tutti-rt-panic)
[![docs.rs](https://docs.rs/tutti-rt-panic/badge.svg)](https://docs.rs/tutti-rt-panic)
[![license](https://img.shields.io/crates/l/tutti-rt-panic.svg)](#license)

Guards for the body of a callback that C, the OS or a plugin calls, so a panic in it never unwinds into the caller (which aborts the process). `PanicCounter` counts the panic and returns its `Payload`; `Fuse` stops running the body after the first one and returns the `Payload` of that panic; `catch` contains the panic of one call and keeps nothing. A guard never frees the payload: the caller drops it on a thread where freeing is allowed, and the audio thread puts it in a `PayloadBin`, which the control side clears.

Use `PanicCounter` when the callback may be called again and each call stands alone, and `Fuse` when whatever the body was writing may be half-written, so its owner must stop. Use `catch` for a body that runs once, such as a thread's:

- None of them unwinds, even if a panic payload's own drop panics (`Payload`'s drop catches it).
- On a body that returns, they add no waiting, allocating or freeing; on a body that panics they free nothing. The panic runtime still allocates the payload's box and runs the panic hook, which the guards cannot avoid.
- A `Payload` dropped inside a `RealtimeScope` panics in a debug build.
- Exactly one call per `Fuse` answers `Panicked`, so its owner records the panic once; a body that panics after it answers `AlsoPanicked`, with its payload.

## Example

```rust
use tutti_rt_metrics::SharedCounter;
use tutti_rt_panic::{Fuse, Fused, PanicCounter};

// A callback that may be called again: a panic is counted and its payload returned.
let panics = SharedCounter::<u64>::new();
let guard = PanicCounter::new(panics.clone());
assert_eq!(guard.run(|| 7).ok(), Some(7));
let payload = guard.run(|| -> i32 { panic!("a plugin callback went wrong") }).unwrap_err();
assert_eq!(payload.message(), "a plugin callback went wrong");
drop(payload); // the caller frees it, here on a thread where that is allowed
assert_eq!(panics.get(), 1);

// A body whose owner stops after one panic: the first panic blows the fuse.
let fuse = Fuse::new();
assert!(matches!(fuse.run(|| 1), Fused::Ran(1)));
let Fused::Panicked(payload) = fuse.run(|| -> i32 { panic!("half-written state") }) else {
    unreachable!("the body panics");
};
assert_eq!(payload.message(), "half-written state");
assert!(matches!(fuse.run(|| 2), Fused::Skipped)); // the body does not run again
assert!(fuse.is_blown());
```

See the [documentation](https://docs.rs/tutti-rt-panic) for the full API and its guarantees.

It needs native 64-bit atomics and refuses to build for a target without them.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
