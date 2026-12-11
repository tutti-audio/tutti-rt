use std::time::Duration;

#[cfg(not(loom))]
use std::hint::spin_loop;

#[cfg(loom)]
use loom::thread::yield_now;

/// How long a participant of a parallel block waits before it gives way, and
/// the clock it measures that by: the audio thread yields its core once, a
/// helper leaves the block. A pool builds one and hands it to
/// [`TaskGraph::work`](crate::TaskGraph::work) per call; a
/// [`JobGate`](crate::JobGate) holds its own for its close.
///
/// The clock is the caller's: a function that returns the time since any
/// fixed origin, read once every `CLOCK_EVERY` waits (64), never per wait.
/// The crate reads no clock of its own, so a test passes a stepped one.
///
/// ```
/// use std::sync::OnceLock;
/// use std::time::{Duration, Instant};
/// use tutti_rt_parallel::BlockWaits;
///
/// fn since_start() -> Duration {
///     static START: OnceLock<Instant> = OnceLock::new();
///     START.get_or_init(Instant::now).elapsed()
/// }
///
/// let waits = BlockWaits::new(since_start).helper_leave_after(Duration::from_micros(30));
/// # let _ = waits;
/// ```
///
/// How a participant waits inside a parallel block, and for how long:
/// `SpinThenYield` for the audio thread ([`TaskGraph`](crate::TaskGraph)'s
/// caller, [`JobGate`](crate::JobGate)'s close), `SpinThenLeave` for a
/// pool's helper, and [`BlockWaits`], the two budgets, set per pool.
///
/// The caller spins. On Linux (and Android), once the counter it waits on
/// has not moved for [`BlockWaits::caller_yield_after`] (250 µs by
/// default), it yields its core once (`sched_yield`) and starts timing
/// again. Any move of the counter restarts the clock. The clock is read once
/// every `CLOCK_EVERY` waits, never per wait. A healthy block never gets
/// there: a quarter of a millisecond with no task finishing anywhere is a
/// stuck helper or a single task of that length.
///
/// A helper with nothing to take spins for
/// [`BlockWaits::helper_leave_after`] (15 µs by default), on the same clock
/// read as rarely, and then leaves the block (the [`TaskGraph`](crate::TaskGraph) docs, "Waiting").
/// That holds on every platform: leaving involves no scheduler.
///
/// # Why yield
///
/// The yield is for the helper the caller is waiting on being queued behind
/// it on its own core. Under `SCHED_FIFO` nothing else gets that core while
/// the caller spins (FIFO does not time-slice, even between equal
/// priorities), so a caller that only spins waits for the kernel to migrate
/// the helper, or forever if it cannot: the crate's ignored
/// `spin_starvation` probe measures a same-core FIFO pair aborted by its
/// 2 s watchdog in every run. `sched_yield` moves a FIFO caller behind the
/// threads of its own priority, so an equal-priority helper runs and
/// finishes its task. It does nothing for a helper of lower priority (or a
/// `SCHED_OTHER` one), which is why a pool's helpers must run at the
/// caller's priority.
///
/// # What a yield costs
///
/// It is one system call; it does not allocate. Under `SCHED_FIFO` or
/// `SCHED_RR` it returns at once when no other thread of the caller's
/// priority is ready on its core. Under `SCHED_OTHER` (a host that does not
/// promote its callback, an offline export) the fair scheduler may run
/// another task first, for up to a few milliseconds. That is why the budget
/// is long enough that only a stuck block yields.
///
/// # Only on Linux
///
/// Elsewhere the caller only spins. Windows'
/// `SwitchToThread` may run a ready thread of *lower* priority for up to its
/// quantum, and macOS's `swtch_pri` lowers the caller's priority for up to
/// a quantum: either can cost a heavy but healthy block its deadline. Both
/// schedulers also round-robin equal-priority real-time threads at a
/// quantum's end, so a same-core helper is not starved for good there.
/// Neither platform was measured.
///
/// # Under loom
///
/// loom has no clock, so both budgets are counts there, whatever the
/// [`BlockWaits`]: the caller yields on every second wait without progress,
/// and a helper leaves on its third wait with nothing to take. Both the spin
/// and the yield are `loom`'s, which schedule another thread alike, so the
/// models run this code, the progress tracking included.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(
    loom,
    expect(
        dead_code,
        reason = "under loom both budgets are counts and no clock is read"
    )
)]
pub struct BlockWaits {
    pub(crate) clock: fn() -> Duration,
    pub(crate) caller_yield_after: Duration,
    pub(crate) helper_leave_after: Duration,
}

impl BlockWaits {
    /// The default budgets (250 µs and 15 µs: see
    /// [`caller_yield_after`](Self::caller_yield_after) and
    /// [`helper_leave_after`](Self::helper_leave_after)), measured by `clock`.
    #[must_use]
    pub const fn new(clock: fn() -> Duration) -> Self {
        Self {
            clock,
            caller_yield_after: Duration::from_micros(250),
            helper_leave_after: Duration::from_micros(15),
        }
    }

