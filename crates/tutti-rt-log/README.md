# tutti-rt-log

Logging from an audio thread, as values. The audio thread never calls a logger, since a subscriber
may allocate, lock or write a file. It makes a fixed-size `Record` and sends it through a ring, and
a control thread reads the records back. The crate logs nothing itself: what becomes of a record is
the app's choice.

There are two ways in, one ring type and one `Receiver` out:

- **Code that logs about itself**, on a thread whose owner flushes after each call: the macros of
  `log` and `tracing`, below.
- **A foreign callback with text of its own, from any thread**, such as a plug-in's log function:
  `Sender::try_send_text`, [further down](#a-foreign-callback-with-text-of-its-own).

```rust
use tutti_rt_log::{LevelFilter, MaxLevel};

// Made on the control side: the shared level, and a ring for one audio thread.
let max_level = MaxLevel::new(LevelFilter::WARN);
let (sender, receiver) = tutti_rt_log::channel(256);

// On the audio thread, each block: read the level once.
tutti_rt_log::set_max_level(max_level.get());

// Anywhere on that thread, as with `tracing`: named values, then a literal message.
for _ in 0..3 {
    tutti_rt_log::warn!(channel = 1u32, "a sample was not finite");
}
tutti_rt_log::debug!("below the level, so never made");

// After a call: move the thread's records into the ring, naming who logged them and when.
sender.flush(7, 1024);

// On the control side: read the records.
let record = receiver.try_recv().unwrap();
assert_eq!((record.source(), record.time(), record.repeats()), (7, 1024, 2));
assert_eq!(record.target(), module_path!());
assert_eq!(record.to_string(), "a sample was not finite channel=1 (repeated 2 more times)");
assert!(receiver.try_recv().is_err());
```

## A foreign callback with text of its own

A source makes one ring, on the control side, with its own severity type and the most bytes a
message may hold. Its callback sends from whatever thread it is called on:

```rust
use tutti_rt_log::{Record, TrySendTextError, channel};

/// The format's own severities: not folded into `Level`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Severity {
    Error,
    Fatal,
    HostMisbehaving,
}

// Made with the plug-in: 256 messages of up to 1024 bytes, all allocated here.
let (sender, receiver) = channel::<Severity, 1024>(256);

// In the callback, on any thread; `sender` is `Sync`, and a clone sends into the same ring.
let record = Record::new_sized(Severity::Fatal, "my_host::plugin", "plugin log").with_source(3);
sender.try_send_text(record, "out of voices").unwrap();
let too_long = "x".repeat(1025);
assert!(matches!(
    sender.try_send_text(record, &too_long),
    Err(TrySendTextError::TooLong(_))
));

// On the control side.
let got = receiver.try_recv().unwrap();
assert_eq!((got.severity(), got.text()), (Severity::Fatal, Some("out of voices")));
assert_eq!(receiver.lost().too_long, 1);
```

A record is `TEXT` bytes and about two hundred more, so the ring above holds about 300 KiB.

## Properties

1. **The macros of `tracing`, without formatting.** `error!`, `warn!`, `info!`, `debug!`, `trace!`
   and `event!` take `name = value` pairs, then a string literal: `warn!(channel = ch, "message")`,
   or `warn!(target: "my_synth", "message")`. Without a target, the target is the calling module's
   path, and the location is the call site. A message is never formatted; a value is anything
   that converts into a `Value` (a primitive integer, float or `bool`), under an identifier name.
   More than `MAX_FIELDS` values does not build. Call the macros by path (`tutti_rt_log::warn!`)
   in a module that also imports `log` or `tracing`.
2. **A record is fixed-size and `Copy`.** It holds a severity, a target and a message
   (`&'static str`s), its `Location`, up to `MAX_FIELDS` named values, up to `TEXT` bytes of copied
   text, a source and a time (numbers the sender chooses) and a repeat count. The severity is the
   producer's type `S`, a `Level` by default, so a source with severities of its own loses none.
   `TEXT` is `TEXT_CAPACITY` by default; `Record::new_sized` makes a record with another, set by
   the type of the ring it goes into. `Record::with_text` cuts at a `char` boundary; `log` logs a
   record made by hand.
3. **Each thread holds its own records.** A thread holds `BATCH_CAPACITY` distinct records between
   two flushes. A record that repeats one it holds (same level, target, message, location and
   values, no text) adds to that one's count; a distinct record past the capacity is counted lost.
   The holder is a const-initialised thread local with no destructor.
4. **Each thread has its own level.** `set_max_level` sets the most verbose level the thread logs
   at, as `log::set_max_level` does for a process; a thread starts at `LevelFilter::OFF`, so a
   thread that never set one logs nothing. A record above the level is never made, and `enabled`
   says so before a costly value is made. A `MaxLevel` shares one level between the control side,
   which sets it, and the audio threads, which read it once per block.
5. **A bounded multi-producer ring.** `channel` allocates a ring of a fixed number of records. A
   `Sender` is `Sync` and `Clone`: any number of threads send into one ring, and one `Receiver`
   reads it. `Sender::flush` moves the calling thread's records into it with a source and a base
   time; `Sender::try_send` sends one record; `Sender::try_send_text` sends one with text, whole or
   not at all (`Sender::count_too_long` counts one the caller measured itself). A full ring refuses the newest record and gives it back; the sender never waits for
   room. One thread's records arrive in the order it sent them.
6. **The audio side never allocates, frees or locks.** The macros, `log`, `set_max_level`,
   `Sender::flush`, `Sender::try_send`, `Sender::try_send_text` and `MaxLevel::get` allocate
   nothing; only `channel` and `MaxLevel::new` allocate. No call waits for room. Threads that meet
   on the same slot of a ring retry until the other has finished its copy (`crossbeam_queue`'s
   `ArrayQueue` yields while it does), so with several threads on one ring a send is lock-free,
   not wait-free. A `Sender` and every `MaxLevel` are dropped on the control side, since a drop may
   free: in a debug build, dropping one inside a `RealtimeScope` panics.
7. **Every loss is counted.** `Receiver::lost` reads `Lost`: the records a thread logged past its
   capacity, the records a full ring refused and the texts refused as too long, each once whatever
   its repeat count, cumulative, never reset by reading.
8. **The control side reads values.** `Receiver::try_recv` and `Receiver::try_iter` take records
   oldest first, as `std::sync::mpsc` does, and tell a ring that is empty from one whose every
   sender is gone. The crate never calls a logger and installs no
   subscriber. An app that wants `tracing` events writes the loop at its own edge (below).
9. **A caught panic is a record.** `Record::from_panic` turns the `PanicSite` that
   `tutti-rt-panic`'s hook records into an error record with the panic's location and message.

## Records as `tracing` events

`tracing`'s macros take a constant level and target, so the app's loop picks the level with a
`match` and sends the record's target as a field:

```rust,ignore
for record in receiver.try_iter() {
    macro_rules! send {
        ($level:ident) => {
            tracing::event!(
                tracing::Level::$level,
                from = record.target(),
                source = record.source(),
                time = record.time(),
                "{record}"
            )
        };
    }
    match record.severity() {
        tracing::Level::ERROR => send!(ERROR),
        tracing::Level::WARN => send!(WARN),
        tracing::Level::INFO => send!(INFO),
        tracing::Level::DEBUG => send!(DEBUG),
        tracing::Level::TRACE => send!(TRACE),
    }
}
```

## Dependencies

[`crossbeam-queue`](https://docs.rs/crossbeam-queue) for the ring,
[`tracing-core`](https://docs.rs/tracing-core) for
`Level` and `LevelFilter` (the types `tracing` re-exports), `tutti-rt-metrics` for the count of
losses, `tutti-rt-panic` for `PanicSite` and
`tutti-rt-scope` for `ControlDrop`.

It needs native 64-bit atomics and refuses to build for a target without them.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
