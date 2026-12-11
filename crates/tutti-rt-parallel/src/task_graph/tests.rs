use super::*;
use crate::spin::tests::{step_clock, waits};

/// A graph of `tasks` tasks over `edges`, each `(a, b)` running `b` after `a`.
fn graph(tasks: usize, edges: &[(u32, u32)]) -> TaskGraph {
    TaskGraph::new(
        tasks,
        edges.iter().map(|&(a, b)| (TaskId::new(a), TaskId::new(b))),
    )
    .expect("a valid graph")
}

/// A diamond with a tail: 0 → {1, 2} → 3 → 4.
fn diamond() -> TaskGraph {
    graph(5, &[(0, 1), (0, 2), (1, 3), (2, 3), (3, 4)])
}

/// One participant runs every task once, in a topological order, block
/// after block (`begin` re-arms the counters).
#[test]
fn one_participant_runs_every_task_in_order() {
    let mut g = diamond();
    for _ in 0..3 {
        g.begin();
        let mut order = Vec::new();
        // A watchdog aborts a block that cannot finish, so a broken
        // reset fails here rather than hanging the run.
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|s| {
            let g = &g;
            s.spawn(move || {
                if done_rx
                    .recv_timeout(std::time::Duration::from_secs(10))
                    .is_err()
                {
                    g.abort();
                }
            });
            g.work(Participant::Caller, waits(), |t| order.push(t));
            let _ = done_tx.send(());
        });
        assert!(g.done(), "the block finished: {order:?}");
        let pos = |t: u32| order.iter().position(|&x| x.get() == t).expect("ran");
        assert_eq!(order.len(), 5, "{order:?}");
        assert!(pos(0) < pos(1) && pos(0) < pos(2));
        assert!(pos(1) < pos(3) && pos(2) < pos(3) && pos(3) < pos(4));
    }
}

/// Several threads run every task exactly once, each after its
/// predecessors, over many blocks of a wide graph.
#[test]
fn threads_run_every_task_once() {
    use std::sync::atomic::AtomicU64;
    // 0 → 1..=32 → 33.
    let n = 34u32;
    let edges: Vec<(u32, u32)> = (1..=32).flat_map(|m| [(0, m), (m, 33)]).collect();
    let mut g = graph(n as usize, &edges);
    for _ in 0..if cfg!(miri) { 4 } else { 200 } {
        g.begin();
        let runs: Vec<AtomicU64> = (0..n).map(|_| AtomicU64::new(0)).collect();
        let seen_all_middle = AtomicU64::new(0);
        // A watchdog aborts a block that cannot finish, so a broken reset
        // fails the assertions below rather than hanging the run.
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|s| {
            s.spawn({
                let g = &g;
                move || {
                    if done_rx
                        .recv_timeout(std::time::Duration::from_secs(10))
                        .is_err()
                    {
                        g.abort();
                    }
                }
            });
            let workers: Vec<_> = (0..4)
                .map(|w| {
                    let (g, runs, seen) = (&g, &runs, &seen_all_middle);
                    s.spawn(move || {
                        let who = if w == 0 {
                            Participant::Caller
                        } else {
                            Participant::Helper(w)
                        };
                        g.work(who, waits(), |t| {
                            if t.get() == 33 {
                                let done = (1..=32)
                                    .filter(|&m| {
                                        runs[m].load(std::sync::atomic::Ordering::Relaxed) == 1
                                    })
                                    .count();
                                seen.store(done as u64, std::sync::atomic::Ordering::Relaxed);
                            }
                            runs[t.index()].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        });
                    })
                })
                .collect();
            for worker in workers {
                worker.join().expect("a worker");
            }
            let _ = done_tx.send(());
        });
        assert!(
            runs.iter()
                .all(|r| r.load(std::sync::atomic::Ordering::Relaxed) == 1)
        );
        assert_eq!(
            seen_all_middle.load(std::sync::atomic::Ordering::Relaxed),
            32
        );
    }
}

