# tutti-rt-main-thread

[![crates.io](https://img.shields.io/crates/v/tutti-rt-main-thread.svg)](https://crates.io/crates/tutti-rt-main-thread)
[![docs.rs](https://docs.rs/tutti-rt-main-thread/badge.svg)](https://docs.rs/tutti-rt-main-thread)
[![license](https://img.shields.io/crates/l/tutti-rt-main-thread.svg)](#license)

`MainThreadMarker`: proof, in the type system, that the holder is on the process's main thread (the thread the OS started the program on). Plugin formats, windowing toolkits and OS frameworks require some calls to run there; an entry that takes a `MainThreadMarker` by value cannot be called from anywhere else.

- The marker is `Copy`, zero-sized, `!Send` and `!Sync`, so a value exists only on the thread that made it.
- `MainThreadMarker::new` asks the OS (`pthread_main_np`, the thread group leader on Linux and Android, the primary thread's id on Windows) and is `None` on any other thread and on a target with no such query, the web included.
- `unsafe fn new_unchecked` is for a test harness or an embedder whose UI thread is not the OS's main thread.
- `marker.thread()` gives a `MainThreadId`, which is `Send` and `Sync`: a callback a C library runs on a thread of its own asks `id.is_current()` whether it is on the marker's thread, with no allocation, lock or system call.
- `MainThreadCell<T>` is a `Send` and `Sync` slot whose value only that thread can put in or take out: every other thread is refused. It never drops its value, so one still in it when the cell is dropped is leaked.
- `current_thread_id` (Unix and Windows) is a non-zero number naming the calling thread, with its top bit clear, read without allocating.

## Example

```rust
use tutti_rt_main_thread::MainThreadMarker;

// A doctest's `main` runs on the process's main thread.
let main = MainThreadMarker::new().expect("on the main thread");
fn needs_main_thread(_: MainThreadMarker) {}
needs_main_thread(main);
```

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
