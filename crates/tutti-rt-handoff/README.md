# tutti-rt-handoff

[![crates.io](https://img.shields.io/crates/v/tutti-rt-handoff.svg)](https://crates.io/crates/tutti-rt-handoff)
[![docs.rs](https://docs.rs/tutti-rt-handoff/badge.svg)](https://docs.rs/tutti-rt-handoff)
[![license](https://img.shields.io/crates/l/tutti-rt-handoff.svg)](#license)

Hands one value between a control thread and the audio thread (once per block, one call of the audio callback), without a lock: lend it to the audio thread, recall it to change it, and take it back.

Reach for it when the audio thread should own an object while it runs (a processor, a voice) and the control thread must now and then get it back, for example to reconfigure it.

- The control end `lend`s, `recall`s and `take`s; the audio end `poll`s between blocks. Neither waits on the other.
- A value is in exactly one place: a lend while one is still in flight is refused and the value comes back in the `Err`.
- A recall is never lost. If the audio end is dropped while it holds the value, the value goes back to the control end as it was instead of being destroyed on the audio thread.
- A recall can carry a reason the audio end reads (`handoff_with_reason`).

## Example

```rust
use std::sync::atomic::{AtomicBool, Ordering};
use tutti_rt_handoff::{Handback, handoff};

struct Voice {
    gain: f32,
    stopped: bool,
}

let (mut control, mut audio) = handoff::<Voice>();
let running = AtomicBool::new(false);

std::thread::scope(|scope| {
    scope.spawn(|| {
        // The audio thread polls between blocks until it holds the voice...
        while audio.poll(|_| {}).is_none() {
            std::thread::yield_now();
        }
        running.store(true, Ordering::Release);
        // ...and until a recall makes it hand the voice back, after `stop`.
        while audio.poll(|voice| voice.stopped = true).is_some() {
            std::thread::yield_now();
        }
    });

    control.lend(Voice { gain: 0.5, stopped: false }).ok().expect("the slot is empty");
    while !running.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    assert!(control.recall(()).is_none(), "the audio end holds it");
    let voice = loop {
        if let Some(back) = control.take() {
            break back;
        }
        std::thread::yield_now();
    };
    let Handback::Recalled(voice) = voice else { panic!("answered a recall") };
    assert!(voice.stopped);
    assert_eq!(voice.gain, 0.5);
});
```

See the [documentation](https://docs.rs/tutti-rt-handoff) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