/// A helper with nothing to take leaves the block after its spin budget,
/// while the caller is still inside a task: the caller never waits for a
/// helper that has nothing to do (so never for one the OS descheduled
/// while it yielded).
#[test]
fn an_idle_helper_leaves_the_block() {
    use std::sync::mpsc;
    use std::time::Duration;
    // 0 → 1: while the caller runs 0, nothing is ready.
    let mut g = graph(2, &[(0, 1)]);
    g.begin();
    let g = &g;
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let (left_tx, left_rx) = mpsc::channel();
    let helper_ran = std::thread::scope(|s| {
        let helper = s.spawn(move || {
            go_rx.recv().unwrap();
            let mut n = 0;
            g.work(Participant::Helper(1), waits(), |_| n += 1);
            left_tx.send(g.done()).unwrap();
            n
        });
        g.work(Participant::Caller, waits(), |t| {
            if t.get() != 0 {
                return;
            }
            go_tx.send(()).unwrap();
            let Ok(done) = left_rx.recv_timeout(Duration::from_secs(10)) else {
                // Let the helper out, so the failure is a failure and
                // not a hang.
                g.abort();
                panic!("the helper stayed while the caller held task 0");
            };
            assert!(!done, "it left before the block was done");
        });
        helper.join().unwrap()
    });
    assert!(g.done());
    assert_eq!(helper_ran, 0, "nothing was ready while it waited");
}

/// A helper spins for the budget it is given, not the default: with a
/// budget of an hour and its clock stepping the default budget per read,
/// it stays in the block while the caller holds task 0 for 50 ms, and
/// leaves only once the block is done. (A helper descheduled for those
/// 50 ms would pass this either way; it cannot fail spuriously.)
#[test]
fn a_helper_spins_for_the_pools_budget() {
    use std::sync::mpsc;
    use std::time::Duration;
    let waits = waits().helper_leave_after(Duration::from_secs(3600));
    // 0 → 1: while the caller runs 0, nothing is ready.
    let mut g = graph(2, &[(0, 1)]);
    g.begin();
    let g = &g;
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let (left_tx, left_rx) = mpsc::channel();
    std::thread::scope(|s| {
        s.spawn(move || {
            go_rx.recv().unwrap();
            step_clock(crate::spin::tests::waits().helper_leave_after);
            g.work(Participant::Helper(1), waits, |_| {});
            left_tx.send(g.done()).unwrap();
        });
        g.work(Participant::Caller, waits, |t| {
            if t.get() != 0 {
                return;
            }
            go_tx.send(()).unwrap();
            if let Ok(done) = left_rx.recv_timeout(Duration::from_millis(50)) {
                assert!(done, "the helper left with the block not done");
            }
        });
    });
    assert!(g.done());
}

/// Every task a helper finishes, sink or not, moves its completion
/// counter (slot `i % PROGRESS_SLOTS` for helper `i`), and the caller's
/// own tasks touch no counter: what the waiting caller reads as
/// progress, since `remaining` moves only for sinks.
#[test]
fn a_helpers_every_task_moves_its_completion_counter() {
    let slot = |g: &TaskGraph, i: usize| g.progress[i].0.load(Ordering::Relaxed);
    let mut g = diamond();
    g.begin();
    g.work(Participant::Helper(PROGRESS_SLOTS + 1), waits(), |_| {});
    assert!(g.done());
    assert_eq!(slot(&g, 1), 5, "five tasks, one of them a sink");
    g.begin();
    g.work(Participant::Caller, waits(), |_| {});
    assert!((0..PROGRESS_SLOTS).all(|i| slot(&g, i) == if i == 1 { 5 } else { 0 }));
}

/// An abort makes every participant leave with work pending.
#[test]
fn an_abort_ends_the_block() {
    let mut g = diamond();
    g.begin();
    let mut ran = 0;
    g.work(Participant::Caller, waits(), |_| {
        ran += 1;
        g.abort();
    });
    assert_eq!(ran, 1);
    assert!(!g.done());
    g.begin();
    assert!(!g.is_aborted());
    let mut ran = 0;
    g.work(Participant::Caller, waits(), |_| ran += 1);
    assert_eq!(ran, 5);
}

