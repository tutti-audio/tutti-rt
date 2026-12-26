# Contributing to tutti-rt

## What belongs here

tutti-rt holds the primitives that code on an audio thread is built from: scopes, locks, slots,
sequence locks, wake-ups, readings, logs, panic guards, request flags and the main-thread marker.
It has no audio data, no units and no DSP: a crate here does not know what a sample, a rate or a
frequency is.

Quantities go to [tutti-units](https://github.com/tutti-audio/tutti-units), views of audio data to
[tutti-buffers](https://github.com/tutti-audio/tutti-buffers), algorithms to
[tutti-dsp](https://github.com/tutti-audio/tutti-dsp), and MIDI to
[tutti-midi-spec](https://github.com/tutti-audio/tutti-midi-spec),
[tutti-midi-platform](https://github.com/tutti-audio/tutti-midi-platform) and
[tutti-midi](https://github.com/tutti-audio/tutti-midi).

tutti-rt is the bottom of the stack: it depends on no other tutti repository, and tutti-units,
tutti-midi-platform and tutti-midi build on it.

## Checks

`.github/workflows/ci.yml` lists every job. The ones to run before a change:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo test --workspace --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --all-features --locked
cargo deny check
```

CI also runs the tests under RealtimeSanitizer (`rtsan`), Miri over the unit tests, loom, the
main-thread crate on macOS and Windows, and builds for `wasm32`, a target without `std` and a
target without 64-bit atomics.

## Loom models

The concurrency protocols are checked with the [loom](https://docs.rs/loom) model checker, which
runs the shipped code under `--cfg loom` (each crate's atomics come from its `sync` module). The
models are in `tests/*_loom.rs` of `tutti-rt-seqlock`, `-metrics`, `-request-flags`, `-notify`
and `-slot`, and a model fails when an ordering or fence it relies on is weakened. The `loom` job
in `ci.yml` has the commands. `crossbeam_queue::ArrayQueue` has no loom support, so a model takes
each of its calls as one step.

## Documentation

Every example in a crate's README is compiled by `cargo test`, through the `ReadmeDoctests` item
in its `lib.rs`. The example in the repository README is not.

## Minimum Rust version

Rust 1.100, the toolchain `rust-toolchain.toml` pins. Raising it is a minor release.

## Releasing

`release-plz` opens the release pull request and publishes the crates in dependency order; see
`release-plz.toml` and `.github/workflows/release.yml`.
