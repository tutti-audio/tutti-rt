//! The audio thread's side of a parallel block inside an `RtScope`: under the
//! scope's `rtsan` feature, RealtimeSanitizer aborts if any of these calls
//! allocates, frees, locks or waits. The helpers run outside a scope, as a
//! pool's threads do.

#![cfg(not(loom))]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use tutti_rt_parallel::{BlockWaits, JobGate, Participant, Served, TaskGraph, TaskId};
use tutti_rt_scope::RtScope;

fn waits() -> BlockWaits {
    fn since_start() -> Duration {
        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed()
    }
    BlockWaits::new(since_start)
}

/// A graph of `tasks` tasks over `edges`, each `(a, b)` running `b` after `a`.
fn graph(tasks: usize, edges: &[(u32, u32)]) -> TaskGraph {
    TaskGraph::new(
        tasks,
        edges.iter().map(|&(a, b)| (TaskId::new(a), TaskId::new(b))),
    )
    .expect("a valid graph")
}

/// A diamond `0 → {1, 2} → 3` run as one block by the caller inside a scope
/// and one helper: every task runs once, and the block is done.
#[test]
fn the_caller_runs_a_block_inside_a_scope() {
    let ran: [AtomicU32; 4] = Default::default();
    let mut g = graph(4, &[(0, 1), (0, 2), (1, 3), (2, 3)]);
    for _ in 0..3 {
        g.begin();
        let g = &g;
        let ran = &ran;
        std::thread::scope(|s| {
            s.spawn(|| {
                g.work(Participant::Helper(1), waits(), |t| {
                    ran[t.index()].fetch_add(1, Ordering::Relaxed);
                });
            });
            let _block = RtScope::enter();
            g.work(Participant::Caller, waits(), |t| {
                ran[t.index()].fetch_add(1, Ordering::Relaxed);
            });
        });
        assert!(g.done());
    }
    for (t, n) in ran.iter().enumerate() {
        assert_eq!(n.load(Ordering::Relaxed), 3, "task {t} ran once a block");
    }
}

/// A job lent through the gate by the caller inside a scope: the caller runs
/// its share, and `run` returns once no helper is inside.
#[test]
fn the_caller_runs_a_job_inside_a_scope() {
    let gate = JobGate::new(2, waits());
    let stop = AtomicBool::new(false);
    let hits = AtomicU32::new(0);
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut served = Served::default();
            while !stop.load(Ordering::Acquire) {
                gate.help(&mut served);
                std::hint::spin_loop();
            }
        });
        for _ in 0..3 {
            let _block = RtScope::enter();
            assert!(gate.run(
                &|_| {
                    hits.fetch_add(1, Ordering::Relaxed);
                },
                || {},
            ));
        }
        stop.store(true, Ordering::Release);
    });
    assert!(
        hits.load(Ordering::Relaxed) >= 3,
        "the caller ran its share"
    );
}