/// **A task that panics on a helper ends the block for the caller.** Tasks 0
/// and 1 both precede sink 2. Every task a helper takes panics; the caller
/// runs a task only after the helper has begun one, so task 2 is never
/// reachable and the caller would wait on `remaining` forever without the
/// unwind abort. The caller's `work` returns with the block aborted and not
/// done; the helper's thread ends in the panic. The watchdog only guards a
/// hang: it fires after a generous bound and the test asserts it did not.
#[test]
fn a_panicking_helper_task_ends_the_block_for_the_caller() {
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc;
    use std::time::Duration;
    let mut g = graph(3, &[(0, 2), (1, 2)]);
    g.begin();
    let g = &g;
    let helper_began = AtomicBool::new(false);
    let timed_out = AtomicBool::new(false);
    let timed_out = &timed_out;
    let (done_tx, done_rx) = mpsc::channel::<()>();
    std::thread::scope(|s| {
        s.spawn(move || {
            if done_rx.recv_timeout(Duration::from_secs(10)).is_err() {
                timed_out.store(true, Ordering::Relaxed);
                g.abort();
            }
        });
        let helper = s.spawn(|| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                g.work(Participant::Helper(1), waits(), |_| {
                    helper_began.store(true, Ordering::Release);
                    panic!("a task failed");
                });
            }))
        });
        g.work(Participant::Caller, waits(), |_| {
            // Hold the caller inside its task until the helper's has begun,
            // so the helper's panic is what stops the block.
            while !helper_began.load(Ordering::Acquire) && !g.is_aborted() {
                std::thread::yield_now();
            }
        });
        let _ = done_tx.send(());
        assert!(helper.join().expect("joined").is_err(), "the panic unwound");
    });
    assert!(!timed_out.load(Ordering::Relaxed), "the caller hung");
    assert!(g.is_aborted());
    assert!(!g.done(), "the sink never ran");
}

/// **A task that panics on the caller propagates out of `work` and aborts the
/// block**, so a helper still inside leaves.
#[test]
fn a_panicking_caller_task_aborts_the_block() {
    let mut g = diamond();
    g.begin();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        g.work(Participant::Caller, waits(), |_| panic!("a task failed"));
    }));
    assert!(r.is_err());
    assert!(g.is_aborted());
    assert!(!g.done());
}

/// Refusals, each by its own error.
fn refuse(tasks: usize, edges: &[(u32, u32)]) -> TaskGraphError {
    TaskGraph::new(
        tasks,
        edges.iter().map(|&(a, b)| (TaskId::new(a), TaskId::new(b))),
    )
    .expect_err("refused")
}

/// A cyclic graph is refused: its tasks would wait on each other forever.
#[test]
fn a_cycle_is_refused() {
    // 0 → 1 → 2 → 1.
    assert_eq!(refuse(3, &[(0, 1), (1, 2), (2, 1)]), TaskGraphError::Cycle);
    assert_eq!(refuse(1, &[(0, 0)]), TaskGraphError::Cycle, "a self edge");
}

/// An edge naming a task the graph does not have is refused, with the task.
#[test]
fn an_edge_out_of_range_is_refused() {
    let out = TaskGraphError::TaskOutOfRange {
        task: TaskId::new(2),
        tasks: 2,
    };
    assert_eq!(refuse(2, &[(0, 2)]), out);
    assert_eq!(refuse(2, &[(2, 0)]), out);
}

/// More tasks than the ready list's sentinel leaves room for are refused
/// before anything is allocated for them.
#[test]
fn too_many_tasks_are_refused() {
    let tasks = u32::MAX as usize;
    assert_eq!(refuse(tasks, &[]), TaskGraphError::TooManyTasks { tasks });
}

/// An edge count past `u32` is refused from the iterator's size hint, with
/// no pass over the edges.
#[test]
fn too_many_edges_are_refused() {
    let edge = (TaskId::new(0), TaskId::new(1));
    let edges = std::iter::repeat_n(edge, u32::MAX as usize + 1);
    assert_eq!(
        TaskGraph::new(2, edges).expect_err("refused"),
        TaskGraphError::TooManyEdges
    );
}

/// A task's successors keep the order of their edges, and a repeated edge
/// counts twice: the first successor to become ready runs inline, so the
/// order is the one tasks run in on a lone participant.
#[test]
fn successors_keep_the_order_of_their_edges() {
    let mut g = graph(4, &[(0, 3), (0, 1), (0, 2), (0, 1)]);
    g.begin();
    let mut order = Vec::new();
    g.work(Participant::Caller, waits(), |t| order.push(t.get()));
    assert_eq!(order, [0, 3, 2, 1]);
    assert!(g.done());
}

/// **`begin` re-arms every counter.** A lone helper with a short budget runs
/// block after block: a counter left at its last value (zero) readies no
/// successor, the helper finds nothing to take and leaves, and the block is
/// short of tasks. A helper never leaves a healthy block here (the next task
/// is always ready), so this takes milliseconds either way.
#[test]
fn begin_re_arms_the_counters_for_the_next_block() {
    let waits = waits().helper_leave_after(std::time::Duration::from_millis(5));
    let mut g = diamond();
    for block in 0..3 {
        g.begin();
        let mut order = Vec::new();
        g.work(Participant::Helper(1), waits, |t| order.push(t));
        assert_eq!(order.len(), 5, "block {block}: {order:?}");
        assert!(g.done(), "block {block} finished");
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod yields;
