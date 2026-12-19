# tutti-rt-log

Logging from an audio thread, with the macros of `log` and `tracing`. The audio thread never calls
a logger, since a subscriber may allocate, lock or write a file. Its macros make a fixed-size
`Record` and hold it on the thread; after a call, the thread moves what it holds into a ring, and a
control thread reads the ring and emits each record through `tracing`.

```rust
use tutti_rt_log::{LevelFilter, MaxLevel};

// Made on the control side: the shared level, and a ring for one audio thread.
let max_level = MaxLevel::new(LevelFilter::WARN);
let (mut sender, mut receiver) = tutti_rt_log::channel(256);

// On the audio thread, each block: read the level once.
tutti_rt_log::set_max_level(max_level.get());

// Anywhere on that thread, as with `tracing`: named values, then a literal message.
for _ in 0..3 {
    tutti_rt_log::warn!(channel = 1u32, "a sample was not finite");
}
tutti_rt_log::debug!("below the level, so never made");

// After a call: move the thread's records into the ring, naming who logged them and when.
sender.flush(7, 1024);

// On the control side: read the records and emit them.
let record = receiver.try_recv().unwrap();
assert_eq!((record.source(), record.time(), record.repeats()), (7, 1024, 2));
assert_eq!(record.target(), module_path!());
tutti_rt_log::emit(&record);
assert!(receiver.try_recv().is_err());
```

## Properties

1. **The macros of `tracing`, without formatting.** `error!`, `warn!`, `info!`, `debug!`, `trace!`
   and `event!` take `name = value` pairs, then a string literal: `warn!(channel = ch, "message")`,
   or `warn!(target: "my_synth", "message")`. Without a target, the target is the calling module's
   path, and the location is the call site. A message is never formatted; a value is anything
   that converts into a `Value` (a primitive integer, float or `bool`), under an identifier name.
   More than `MAX_FIELDS` values does not build. Call the macros by path (`tutti_rt_log::warn!`)
   in a module that also imports `log` or `tracing`.
2. **A record is fixed-size and `Copy`.** It holds a `Level`, a target and a message (`&'static
   str`s), its `Location`, up to `MAX_FIELDS` named values, up to `TEXT_CAPACITY` bytes of copied
   text (`Record::with_text`, cut at a `char` boundary), a source and a time (numbers the sender
   chooses at a flush) and a repeat count. `log` logs a record made by hand.
3. **Each thread holds its own records.** A thread holds `BATCH_CAPACITY` distinct records between
   two flushes. A record that repeats one it holds (same level, target, message, location and
   values, no text) adds to that one's count; a distinct record past the capacity is counted lost.
   The holder is a const-initialised thread local with no destructor.
4. **Each thread has its own level.** `set_max_level` sets the most verbose level the thread logs
   at, as `log::set_max_level` does for a process; a thread starts at `LevelFilter::OFF`, so a
   thread that never set one logs nothing. A record above the level is never made, and `enabled`
   says so before a costly value is made. A `MaxLevel` shares one level between the control side,
   which sets it, and the audio threads, which read it once per block.
5. **A ring per logging thread.** `channel` makes a single-producer single-consumer ring of fixed
   capacity. `Sender::flush` moves the calling thread's records into it with a source and a base
   time; `Sender::try_send` sends one record. A full ring refuses the newest record and counts it;
   the sender never waits for room.
6. **The audio side never allocates, frees, locks or waits.** The macros, `log`, `set_max_level`,
   `Sender::flush`, `Sender::try_send` and `MaxLevel::get` take a bounded number of steps and
   allocate nothing; only `channel`, `MaxLevel::new` and `emit` allocate. A `Sender` and every
   `MaxLevel` are dropped on the control side, since a drop may free: in a debug build, dropping
   one inside a `RealtimeScope` panics.
7. **Every loss is counted.** `Receiver::lost` reads `Lost`: the records a thread logged past its
   capacity and the records a full ring refused, each once whatever its repeat count, cumulative,
   never reset by reading.
8. **The control side reads and emits.** `Receiver::try_recv` and `Receiver::try_iter` take records
   oldest first, as `std::sync::mpsc` does. `emit` sends a record as the `tracing` event its level's
   macro would have sent where the record was made: the record's own target, file and line, its
   message, its named values as fields, and `source`, `time`, `text` and `repeats` beside them. A
   subscriber filters it by its target and shows where it was made. The first record of each
   place in the code makes that place's `tracing` metadata, kept for the life of the process as a
   macro's is. The crate installs no subscriber: the app picks one.
9. **A caught panic is a record.** `Record::from_panic` turns the `PanicSite` that
   `tutti-rt-panic`'s hook records into an error record with the panic's location and message.

## Dependencies

[`rtrb`](https://docs.rs/rtrb) for the ring, [`tracing`](https://docs.rs/tracing) for the levels
and the events, `tutti-rt-metrics` for the count of losses, `tutti-rt-panic` for `PanicSite` and
`tutti-rt-scope` for `ControlDrop`.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
