# tutti-rt-capped-vec

[![crates.io](https://img.shields.io/crates/v/tutti-rt-capped-vec.svg)](https://crates.io/crates/tutti-rt-capped-vec)
[![docs.rs](https://docs.rs/tutti-rt-capped-vec/badge.svg)](https://docs.rs/tutti-rt-capped-vec)
[![license](https://img.shields.io/crates/l/tutti-rt-capped-vec.svg)](#license)

A `Vec`-like collection whose capacity is fixed when you build it and which never grows. The whole storage is allocated once, up front, so pushing, removing and clearing on an audio thread never touch the heap.

The crate is `#![no_std]` and needs only `alloc`.

Reach for it for a per-block buffer whose size is known only at run time (a parameter count, a block length):

- A push past the cap is refused and counted, and the item is handed back, never dropped on the spot.
- `clear` keeps the storage and resets the refusal count.
- Dropping it frees the storage, so drop it on a control thread (any thread but the audio thread, which must not free memory).

## Example

```rust
use tutti_rt_capped_vec::CappedVec;

// Built where allocating is fine; the cap may be known only at run time.
let mut events: CappedVec<u32> = CappedVec::with_capacity(2);

// On the audio thread: pushing never allocates, and a full collection refuses.
assert!(events.push_within_capacity(10).is_ok());
assert!(events.push_within_capacity(20).is_ok());
assert_eq!(events.push_within_capacity(30), Err(30)); // handed back, never grown
assert_eq!(events.as_slice(), &[10, 20]);
assert_eq!(events.refused(), 1); // the loss is counted

// Next block: clearing keeps the storage.
events.clear();
assert!(events.is_empty() && events.refused() == 0);
assert_eq!(events.capacity(), 2);
```

See the [documentation](https://docs.rs/tutti-rt-capped-vec) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
