# tutti-rt

[![CI](https://github.com/tutti-audio/tutti-rt/actions/workflows/ci.yml/badge.svg)](https://github.com/tutti-audio/tutti-rt/actions/workflows/ci.yml)
[![license](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#license)
[![rust 1.100+](https://img.shields.io/badge/rust-1.100%2B-orange.svg)](Cargo.toml)

Pass data between your audio callback and the rest of your program, without making the callback wait. Each job is its own small crate, so you take only what you need.

A sound driver calls your program to fill each buffer, on the *audio thread*, and it has a few milliseconds. If that thread waits for a lock, or for the memory allocator, and is late, you hear a click.

- Send a meter reading or a playback position out of the callback.
- Lend it a synthesizer or an effect, and get it back.
- Log from it, and wake your `async` code.
- Catch mistakes: a lock or a free in the callback panics in a debug build.

## Example

```toml
[dependencies]
tutti-rt-metrics = { git = "https://github.com/tutti-audio/tutti-rt" }
```

Read a level and a count of dropped buffers:

```rust
use tutti_rt_metrics::{counter, gauge};

fn main() {
    let (mut peak_writer, peak) = gauge(0.0_f32);
    let (mut dropped_writer, dropped) = counter::<u64>();

    // The audio thread writes.
    let audio = std::thread::spawn(move || {
        peak_writer.set(0.5);
        dropped_writer.add(2);
        (peak_writer, dropped_writer)
    });

    // Drop the writers on your own thread, not on the audio thread.
    drop(audio.join().unwrap());
    assert_eq!((peak.get(), dropped.get()), (0.5, 2));
}
```

## The crates

### Moving data

| Looking for | Use |
|---|---|
| Levels, statuses and totals read out of the callback | [`tutti-rt-metrics`](crates/tutti-rt-metrics) |
| A small value copied whole, or the latest of many settings | [`tutti-rt-seqlock`](crates/tutti-rt-seqlock) |
| A description that the callback only reads, such as a tempo map or a table | [`arc-lend`](https://docs.rs/arc-lend), a crate of its own |
| Lending an object that the callback may change, swapping it and getting it back | [`tutti-rt-slot`](crates/tutti-rt-slot) |
| "Something happened" notes from a callback, taken later | [`tutti-rt-request-flags`](crates/tutti-rt-request-flags) |
| Waking an `async` task | [`tutti-rt-notify`](crates/tutti-rt-notify) |
| Logging | [`tutti-rt-log`](crates/tutti-rt-log) |

To set a mode that the callback reads, such as mono or stereo, the [`atomic`](https://docs.rs/atomic) crate's `Atomic<T>` is enough: give it a `#[repr(u8)]` enum with `bytemuck::NoUninit`. Where `T` is generic, check it with `const { assert!(Atomic::<T>::is_lock_free()) }`.

### Keeping the callback safe

| Looking for | Use |
|---|---|
| Marking the callback, and catching a free inside it | [`tutti-rt-scope`](crates/tutti-rt-scope) |
| Locks that catch a wait inside the callback | [`tutti-rt-lock`](crates/tutti-rt-lock) |
| Keeping a panic in a plugin or driver callback from ending the program | [`tutti-rt-panic`](crates/tutti-rt-panic) |
| Calls that must run on the program's main thread | [`tutti-rt-main-thread`](crates/tutti-rt-main-thread) |

Where a crate's documentation says a call "does not allocate, lock or wait", it is safe to make in the audio callback.

## Good to know

The crates hold no audio data and know nothing about sample rates. For units see [tutti-units](https://github.com/tutti-audio/tutti-units), for audio buffers [tutti-buffers](https://github.com/tutti-audio/tutti-buffers), and for effects and instruments [tutti-dsp](https://github.com/tutti-audio/tutti-dsp).

Most crates need the standard library. `tutti-rt-main-thread` does not, and `tutti-rt-metrics` can do without it. `tutti-rt-log`, `-metrics`, `-panic` and `-seqlock` need a target with native 64-bit atomics.

Rust 1.100 or later; that minimum is raised only in a minor release. The crates are not on crates.io yet. To work on this repository, see [CONTRIBUTING.md](CONTRIBUTING.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in these crates by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
