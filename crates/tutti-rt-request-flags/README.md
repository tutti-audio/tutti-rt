# tutti-rt-request-flags

[![crates.io](https://img.shields.io/crates/v/tutti-rt-request-flags.svg)](https://crates.io/crates/tutti-rt-request-flags)
[![docs.rs](https://docs.rs/tutti-rt-request-flags/badge.svg)](https://docs.rs/tutti-rt-request-flags)
[![license](https://img.shields.io/crates/l/tutti-rt-request-flags.svg)](#license)

A set of up to 32 request flags that any thread raises and one thread takes. A plugin or driver calls you back from whatever thread it likes; the callback records that and returns, and your control thread acts on it later.

Reach for it when a callback must do nothing but note that something happened:

- Raising is a single wait-free `fetch_or`: no allocation, no lock.
- A request is a level, not a count: raising a flag twice before a take is one request.
- `take` returns and clears the whole set; no flag is lost and none is returned twice. When nothing is raised it is one load.

## Example

```rust
use std::sync::Arc;
use std::thread;

use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlag};

const RESTART: RequestFlag = RequestFlag::new(0).unwrap();
const LATENCY_CHANGED: RequestFlag = RequestFlag::new(1).unwrap();

let flags = Arc::new(AtomicRequestFlags::new());

// A plugin calls back from whatever thread it likes: raising is one wait-free write.
let callback = {
    let flags = Arc::clone(&flags);
    thread::spawn(move || {
        flags.raise(RESTART);
        flags.raise(LATENCY_CHANGED);
    })
};

// The control thread takes the whole set, here in a polling loop.
let (mut restart, mut latency) = (false, false);
while !(restart && latency) {
    let taken = flags.take();
    restart |= taken.contains(RESTART);
    latency |= taken.contains(LATENCY_CHANGED);
    thread::yield_now();
}
callback.join().unwrap();
assert!(flags.take().is_empty(), "each request is returned once");
```

See the [documentation](https://docs.rs/tutti-rt-request-flags) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
