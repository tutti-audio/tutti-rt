# tutti-rt-id-derive

[![crates.io](https://img.shields.io/crates/v/tutti-rt-id-derive.svg)](https://crates.io/crates/tutti-rt-id-derive)
[![docs.rs](https://docs.rs/tutti-rt-id-derive/badge.svg)](https://docs.rs/tutti-rt-id-derive)
[![license](https://img.shields.io/crates/l/tutti-rt-id-derive.svg)](#license)

`#[derive(Id)]`: writes the constructors (`mint`, `new`, `of`), `get` and `Display` of an id,
a tuple struct over one `NonZeroU64`, to be minted from a `tutti_rt_id::Mint`.

This crate is re-exported by [`tutti-rt-id`](https://crates.io/crates/tutti-rt-id) as
`tutti_rt_id::Id`; use it through that crate, because the code it writes names `::tutti_rt_id`.

## Example

Through the parent crate (marked `ignore` here, because this crate cannot depend on its parent;
the same code runs as a doctest in `tutti-rt-id`):

```rust,ignore
use std::num::NonZeroU64;

use tutti_rt_id::{Id, Mint};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Id)]
pub struct TakeId(NonZeroU64);

let mint = Mint::new();
assert_eq!(TakeId::mint(&mint).get(), 1);
```

See the [documentation](https://docs.rs/tutti-rt-id-derive) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
