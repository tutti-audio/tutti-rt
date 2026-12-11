//! A `loom` model of [`TaskGraph`]'s dispatch — the shipped code, whose
//! atomics are loom's under the flag (see the crate's `sync` module).
//!
//! ```text
//! cargo test -p tutti-rt-parallel --release --test task_graph_loom
//! ```
//!
//! Each task writes its own `loom::cell::UnsafeCell` after reading each of
//! its predecessors', so loom checks, over every interleaving of two
//! participants:
//!
//! - **a task runs after its predecessors, and sees their writes** (a read
//!   not ordered after the write is a causality violation);
//! - **every task runs exactly once per block** (asserted from the cells);
//! - **the caller sees every write once `work` returns** (it reads every
//!   cell afterwards). `the_caller_sees_every_task_through_the_sinks`
//!   checks this alone: its tasks read nothing, two of its five are sinks,
//!   and only the sinks are counted for termination, so a non-sink task's
//!   write reaches the caller only through the counter chain to a sink
//!   (the `TaskGraph` docs, "Ordering");
//! - **`begin` re-arms the counters**: a second block runs every task
//!   again;
//! - **a helper may leave early** (under loom its budget is a count: it
//!   leaves on its third wait with nothing to take, whatever the
//!   `BlockWaits`), and the caller still runs every task and sees every
//!   write.

#![cfg(loom)]

use std::sync::Arc;
use std::time::{Duration, Instant};

use loom::cell::UnsafeCell;
use loom::thread;
use tutti_rt_parallel::{BlockWaits, Participant, TaskGraph, TaskId};

struct Cells(Vec<UnsafeCell<u32>>);

// SAFETY (test): tasks touch cells only as the graph orders them, which is
// what loom checks.
unsafe impl Sync for Cells {}
unsafe impl Send for Cells {}

/// 0 → {1, 2} → 3.
const PREDS: [&[u32]; 4] = [&[], &[0], &[0], &[1, 2]];

fn run_task(cells: &Cells, t: TaskId, block: u32) {
    for &p in PREDS[t.index()] {
        // SAFETY (test): a shared read loom orders against the write.
        let v = cells.0[p as usize].with(|x| unsafe { *x });
        assert_eq!(v, block, "task {} ran before its predecessor {p}", t.get());
    }
    // SAFETY (test): the task's own cell.
    cells.0[t.index()].with_mut(|x| unsafe { *x += 1 });
}

/// A graph of `tasks` tasks over `edges`, each `(a, b)` running `b` after `a`.
fn graph(tasks: usize, edges: &[(u32, u32)]) -> TaskGraph {
    TaskGraph::new(
        tasks,
        edges.iter().map(|&(a, b)| (TaskId::new(a), TaskId::new(b))),
    )
    .expect("a valid graph")
}

#[test]
fn diamond_two_participants() {
    loom::model(|| {
        let mut g = graph(4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
        let cells = Arc::new(Cells((0..4).map(|_| UnsafeCell::new(0)).collect()));
        for block in 1..=2u32 {
            g.begin();
            let shared = Arc::new(g);
            let helper = {
                let (g, cells) = (Arc::clone(&shared), Arc::clone(&cells));
                thread::spawn(move || {
                    g.work(Participant::Helper(1), waits(), |t| {
                        run_task(&cells, t, block)
                    })
                })
            };
            shared.work(Participant::Caller, waits(), |t| run_task(&cells, t, block));
            assert!(shared.done());
            for c in &cells.0 {
                // SAFETY (test): after `work` returned on this participant.
                assert_eq!(c.with(|x| unsafe { *x }), block);
            }
            helper.join().unwrap();
            g = Arc::try_unwrap(shared).expect("the helper dropped its handle");
        }
    });
}

/// 0 → {1, 2}, 1 → {3, 4}, 2 → 3: two sinks (3 and 4), and tasks that read
/// nothing, so the only thing ordering a task's write before the caller's
/// read after `work` is the termination count.
const SINKS_EDGES: [(u32, u32); 5] = [(0, 1), (0, 2), (1, 3), (1, 4), (2, 3)];

#[test]
fn the_caller_sees_every_task_through_the_sinks() {
    loom::model(|| {
        let mut g = graph(5, &SINKS_EDGES);
        let cells = Arc::new(Cells((0..5).map(|_| UnsafeCell::new(0)).collect()));
        g.begin();
        let g = Arc::new(g);
        let write = |cells: &Cells, t: TaskId| {
            // SAFETY (test): the task's own cell.
            cells.0[t.index()].with_mut(|x| unsafe { *x += 1 });
        };
        let helper = {
            let (g, cells) = (Arc::clone(&g), Arc::clone(&cells));
            thread::spawn(move || g.work(Participant::Helper(1), waits(), |t| write(&cells, t)))
        };
        g.work(Participant::Caller, waits(), |t| write(&cells, t));
        assert!(g.done());
        for (t, c) in cells.0.iter().enumerate() {
            // SAFETY (test): after `work` returned on this participant.
            assert_eq!(c.with(|x| unsafe { *x }), 1, "task {t}");
        }
        helper.join().unwrap();
    });
}

/// The default budgets, by a clock that reads the time since its first read.
fn waits() -> BlockWaits {
    fn since_start() -> Duration {
        static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        START.get_or_init(Instant::now).elapsed()
    }
    BlockWaits::new(since_start)
}
