# tutti-rt-claim

[![crates.io](https://img.shields.io/crates/v/tutti-rt-claim.svg)](https://crates.io/crates/tutti-rt-claim)
[![docs.rs](https://docs.rs/tutti-rt-claim/badge.svg)](https://docs.rs/tutti-rt-claim)
[![license](https://img.shields.io/crates/l/tutti-rt-claim.svg)](#license)

A value that one holder at a time may take without waiting. The audio thread tries and moves on if it is busy; a control thread that must have it backs off and retries.

Reach for it to share an object (a processor, a scratch buffer) between an audio thread and a control thread without a mutex on the audio side.

- `Claim::try_claim` is one compare-exchange: wait-free, never locks or allocates.
- `Claim::claim` and `Claim::take` are for a control thread: they back off between tries instead of spinning hot.
- A holder that panics kills the claim for good, as a poisoned mutex would, and `take` still returns the value for teardown.
- `SplitMut` and `SplitRw` split one slice into exclusive or shared claims across threads; their types carry examples in the [documentation](https://docs.rs/tutti-rt-claim).

The audio thread is the thread a sound driver calls to fill each buffer; it must not allocate, lock or wait. A control thread is any other thread.

## Example

```rust
use std::sync::Arc;
use tutti_rt_claim::Claim;

let claim = Arc::new(Claim::new(vec![0.0_f32; 4]));

// The audio side takes the claim if it is free, and never waits.
let audio = std::thread::spawn({
    let claim = Arc::clone(&claim);
    move || {
        let mut frames = claim.try_claim().expect("nobody else holds it");
        frames[0] = 1.0;
        assert!(claim.try_claim().is_none(), "one holder at a time");
    }
});
audio.join().unwrap();

// The control side takes the value out when it is done with the claim.
let frames = claim.take().expect("not taken yet");
assert_eq!(frames, [1.0, 0.0, 0.0, 0.0]);
assert!(claim.try_claim().is_none(), "gone once taken");
```

See the [documentation](https://docs.rs/tutti-rt-claim) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
