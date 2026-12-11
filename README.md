# tutti-rt

[![CI](https://github.com/tutti-audio/tutti-rt/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-rt/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](rust-toolchain.toml)

Small crates for code that runs on an audio thread.

An audio callback has a deadline every few milliseconds, so it must never wait on another
thread, allocate, free or take a lock: any of them can miss the deadline and be heard as a
click. These crates are the pieces a real-time audio engine needs to talk to the rest of the
program under those rules. Each does one thing, has no dependency on an audio framework, and
is published on its own, so you take only what you use.

## Crates

| Crate | What it is |
|---|---|
| [`tutti-rt-scope`](crates/tutti-rt-scope) | `RtScope`: marks "this thread is in an audio callback", with RealtimeSanitizer behind the `rtsan` feature; `ControlDrop` for values that must never drop there. |
| [`tutti-rt-seq`](crates/tutti-rt-seq) | Sequence locks: a value one thread overwrites and another copies whole (`SeqWriter`/`SeqReader`, `BlockSeq`), and latest-value-per-key slots (`seq_slots`) with `Generation` and `Epoch`. |
| [`tutti-rt-claim`](crates/tutti-rt-claim) | `Claim`: a value one holder at a time, taken without waiting; `SplitMut`/`SplitRw`: one slice shared across threads by run-time claims on its elements. |
| [`tutti-rt-atomic-cell`](crates/tutti-rt-atomic-cell) | `AtomicCell<T>`: a small value stored whole in one atomic word, with `#[derive(AtomicWord)]`. |
| [`tutti-rt-handoff`](crates/tutti-rt-handoff) | One owned value lent to the audio thread and recalled, without a lock. |
| [`tutti-rt-parallel`](crates/tutti-rt-parallel) | `TaskGraph` and `JobGate`: one audio block's work spread across helper threads, with the audio thread taking part. |
| [`tutti-rt-parker`](crates/tutti-rt-parker) | `parker()`: wake a parked thread from the audio thread without the waker ever waiting. |
| [`tutti-rt-bells`](crates/tutti-rt-bells) | `Bells`: the audio thread rings, and an async task wakes, with no `Waker` ever called on the audio thread. |
| [`tutti-rt-gauge`](crates/tutti-rt-gauge) | `Gauge`, `Counter`, `Tally`: readings the audio thread writes and any thread reads. |
| [`tutti-rt-panic`](crates/tutti-rt-panic) | `PanicTally` and `Fuse`: run a callback from C or the OS so a panic never unwinds across the boundary. |
| [`tutti-rt-fault-latch`](crates/tutti-rt-fault-latch) | `FaultLatch`: a producer's "stopped for good", read by its consumer only after the last items. |
| [`tutti-rt-request-flags`](crates/tutti-rt-request-flags) | `AtomicRequestFlags`: requests raised on any thread, taken all at once on one. |
| [`tutti-rt-id`](crates/tutti-rt-id) | `Mint` and `#[derive(Id)]`: unique non-zero ids from a lock-free counter. |
| [`tutti-rt-capped-vec`](crates/tutti-rt-capped-vec) | `CappedVec`: a vector whose capacity is fixed when it is built, refusing and counting past it. |

For what these crates do not cover, use an established crate: [`rtrb`](https://crates.io/crates/rtrb)
for a single-producer ring, [`crossbeam-queue`](https://crates.io/crates/crossbeam-queue)'s
`ArrayQueue` for a bounded multi-producer queue, [`arrayvec`](https://crates.io/crates/arrayvec)
for an inline vector, [`atomic_refcell`](https://crates.io/crates/atomic_refcell) for a
run-time-checked cell, and [`arc-lend`](https://github.com/tutti-audio/arc-lend) for publishing
non-scalar state to the audio thread.

## How they are checked

Every crate's claims are tested, not only documented:

- **loom**: each lock-free protocol has [loom](https://crates.io/crates/loom) models that run
  the shipped code (not a copy) over every interleaving, and fail when an ordering or a fence
  it relies on is weakened.
- **Miri**: the unit tests run under [Miri](https://github.com/rust-lang/miri), which catches
  undefined behaviour and data races in the `unsafe` code (three crates have any; the rest are
  `#![forbid(unsafe_code)]`).
- **RealtimeSanitizer**: each crate's `tests/realtime.rs` makes its audio-side calls inside an
  `RtScope` with LLVM's [RealtimeSanitizer](https://clang.llvm.org/docs/RealtimeSanitizer.html)
  on, which aborts on any allocation, free, lock or blocking call.

CI runs all three on every push (`.github/workflows/ci.yml`), which also has the exact commands.

## Minimum Rust version

Rust 1.100, the toolchain `rust-toolchain.toml` pins. Raising it is a minor release.

## Design notes

[docs/decisions.md](docs/decisions.md) records why each crate exists, which established crate it
was weighed against, and what [tutti](https://github.com/tutti-audio/tutti), the audio engine
these crates were split from, changes to use them.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
