# tutti-rt-atomic-cell-derive

[![crates.io](https://img.shields.io/crates/v/tutti-rt-atomic-cell-derive.svg)](https://crates.io/crates/tutti-rt-atomic-cell-derive)
[![docs.rs](https://docs.rs/tutti-rt-atomic-cell-derive/badge.svg)](https://docs.rs/tutti-rt-atomic-cell-derive)
[![license](https://img.shields.io/crates/l/tutti-rt-atomic-cell-derive.svg)](#license)

`#[derive(AtomicWord)]` for a fieldless enum: it writes the encoding that lets the enum live in
a `tutti-rt-atomic-cell` `AtomicCell`, an atomic the audio thread can read without locking. The
word is the variant's discriminant, so explicit discriminants are kept, and a word that is no
variant's discriminant decodes to `None`.

The derive is re-exported by [`tutti-rt-atomic-cell`](https://crates.io/crates/tutti-rt-atomic-cell)
and should be used through it. A struct, a union, a generic or empty enum and a variant with
fields are compile errors that name the type and the reason.

## Example

```rust,ignore
// Marked `ignore`: this crate cannot depend on its parent, whose doctests run the same code.
use tutti_rt_atomic_cell::{AtomicCell, AtomicWord};

#[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
enum Mode {
    Off,
    On,
}

let mode = AtomicCell::new(Mode::Off);
mode.store(Mode::On);
assert_eq!(mode.load(), Mode::On);
```

See the [documentation](https://docs.rs/tutti-rt-atomic-cell-derive) for the full API.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
