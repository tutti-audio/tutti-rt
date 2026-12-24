# tutti-rt-seqlock

[![crates.io](https://img.shields.io/crates/v/tutti-rt-seqlock.svg)](https://crates.io/crates/tutti-rt-seqlock)
[![docs.rs](https://docs.rs/tutti-rt-seqlock/badge.svg)](https://docs.rs/tutti-rt-seqlock)
[![license](https://img.shields.io/crates/l/tutti-rt-seqlock.svg)](#license)

Sequence locks for real-time code: one thread overwrites a value in place and any other thread copies it whole, and neither side allocates, locks or waits.

Reach for it to publish a small plain-data value (a meter reading, a transport position, a set of levels) from one thread to another when the reader must never block the writer, or the writer the reader.

- `SeqLockWriter` is the single writer; `SeqLockReader` is `Clone`, for any number of readers.
- A read returns the value of one completed write, never the bytes of two. A copy that overlapped a write is discarded and retried, or reported, never returned.
- `seq_slots` is an array of latest-value slots keyed by index: the reader's `drain` yields each slot written since the last drain, and `new_epoch` makes every earlier write stale.
- Every word is an atomic, so there is no data race and no `unsafe`; `loom` models check the shipped code.

## Example

```rust
use tutti_rt_seqlock::SeqLockWriter;

let mut writer = SeqLockWriter::<[f32; 2]>::new();
let reader = writer.reader();
assert_eq!(reader.read(), None, "nothing written yet");

writer.write([0.25, -0.5]);

// Any thread can copy the value whole; this one stands in for the audio thread.
let audio = std::thread::spawn(move || reader.read());
assert_eq!(audio.join().unwrap(), Some([0.25, -0.5]));
```

See the [documentation](https://docs.rs/tutti-rt-seqlock) for the full API and its guarantees.

It needs native 64-bit atomics and refuses to build for a target without them.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
