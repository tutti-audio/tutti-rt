use std::sync::Arc;
use std::sync::atomic::AtomicUsize;

use super::*;
use crate::spin::tests::waits;

/// Helpers join with distinct indices, and `run` returns only once they
/// have left.
#[test]
fn helpers_join_and_the_caller_waits_for_them() {
    let gate = Arc::new(JobGate::new(3, waits()));
    let stop = Arc::new(AtomicBool::new(false));
    let helpers: Vec<_> = (0..2)
        .map(|_| {
            let (gate, stop) = (Arc::clone(&gate), Arc::clone(&stop));
            std::thread::spawn(move || {
                let mut served = Served::default();
                while !stop.load(Ordering::Relaxed) {
                    gate.help(&mut served);
                    std::hint::spin_loop();
                }
            })
        })
        .collect();
    for _ in 0..if cfg!(miri) { 4 } else { 200 } {
        let hits = AtomicUsize::new(0);
        let mask = AtomicUsize::new(0);
        let joined = gate.run(
            &|who| {
                mask.fetch_or(1 << who.index(), Ordering::Relaxed);
                // Hold the caller long enough for helpers to join.
                if who == Participant::Caller {
                    for _ in 0..if cfg!(miri) { 20 } else { 2_000 } {
                        std::hint::spin_loop();
                    }
                }
                hits.fetch_add(1, Ordering::Relaxed);
            },
            || {},
        );
        assert!(joined);
        let m = mask.load(Ordering::Relaxed);
        assert_eq!(hits.load(Ordering::Relaxed), m.count_ones() as usize);
        assert!(m & 1 == 1 && m < 8);
    }
    stop.store(true, Ordering::Relaxed);
    for h in helpers {
        h.join().expect("helper");
    }
}

/// A call from inside a job runs alone rather than waiting on itself.
#[test]
fn a_nested_call_runs_alone() {
    let gate = JobGate::new(2, waits());
    let inner = AtomicUsize::new(0);
    assert!(gate.run(
        &|_| {
            assert!(!gate.run(
                &|who| {
                    inner.fetch_add(1 + who.index(), Ordering::Relaxed);
                },
                || {}
            ));
        },
        || {}
    ));
    assert_eq!(inner.load(Ordering::Relaxed), 1);
}

/// A busy gate refuses `try_run` without calling the job, and a free
/// one runs it.
#[test]
fn try_run_on_a_busy_gate_runs_nothing() {
    let gate = JobGate::new(2, waits());
    let inner = AtomicUsize::new(0);
    assert!(gate.try_run(
        &|_| {
            assert!(!gate.try_run(
                &|_| {
                    inner.fetch_add(1, Ordering::Relaxed);
                },
                || {}
            ));
        },
        || {}
    ));
    assert_eq!(inner.load(Ordering::Relaxed), 0);
    assert!(gate.try_run(
        &|_| {
            inner.fetch_add(1, Ordering::Relaxed);
        },
        || {}
    ));
    assert_eq!(inner.load(Ordering::Relaxed), 1);
}

/// A panicking job still closes the gate, so the next call can run.
#[test]
fn a_panicking_job_closes_the_gate() {
    let gate = JobGate::new(2, waits());
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        gate.run(&|_| panic!("boom"), || {});
    }));
    assert!(r.is_err());
    assert!(gate.run(&|_| {}, || {}));
}

/// **`run` returns only after a helper inside the job has left it.** The
/// helper stays in the job until the caller has closed the gate, which the
/// close does before it waits, then records that it left. Every wait is
/// bounded, so a failure is an assertion rather than a hang. A close that did
/// not wait for the helper is caught with high probability, not
/// deterministically.
#[test]
fn run_waits_for_a_helper_still_inside() {
    use std::time::Duration;
    use std::time::Instant;
    let gate = JobGate::new(2, waits());
    let inside = AtomicBool::new(false);
    let left = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut served = Served::default();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !gate.help(&mut served) && Instant::now() < deadline {
                std::hint::spin_loop();
            }
        });
        let joined = gate.run(
            &|who| {
                if who == Participant::Caller {
                    // Hold the caller until the helper is inside.
                    let deadline = Instant::now() + Duration::from_secs(10);
                    while !inside.load(Ordering::Acquire) && Instant::now() < deadline {
                        std::thread::yield_now();
                    }
                } else {
                    inside.store(true, Ordering::Release);
                    let deadline = Instant::now() + Duration::from_secs(10);
                    while gate.state.load(Ordering::Acquire) & 1 == 1 && Instant::now() < deadline {
                        std::thread::yield_now();
                    }
                    left.store(true, Ordering::Release);
                }
            },
            || {},
        );
        assert!(joined);
        assert!(inside.load(Ordering::Acquire), "the helper joined");
        assert!(
            left.load(Ordering::Acquire),
            "run returned while the helper was still inside the job"
        );
    });
}

