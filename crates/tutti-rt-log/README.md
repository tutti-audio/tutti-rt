# tutti-rt-log

Logging from an audio thread. The audio thread never calls a logger, since a subscriber may
allocate, lock or write a file. It makes a fixed-size `Record` instead and moves it through a ring
to a control thread, which emits it through `tracing`.

```rust
use tracing::Level;
use tracing::level_filters::LevelFilter;
use tutti_rt_log::{Batch, MaxLevel, Record, Value};

// Made on the control side: the shared level, and a ring for one audio thread.
let max_level = MaxLevel::new(LevelFilter::WARN);
let (mut sender, mut receiver) = tutti_rt_log::channel(256);
let batch = Batch::new();

// On the audio thread, each block: read the level once, then log through the batch during a call.
batch.set_max_level(max_level.get());
for _ in 0..3 {
    batch.push(
        Record::new(Level::WARN, "my_app::filter", "a sample was not finite")
            .with_fields([("channel", Value::from(1u32))])
            .with_time(16),
    );
}
batch.push(Record::new(Level::DEBUG, "my_app::filter", "below the level"));
// After the call: move the batch into the ring, naming who logged it and when the block started.
sender.send_batch(&batch, 7, 1024);

// On the control side: read the records and emit them.
let record = receiver.try_recv().unwrap();
assert_eq!((record.source(), record.time(), record.repeats()), (7, 1040, 2));
tutti_rt_log::emit(&record);
assert!(receiver.try_recv().is_err());
```

## Properties

1. **A record is fixed-size and `Copy`.** It holds a `tracing::Level`, a target and a message
   (`&'static str`s, never formatted), the `Location` it was made at, up to `MAX_FIELDS` named
   `Value`s, up to `TEXT_CAPACITY` bytes of copied text, a source and a time (numbers the sender
   chooses: who logged it and when, on its own clock) and a repeat count. More fields than
   `MAX_FIELDS` do not compile; text past `TEXT_CAPACITY` is cut at a `char` boundary.
2. **A batch holds one call's records.** `Batch::push` takes a record through `&self`. A record
   that repeats one the batch holds (same level, target, message, location and fields, no text)
   adds to that one's count; a distinct record past `BATCH_CAPACITY` is counted lost. A record
   above the batch's maximum level is dropped, and `Batch::enabled` says so before the record is
   made. A batch is sent or drained after every call it collects.
3. **A ring per writing thread.** `channel` makes a single-producer single-consumer ring of fixed
   capacity. `Sender::send_batch` moves a batch into it with a source and a base time;
   `Sender::try_send` sends one record. A full ring refuses the newest record and counts it; the
   sender never waits for room.
4. **The audio side never allocates, locks or waits.** Every call of `Record`, `Batch`, `Sender`
   and `MaxLevel::get` takes a bounded number of steps and allocates nothing; only `channel`,
   `MaxLevel::new` and `emit` allocate. A `Sender` and every `MaxLevel` are dropped on the control side,
   since a drop may free: in a debug build, dropping one inside a `RealtimeScope` panics.
5. **Every loss is counted.** `Receiver::lost` reads `Lost`: the records a full batch and a full ring
   could not carry, each once whatever its repeat count, cumulative, never reset by reading. A
   record sent after the receiver is gone is not counted, since no one can read the count.
6. **One shared maximum level.** A `MaxLevel` holds the most verbose level the log takes as one atomic
   byte. The control side sets it, and the audio side reads it once per block into each batch.
7. **The control side reads and emits.** `Receiver::try_recv` and `Receiver::try_iter` take records
   oldest first, as `std::sync::mpsc` does. `emit` sends a record as a `tracing` event on the
   target `EMIT_TARGET`, with the record's own target as a field. The crate installs no
   subscriber: the app picks one.
8. **A caught panic is a record.** `Record::from_panic` turns the `PanicSite` that
   `tutti-rt-panic`'s hook records into an error record with the panic's location and message.

## Dependencies

[`rtrb`](https://docs.rs/rtrb) for the ring, [`tracing`](https://docs.rs/tracing) for the levels
and the events, `tutti-rt-metrics` for the count of losses and `tutti-rt-panic` for `PanicSite`.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
