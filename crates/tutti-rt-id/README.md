# tutti-rt-id

[![crates.io](https://img.shields.io/crates/v/tutti-rt-id.svg)](https://crates.io/crates/tutti-rt-id)
[![docs.rs](https://docs.rs/tutti-rt-id/badge.svg)](https://docs.rs/tutti-rt-id)
[![license](https://img.shields.io/crates/l/tutti-rt-id.svg)](#license)

Unique non-zero ids from a lock-free counter, and a derive that writes an id type over one. A `Mint` hands out 1, 2, 3, ... from any thread through `&self`, with no lock, so it can be a `static`.

Reach for it when many threads need distinct identities (takes, meters, file-name suffixes):

- A number is never handed out twice by one `Mint`; two `Mint`s are independent.
- `#[derive(Id)]` writes `mint`, `new`, `of`, `get` and `Display` for a tuple struct over a `NonZeroU64`, so an `Option` of the id is one word.
- An id is opaque by default; `#[id(named)]` lets callers choose the number.

## Example

```rust
use std::num::NonZeroU64;

use tutti_rt_id::{Id, Mint};

/// One take.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Id)]
pub struct TakeId(NonZeroU64);

/// A meter a caller names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Id)]
#[id(named)]
pub struct MeterId(NonZeroU64);

let mint = Mint::new();
let (a, b) = (TakeId::mint(&mint), TakeId::mint(&mint));
assert_eq!((a.get(), b.get()), (1, 2));
assert_eq!(a.to_string(), "1");

assert_eq!(MeterId::new(0), None);
assert_eq!(MeterId::of(2).get(), 2);
assert_eq!(MeterId::mint(&mint).get(), 3);
```

See the [documentation](https://docs.rs/tutti-rt-id) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