/// **A panic in the caller's `job(0)` does not unwind `run` past a helper
/// still inside the job.** The caller's share panics once the helper is
/// inside. The helper stays in the job until the gate is closed (the unwind
/// has reached `Close`), then yields a long while before it records that it
/// left. A `Close` that stopped waiting for `entered == 0` lets the panic
/// reach the `catch_unwind` while the helper has not yet recorded: caught
/// with high probability, not deterministically. Every wait is bounded, so a
/// failure is an assertion rather than a hang.
#[test]
fn a_panicking_caller_share_waits_for_a_helper_still_inside() {
    use std::time::{Duration, Instant};
    let gate = JobGate::new(2, waits());
    let inside = AtomicBool::new(false);
    let left = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut served = Served::default();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !gate.help(&mut served) && Instant::now() < deadline {
                std::hint::spin_loop();
            }
        });
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            gate.run(
                &|who| {
                    let deadline = Instant::now() + Duration::from_secs(10);
                    if who == Participant::Caller {
                        while !inside.load(Ordering::Acquire) && Instant::now() < deadline {
                            std::thread::yield_now();
                        }
                        panic!("the caller's share failed");
                    }
                    inside.store(true, Ordering::Release);
                    while gate.state.load(Ordering::Acquire) & 1 == 1 && Instant::now() < deadline {
                        std::thread::yield_now();
                    }
                    for _ in 0..if cfg!(miri) { 50 } else { 20_000 } {
                        std::thread::yield_now();
                    }
                    left.store(true, Ordering::Release);
                },
                || {},
            )
        }));
        assert!(r.is_err(), "the caller's panic propagated");
        assert!(inside.load(Ordering::Acquire), "the helper joined");
        assert!(
            left.load(Ordering::Acquire),
            "run unwound while the helper was still inside the job"
        );
    });
}

/// **A helper whose job panics still leaves**: `Leave` runs on unwind, so
/// `entered` returns to zero and the caller's `run` returns instead of
/// waiting for it. `run` is on a detached thread under a generous bound, so
/// a missing `Leave` fails the test rather than hanging it.
#[test]
fn a_panicking_helper_job_still_leaves() {
    use std::sync::mpsc;
    use std::time::Duration;
    let gate = Arc::new(JobGate::new(2, waits()));
    let inside = Arc::new(AtomicBool::new(false));
    let (done_tx, done_rx) = mpsc::channel();
    {
        let (gate, inside) = (Arc::clone(&gate), Arc::clone(&inside));
        std::thread::spawn(move || {
            // The caller's share waits for the helper to be inside, so the
            // helper is counted in `entered` when `Close` waits.
            gate.run(
                &|who| {
                    if who == Participant::Caller {
                        while !inside.load(Ordering::Acquire) {
                            std::thread::yield_now();
                        }
                    } else {
                        inside.store(true, Ordering::Release);
                        panic!("the helper's share failed");
                    }
                },
                || {},
            );
            let _ = done_tx.send(());
        });
    }
    let helper = {
        let gate = Arc::clone(&gate);
        std::thread::spawn(move || {
            let mut served = Served::default();
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                while !gate.help(&mut served) {
                    std::hint::spin_loop();
                }
            }))
        })
    };
    assert!(
        done_rx.recv_timeout(Duration::from_secs(10)).is_ok(),
        "run waited forever for a helper that had panicked"
    );
    assert!(
        helper.join().expect("joined").is_err(),
        "the helper panicked"
    );
    assert_eq!(gate.entered.load(Ordering::Acquire), 0);
}

/// **A panic in `opened` still closes the gate**: the next `run` finds it
/// free and joins helpers (returns `true`), and the panicked call's job
/// never ran.
#[test]
fn a_panicking_opened_callback_closes_the_gate() {
    let gate = JobGate::new(2, waits());
    let ran = AtomicUsize::new(0);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        gate.run(
            &|_| {
                ran.fetch_add(1, Ordering::Relaxed);
            },
            || panic!("opened failed"),
        )
    }));
    assert!(r.is_err());
    assert_eq!(ran.load(Ordering::Relaxed), 0);
    assert_eq!(gate.state.load(Ordering::Acquire) & 1, 0, "closed");
    assert!(gate.run(&|_| {}, || {}), "the gate was released");
}

/// **Every generation hands a helper an index**, not only the first: `run`
/// restarts the index counter. The helper is the caller's own thread, calling
/// `help` from inside the caller's share, so no timing is involved.
#[test]
fn every_generation_hands_a_helper_an_index() {
    let gate = JobGate::new(2, waits());
    let served = std::sync::Mutex::new(Served::default());
    for generation in 0..3 {
        let mask = AtomicUsize::new(0);
        assert!(gate.run(
            &|who| {
                mask.fetch_or(1 << who.index(), Ordering::Relaxed);
                if who == Participant::Caller {
                    let helped = gate.help(&mut served.lock().unwrap());
                    assert!(helped, "generation {generation}: the helper ran no share");
                }
            },
            || {},
        ));
        assert_eq!(
            mask.load(Ordering::Relaxed),
            0b11,
            "generation {generation}"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
mod yields;
