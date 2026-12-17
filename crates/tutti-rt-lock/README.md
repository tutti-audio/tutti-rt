# tutti-rt-lock

[![crates.io](https://img.shields.io/crates/v/tutti-rt-lock.svg)](https://crates.io/crates/tutti-rt-lock)
[![docs.rs](https://docs.rs/tutti-rt-lock/badge.svg)](https://docs.rs/tutti-rt-lock)
[![license](https://img.shields.io/crates/l/tutti-rt-lock.svg)](#license)

`Mutex`, `RwLock` and `Condvar` over std's, for code that shares a lock between a control thread and code that must never wait on one.

Reach for it in place of std's locks when a panicking holder should not poison the lock for everyone else, and when a test run should catch a lock taken on the audio thread.

- `lock`, `read` and `write` answer the guard directly: a poisoned lock is recovered, never an error. `try_lock`, `try_read` and `try_write` answer an `Option`.
- In a debug build, every call that can wait panics inside a `tutti_rt_scope::RealtimeScope`, naming the call. The `try_*` calls never wait and never panic for that reason.
- The guards are std's, so `std::sync::Condvar`-style code reads the same.

## Example

```rust
use tutti_rt_lock::Mutex;

let counter = Mutex::new(0);
*counter.lock() += 1;
assert_eq!(counter.into_inner(), 1);
```

See the [documentation](https://docs.rs/tutti-rt-lock) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
