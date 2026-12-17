# tutti-rt

[![CI](https://github.com/tutti-audio/tutti-rt/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-rt/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](Cargo.toml)

Small crates for code that runs on an audio thread.

The **audio thread** is the thread a sound driver calls to fill each buffer. It has a deadline of a few milliseconds, so code that runs on it must not allocate, free memory, take a lock or wait for another thread. A **control thread** is any other thread (a UI thread, a setup thread): it may do all of those. A **block** is one call of the audio callback. These crates move data between the two kinds of thread without breaking that rule: where a crate says a call "does not allocate, lock or wait", it is safe to make on the audio thread.

## Where to start

- `tutti-rt-gauge` to get a measurement out of the audio thread.
- `tutti-rt-atomic-cell` to set a mode the audio thread reads.
- `tutti-rt-slot` to move an object into the audio thread, swap it and get it back.

## Crates

| Crate | What it is |
|---|---|
| [`tutti-rt-scope`](crates/tutti-rt-scope) | `RtScope`: marks "this thread is in an audio callback", with RealtimeSanitizer behind the `rtsan` feature; `ControlDrop` for values that must never drop there. |
| [`tutti-rt-seq`](crates/tutti-rt-seq) | Sequence locks: a value one thread overwrites and another copies whole (`SeqWriter`/`SeqReader`, `BlockSeq`), and latest-value-per-key slots (`seq_slots`) with `Generation` and `Epoch`. |
| [`tutti-rt-claim`](crates/tutti-rt-claim) | `Claim`: a value one holder at a time, taken without waiting; `SplitMut`/`SplitRw`: one slice shared across threads by run-time claims on its elements. |
| [`tutti-rt-atomic-cell`](crates/tutti-rt-atomic-cell) | `AtomicCell<T>`: a small value stored whole in one atomic word, with `#[derive(AtomicWord)]`. |
| [`tutti-rt-atomic-cell-derive`](crates/tutti-rt-atomic-cell-derive) | The `#[derive(AtomicWord)]` macro. `tutti-rt-atomic-cell` re-exports it; depend on that crate. |
| [`tutti-rt-slot`](crates/tutti-rt-slot) | One owned value sent to the audio thread, replaced and recalled, without a lock. |
| [`tutti-rt-parallel`](crates/tutti-rt-parallel) | `TaskGraph` and `JobGate`: one audio block's work spread across helper threads, with the audio thread taking part. |
| [`tutti-rt-parker`](crates/tutti-rt-parker) | `parker()`: wake a parked thread from the audio thread without the waker ever blocking. |
| [`tutti-rt-bells`](crates/tutti-rt-bells) | `Bells`: the audio thread rings, and an async task wakes, with no `Waker` ever called on the audio thread. |
| [`tutti-rt-gauge`](crates/tutti-rt-gauge) | `Gauge`, `Counter`, `Tally`: readings the audio thread writes and any thread reads. |
| [`tutti-rt-panic`](crates/tutti-rt-panic) | `PanicTally` and `Fuse`: run a callback from C or the OS so a panic never unwinds across the boundary. |
| [`tutti-rt-fault-latch`](crates/tutti-rt-fault-latch) | `FaultLatch`: a producer's "stopped for good", read by its consumer only after the last items. |
| [`tutti-rt-request-flags`](crates/tutti-rt-request-flags) | `AtomicRequestFlags`: requests raised on any thread, taken all at once on one. |
| [`tutti-rt-id`](crates/tutti-rt-id) | `Mint` and `#[derive(Id)]`: unique non-zero ids from a wait-free counter. |
| [`tutti-rt-id-derive`](crates/tutti-rt-id-derive) | The `#[derive(Id)]` macro. `tutti-rt-id` re-exports it; depend on that crate. |
| [`tutti-rt-capped-vec`](crates/tutti-rt-capped-vec) | `CappedVec`: a vector whose capacity is fixed when it is built, refusing and counting past it. |
| [`tutti-rt-main-thread`](crates/tutti-rt-main-thread) | `MainThreadMarker`: a `!Send` proof that the holder is on the process's main thread, made only where the OS says so. |
| [`tutti-rt-lock`](crates/tutti-rt-lock) | `Mutex`, `RwLock`, `Condvar`: std's locks that recover a poisoned lock and, in a debug build, panic on a wait inside an `RtScope`. |

## Minimum Rust version

Rust 1.100, the toolchain `rust-toolchain.toml` pins. Raising it is a minor release.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