    /// How long the counter the audio thread waits on may stay unmoved
    /// before it yields its core once (Linux and Android; elsewhere it only
    /// spins). Default 250 µs: long enough that a healthy block never
    /// reaches it, since no task finishing anywhere for 250 µs means a stuck
    /// helper, or one task that long; short enough to break a same-core
    /// starvation with the block still alive: at 128 frames and 48 kHz
    /// (2.67 ms) the helper gets the core back with about 2.4 ms to spare,
    /// and at 64 frames (1.33 ms), with about 1 ms. Zero yields after
    /// `2 * CLOCK_EVERY` (128) waits without progress: the clock is read
    /// every `CLOCK_EVERY` waits, and its first read only starts it.
    #[must_use]
    pub const fn caller_yield_after(self, budget: Duration) -> Self {
        Self {
            caller_yield_after: budget,
            ..self
        }
    }

    /// How long a helper with nothing to take spins before it leaves the
    /// block. Long enough to pick up the successors of a task another
    /// participant is finishing, short enough that a helper behind a long
    /// critical-path task goes back to its pool. Default 15 µs, about 1024
    /// waits where it was measured: a helper's 1024 idle waits (a `pop`
    /// attempt, the loads of `remaining` and `aborted`, a `spin_loop`)
    /// took 13.5 to 15.2 µs, the median of 2000 timed runs in each of three
    /// runs of a release build, about 15 ns a wait; on a 4-vCPU KVM guest
    /// of an Intel Xeon at 2.1 GHz with AVX-512 FP16 and AMX (Sapphire
    /// Rapids or later). A core whose `pause` is slower spins fewer waits in
    /// the same time. The clock starts at its first read, `CLOCK_EVERY`
    /// waits in, and is read that rarely, so a helper spins up to
    /// `2 * CLOCK_EVERY` waits (about 2 µs here) beyond the budget, and a
    /// budget of zero leaves after 128 idle waits.
    #[must_use]
    pub const fn helper_leave_after(self, budget: Duration) -> Self {
        Self {
            helper_leave_after: budget,
            ..self
        }
    }
}

/// Waits between two reads of the clock. A wait is a `spin_loop` hint plus
/// the participant's own polling (a ready-list `pop` attempt and a load for
/// the task graph, a load for the gate). That takes from about 10 ns to
/// about 100 ns depending on the core and on contention: a `pause` is about
/// 14 ns on the VM named at `helper_leave_after` and 50 to 70 ns on Intel since
/// Skylake. So the clock is read every 1 to 6 µs, which is fine-grained next
/// to the caller's budget. A read (`clock_gettime` through the vDSO) is
/// about 20 ns, so this costs well under 1% of a spin.
#[cfg(not(loom))]
pub(super) const CLOCK_EVERY: u32 = 64;

/// Under loom: the waits a helper spins before it leaves on the next.
#[cfg(loom)]
const LOOM_HELPER_SPINS: u32 = 2;

#[cfg_attr(
    any(loom, target_os = "linux", target_os = "android"),
    path = "spin/yielding.rs"
)]
#[cfg_attr(
    not(any(loom, target_os = "linux", target_os = "android")),
    path = "spin/spinning.rs"
)]
mod caller;
pub(super) use caller::SpinThenYield;

/// A helper's wait for work another participant is finishing: it spins
/// until [`BlockWaits::helper_leave_after`] has passed with nothing to take,
/// then says to leave. It never yields (the [`TaskGraph`](crate::TaskGraph)
/// docs, "Waiting").
pub(super) struct SpinThenLeave {
    /// Waits since the last clock read (or, under loom, since the last
    /// task).
    spins: u32,
    /// When the helper was first seen idle, by the clock's reads; `None`
    /// until the first read after a task.
    #[cfg(not(loom))]
    since: Option<Duration>,
    /// How long it may stay idle.
    #[cfg(not(loom))]
    budget: Duration,
    /// The pool's clock.
    #[cfg(not(loom))]
    clock: fn() -> Duration,
}

impl SpinThenLeave {
    /// A helper's wait, leaving after `waits`' helper budget idle (a count
    /// under loom).
    pub(super) fn new(waits: BlockWaits) -> Self {
        #[cfg(loom)]
        let _ = waits;
        Self {
            spins: 0,
            #[cfg(not(loom))]
            since: None,
            #[cfg(not(loom))]
            budget: waits.helper_leave_after,
            #[cfg(not(loom))]
            clock: waits.clock,
        }
    }

    /// The helper took a task: the budget starts again at its next wait.
    pub(super) fn reset(&mut self) {
        self.spins = 0;
        #[cfg(not(loom))]
        {
            self.since = None;
        }
    }

    /// One step of the wait: spins and returns `true`, or returns `false`
    /// once the budget is spent and the helper should leave.
    pub(super) fn wait(&mut self) -> bool {
        if self.spent() {
            return false;
        }
        // loom needs a yield to let another thread run.
        #[cfg(loom)]
        yield_now();
        #[cfg(not(loom))]
        spin_loop();
        true
    }

    #[cfg(loom)]
    fn spent(&mut self) -> bool {
        self.spins += 1;
        self.spins > LOOM_HELPER_SPINS
    }

    /// Every `CLOCK_EVERY` waits, a clock read; the first read after a task
    /// starts the clock.
    #[cfg(not(loom))]
    fn spent(&mut self) -> bool {
        self.spins += 1;
        if self.spins < CLOCK_EVERY {
            return false;
        }
        self.spins = 0;
        let t = (self.clock)();
        match self.since {
            None => {
                self.since = Some(t);
                false
            }
            Some(s) => t.saturating_sub(s) >= self.budget,
        }
    }
}

#[cfg(all(test, not(loom)))]
pub(crate) mod tests;
