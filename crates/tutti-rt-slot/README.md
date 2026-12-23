# tutti-rt-slot

[![crates.io](https://img.shields.io/crates/v/tutti-rt-slot.svg)](https://crates.io/crates/tutti-rt-slot)
[![docs.rs](https://docs.rs/tutti-rt-slot/badge.svg)](https://docs.rs/tutti-rt-slot)
[![license](https://img.shields.io/crates/l/tutti-rt-slot.svg)](#license)

Moves one owned value between a control thread and the audio thread (once per block, one call of the audio callback), without a lock: send it to the audio thread or send a replacement for the one it has, recall it, and take back what comes back.

Reach for it when the audio thread should own an object while it runs (a processor, a voice, a renderer) and the control thread must now and then get it back or swap it, for example to reconfigure it.

- The control thread's `SlotSender` sends, recalls and takes back; the audio thread's `SlotReceiver` calls `receive` once per block. The audio thread never waits on the control thread, and never allocates or frees. The control thread can wait in one call, `take_back`, while the audio thread is part way through returning a value.
- A value is in exactly one place: a send while anything is in flight is refused and the value comes back in the `Err`.
- To send a replacement, wait until `is_pending` is false, drain `take_back`, then call `send`, in that order; `SlotSender::send` says why.
- A returned value says why it came back: `Recalled`, `Replaced` or `Dropped`. If the receiver is dropped while it has a value, the value goes back to the sender as it was instead of being destroyed on the audio thread.
- A recall can carry a reason the audio thread reads (`slot_with_reason`).
- No `unsafe` code. The values travel in `crossbeam-queue`'s `ArrayQueue`; loom models check the state word around it (see the implementation notes in the documentation).

## Example

```rust
use std::sync::atomic::{AtomicBool, Ordering};
use tutti_rt_slot::{Returned, slot};

struct Processor {
    gain: f32,
    stopped: bool,
}

let (mut sender, mut receiver) = slot::<Processor>();
let running = AtomicBool::new(false);

std::thread::scope(|scope| {
    // The audio thread owns the receiver and calls `receive` once per block.
    scope.spawn(|| {
        while receiver.receive(|_| {}, |_, _| {}).is_none() {
            std::thread::yield_now();
        }
        running.store(true, Ordering::Release);
        // A recall makes `receive` run the closure on the processor and give it back.
        while receiver.receive(|processor| processor.stopped = true, |_, _| {}).is_some() {
            std::thread::yield_now();
        }
    });

    // The control thread owns the sender.
    sender.send(Processor { gain: 0.5, stopped: false }).ok().expect("nothing is in flight");
    while !running.load(Ordering::Acquire) {
        std::thread::yield_now();
    }
    assert!(sender.recall(()).is_none(), "the audio thread has it");
    let returned = loop {
        if let Some(returned) = sender.take_back() {
            break returned;
        }
        std::thread::yield_now();
    };
    let Returned::Recalled(processor) = returned else { panic!("answers a recall") };
    assert!(processor.stopped);
    assert_eq!(processor.gain, 0.5);
});
```

See the [documentation](https://docs.rs/tutti-rt-slot) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
