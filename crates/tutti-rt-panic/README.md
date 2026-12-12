# tutti-rt-panic

[![crates.io](https://img.shields.io/crates/v/tutti-rt-panic.svg)](https://crates.io/crates/tutti-rt-panic)
[![docs.rs](https://docs.rs/tutti-rt-panic/badge.svg)](https://docs.rs/tutti-rt-panic)
[![license](https://img.shields.io/crates/l/tutti-rt-panic.svg)](#license)

Guards for the body of a callback that C, the OS or a plugin calls, so a panic in it never unwinds into the caller (which aborts the process). `PanicTally` answers a fallback and counts the panic; `Fuse` stops running the body after the first one. `panic_message` reads a caught panic's text.

Use `PanicTally` when the callback may be called again and each call stands alone, and `Fuse` when whatever the body held may be half-written, so its owner must stop:

- Both take `&self` and never unwind, even if a panic payload's own drop panics.
- On a body that returns, they add no waiting, allocating or freeing.
- Exactly one call per `Fuse` answers `Panicked`, so its owner records the panic once.

## Example

```rust
use tutti_rt_gauge::Tally;
use tutti_rt_panic::{Fuse, Fused, PanicTally};

// A callback that may be called again: a panic answers the fallback and is counted.
let panics = Tally::<u64>::new();
let guard = PanicTally::new(panics.clone());
assert_eq!(guard.run(-1, || 7), 7);
assert_eq!(guard.run(-1, || panic!("a plugin callback went wrong")), -1);
assert_eq!(panics.get(), 1);

// A body whose owner stops after one panic: the first panic blows the fuse.
let fuse = Fuse::new();
assert_eq!(fuse.run(|| 1), Fused::Ran(1));
assert_eq!(fuse.run(|| -> i32 { panic!("half-written state") }), Fused::Panicked);
assert_eq!(fuse.run(|| 2), Fused::Skipped); // the body does not run again
assert!(fuse.is_blown());
```

See the [documentation](https://docs.rs/tutti-rt-panic) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
