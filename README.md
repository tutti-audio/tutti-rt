# tutti-rt

[![CI](https://github.com/tutti-audio/tutti-rt/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-rt/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](Cargo.toml)

Small crates for code that runs on an audio thread.

The **audio thread** is the thread a sound driver calls to fill each buffer. It has a deadline of a few milliseconds, so code that runs on it must not allocate, free memory, take a lock or wait for another thread. A **control thread** is any other thread (a UI thread, a setup thread): it may do all of those. A **block** is one call of the audio callback. These crates move data between the two kinds of thread without breaking that rule: where a crate says a call "does not allocate, lock or wait", it is safe to make on the audio thread.

## Where to start

- `tutti-rt-metrics` to get a measurement out of the audio thread.
- The `atomic` crate's `Atomic<T>` to set a mode the audio thread reads: a `#[repr(u8)]` enum with `bytemuck::NoUninit`, with `const { assert!(Atomic::<T>::is_lock_free()) }` where `T` is generic.
- `tutti-rt-slot` to move an object into the audio thread, swap it and get it back.
- `tutti-rt-log` to log from the audio thread.

## Scope

tutti-rt holds the primitives that code on an audio thread is built from: scopes, locks, slots, sequence locks, wake-ups, readings, logs, panic guards, request flags and the main-thread marker. It has no audio data, no units and no DSP: a crate here does not know what a sample, a rate or a frequency is.

Quantities go to [tutti-units](https://github.com/tutti-audio/tutti-units), views of audio data to [tutti-buffers](https://github.com/tutti-audio/tutti-buffers), algorithms to [tutti-dsp](https://github.com/tutti-audio/tutti-dsp), and MIDI to [tutti-midi-spec](https://github.com/tutti-audio/tutti-midi-spec), [tutti-midi-platform](https://github.com/tutti-audio/tutti-midi-platform) and [tutti-midi](https://github.com/tutti-audio/tutti-midi).

tutti-rt is the bottom of the stack: it depends on no other tutti repository, and tutti-units, tutti-midi-platform and tutti-midi build on it.

## Crates

| Crate | What it is |
|---|---|
| [`tutti-rt-scope`](crates/tutti-rt-scope) | `RealtimeScope`: marks "this thread is in an audio callback", with RealtimeSanitizer behind the `rtsan` feature; `ControlDrop` for values that must never drop there. |
| [`tutti-rt-seqlock`](crates/tutti-rt-seqlock) | Sequence locks: a value one thread overwrites and another copies whole (`SeqLockWriter`/`SeqLockReader`, `SeqCount`), and latest-value-per-key slots (`seq_slots`) with `Generation` and `Epoch`. |
| [`tutti-rt-slot`](crates/tutti-rt-slot) | One owned value sent to the audio thread, replaced and recalled, without a lock. |
| [`tutti-rt-notify`](crates/tutti-rt-notify) | `Notifiers`: the audio thread notifies, and an async task wakes, with no `Waker` ever called on the audio thread. |
| [`tutti-rt-metrics`](crates/tutti-rt-metrics) | `Gauge`, `Counter`, `SharedCounter`, `Count`: readings the audio thread writes and any thread reads. |
| [`tutti-rt-log`](crates/tutti-rt-log) | `Record`, `channel` and `MaxLevel`: fixed-size log records made on the audio thread or in a foreign callback, carried through a multi-producer ring that counts what it drops, and read as values on the control side. |
| [`tutti-rt-panic`](crates/tutti-rt-panic) | `PanicCounter`, `Fuse` and `catch`: run a callback from C or the OS so a panic never unwinds across the boundary. |
| [`tutti-rt-request-flags`](crates/tutti-rt-request-flags) | `AtomicRequestFlags`: requests raised on any thread, taken all at once on one. |
| [`tutti-rt-main-thread`](crates/tutti-rt-main-thread) | `MainThreadMarker`: a `!Send` proof that the holder is on the process's main thread, made only where the OS says so; `MainThreadCell`, a slot only that thread can reach; and `current_thread_id`. |
| [`tutti-rt-lock`](crates/tutti-rt-lock) | `Mutex`, `RwLock`, `Condvar`: std's locks that recover a poisoned lock and, in a debug build, panic on a wait inside a `RealtimeScope`. |

## Minimum Rust version

Rust 1.100, the toolchain `rust-toolchain.toml` pins. Raising it is a minor release.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
