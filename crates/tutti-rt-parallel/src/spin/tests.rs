use std::cell::Cell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use super::BlockWaits;

thread_local! {
    /// A stepped clock for this thread, if a test asked: the next read
    /// and the step each read advances it by.
    static CLOCK: Cell<Option<(Duration, Duration)>> = const { Cell::new(None) };
    /// Where this thread's clock reads are counted, if a test asked.
    static READS: Cell<Option<&'static AtomicU32>> = const { Cell::new(None) };
}

/// Make this thread's reads of [`clock`] advance `step` each, so a wait's
/// yield (or a helper's leaving) depends on how many waits it made and not
/// on how long they took.
pub(crate) fn step_clock(step: Duration) {
    CLOCK.with(|c| c.set(Some((Duration::ZERO, step))));
}

/// Count this thread's reads of [`clock`] into `counter` (a test's own
/// static), so another thread can wait for this one to have made that many
/// waits instead of sleeping.
pub(crate) fn count_clock_reads_into(counter: &'static AtomicU32) {
    READS.with(|r| r.set(Some(counter)));
}

/// The tests' clock: stepped on a thread that asked for it, else the time
/// since the first read.
pub(crate) fn clock() -> Duration {
    READS.with(|r| {
        if let Some(counter) = r.get() {
            counter.fetch_add(1, Ordering::Release);
        }
    });
    CLOCK.with(|c| match c.get() {
        Some((t, step)) => {
            c.set(Some((t + step, step)));
            t
        }
        None => {
            static START: OnceLock<Instant> = OnceLock::new();
            START.get_or_init(Instant::now).elapsed()
        }
    })
}

/// The default budgets, by the tests' clock.
pub(crate) fn waits() -> BlockWaits {
    BlockWaits::new(clock)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) mod yielding;

mod helper {
    use super::super::*;
    use super::*;

    /// With the clock stepping a quarter of the budget per read, a
    /// helper spins `5 * CLOCK_EVERY - 1` waits and leaves on the next,
    /// and a task taken in between starts the budget again. The budget is
    /// the one the wait was given, not the default.
    #[test]
    fn a_helper_leaves_once_the_clock_passes_its_budget() {
        let budget = Duration::from_micros(40);
        step_clock(budget / 4);
        let at = 5 * CLOCK_EVERY;
        let mut w = SpinThenLeave::new(waits().helper_leave_after(budget));
        for _ in 0..2 {
            for i in 0..at - 1 {
                assert!(w.wait(), "inside the budget it spins (wait {i})");
            }
            assert!(!w.wait(), "then it leaves");
            w.reset();
        }
    }

    /// The clock is read once per `CLOCK_EVERY` waits and not before, so a
    /// count of reads is a count of waits.
    #[test]
    fn the_clock_is_read_once_per_clock_every_waits() {
        static READ: AtomicU32 = AtomicU32::new(0);
        count_clock_reads_into(&READ);
        step_clock(Duration::ZERO);
        let mut w = SpinThenLeave::new(waits());
        let reads = || READ.load(Ordering::Acquire);
        for _ in 0..CLOCK_EVERY - 1 {
            assert!(w.wait());
        }
        assert_eq!(reads(), 0, "no read before `CLOCK_EVERY` waits");
        assert!(w.wait());
        assert_eq!(reads(), 1, "the first read starts the clock");
        for _ in 0..3 * CLOCK_EVERY {
            assert!(w.wait());
        }
        assert_eq!(reads(), 4, "then one read per `CLOCK_EVERY` waits");
    }

    /// A helper whose clock never passes the budget never leaves,
    /// however many waits it makes: the budget is time, not a count.
    #[test]
    fn a_helper_inside_its_budget_never_leaves() {
        step_clock(Duration::ZERO);
        let mut w = SpinThenLeave::new(waits());
        for _ in 0..100 * CLOCK_EVERY {
            assert!(w.wait());
        }
    }
}
