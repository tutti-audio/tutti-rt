# tutti-rt

Small crates for code that runs on an audio thread, which must never wait, allocate or lock. Each crate does one thing and is published on its own; [tutti](https://github.com/tutti-audio/tutti) composes them.

## Crates

| Crate | What it is |
|---|---|
| `tutti-rt-scope` | `RtScope`, the region where the audio thread must not allocate, lock or wait; `ControlDrop`; the `rtsan` feature. |
| `tutti-rt-seq` | Sequence locks: `SeqWriter`/`SeqReader`, `BlockSeq`, `seq_slots`, `Generation`. |
| `tutti-rt-claim` | `AudioThreadCell`, `SplitMut`/`SplitRw`/`ClaimTable`, `Claim`. |
| `tutti-rt-atomic-cell` | `AtomicCell<T>` and `AtomicWord` (with `#[derive(AtomicWord)]`, from `tutti-rt-atomic-cell-derive`). |
| `tutti-rt-handoff` | One value lent to the audio thread and recalled. |
| `tutti-rt-parallel` | `TaskGraph`, `JobGate`, `BlockWaits`: one block's work across threads. |
| `tutti-rt-parker` | `parker()`: wake a parked thread without the waker waiting. |
| `tutti-rt-bells` | `Bells`: an audio thread's ring carried to a future's waker. |
| `tutti-rt-gauge` | `Gauge`, `Counter`, `Tally`: readings the audio thread writes. |
| `tutti-rt-panic` | `PanicTally` and `Fuse`: a foreign callback run under a panic guard. |
| `tutti-rt-fault-latch` | `FaultLatch`: a producer's stop, read after its last items. |
| `tutti-rt-request-flags` | `AtomicRequestFlags`: requests raised on any thread, taken on one. |
| `tutti-rt-id` | `Mint` and `#[derive(Id)]` (from `tutti-rt-id-derive`). |
| `tutti-rt-capped-vec` | `CappedVec`: a heap vector whose capacity is fixed when it is built. |

Established crates cover the rest: `rtrb` for a one-producer ring, `crossbeam-queue`'s
`ArrayQueue`, `arrayvec`, `sync_wrapper`, `parking_lot` or std for locks, and `arc-lend`
for publishing non-scalar state.

The decisions behind the split, and what tutti changes when it adopts these crates, are in [docs/decisions.md](docs/decisions.md).
