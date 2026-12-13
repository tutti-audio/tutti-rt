# tutti-rt-parallel

[![crates.io](https://img.shields.io/crates/v/tutti-rt-parallel.svg)](https://crates.io/crates/tutti-rt-parallel)
[![docs.rs](https://docs.rs/tutti-rt-parallel/badge.svg)](https://docs.rs/tutti-rt-parallel)
[![license](https://img.shields.io/crates/l/tutti-rt-parallel.svg)](#license)

Runs one block of audio work across several threads, with the audio thread taking part and never waiting on a lock: a task graph that any number of participants work through, and a gate that lends a job to helper threads.

Reach for it to spread the independent parts of one audio block over a pool of helper threads while the audio thread (the thread a sound driver calls to fill each buffer) never allocates, locks or waits on a lock.

- `TaskGraph` is a DAG of tasks. Each runs exactly once per block, after all its predecessors, whichever participants run it; a cycle is refused when the graph is built.
- `JobGate` lends a borrowed job to helpers for one call, and does not return until none is inside it.
- `BlockWaits` sets how long the audio thread and a helper spin before giving way, by a clock you provide.
- The crate starts no thread and reads no clock of its own.

## Example

```rust
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tutti_rt_parallel::{BlockWaits, Participant, TaskGraph, TaskId};

fn since_start() -> Duration {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed()
}

// A diamond: task 0, then 1 and 2, then 3.
let edges = [(0, 1), (0, 2), (1, 3), (2, 3)];
let mut graph =
    TaskGraph::new(4, edges.map(|(a, b)| (TaskId::new(a), TaskId::new(b)))).expect("no cycle");
let ran: [AtomicU32; 4] = Default::default();
let run = |task: TaskId| {
    if task.index() == 3 {
        // Both predecessors have run by now.
        assert_eq!(ran[1].load(Ordering::Acquire), 1);
        assert_eq!(ran[2].load(Ordering::Acquire), 1);
    }
    ran[task.index()].fetch_add(1, Ordering::Release);
};

graph.begin();
let graph = &graph;
std::thread::scope(|scope| {
    // A pool's helper and the audio thread work the same block.
    scope.spawn(|| graph.work(Participant::Helper(1), BlockWaits::new(since_start), run));
    graph.work(Participant::Caller, BlockWaits::new(since_start), run);
});

assert!(graph.done());
assert!(ran.iter().all(|n| n.load(Ordering::Acquire) == 1), "each task ran once");
```

See the [documentation](https://docs.rs/tutti-rt-parallel) for the full API and its guarantees.

Part of [tutti-rt](https://github.com/tutti-audio/tutti-rt): small crates for code that runs
on an audio thread.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion
in this crate by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
