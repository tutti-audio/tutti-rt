use crate::sync::{AtomicBool, AtomicU32, AtomicU64, Ordering, UnsafeCell, fence};

use crate::Participant;
use crate::spin::{BlockWaits, SpinThenYield};

/// A helper's memory of which call of [`JobGate::run`] it has already taken part
/// in, so it does not join the same call twice.
///
/// Create one per helper with `Served::default()` and keep it for the helper's
/// life, passing it to [`JobGate::help`] and [`JobGate::pending`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Served(u64);

/// The job, with its lifetime erased. Only ever dereferenced between a
/// helper's successful entry and its exit, both inside one `run`.
type Job = *const (dyn Fn(Participant) + Sync + 'static);

/// Lends a closure that borrows the caller's stack to helper threads for the
/// duration of one call.
///
/// A pool of helper threads that outlive the call needs to run a closure that
/// borrows the caller's stack (an executor's per-block state). The safe
/// spelling, `std::thread::scope`, starts threads on every call, which the audio
/// thread (the thread a sound driver calls to fill each buffer, which must not
/// allocate, lock or wait) cannot do. `JobGate` gives the same guarantee
/// without starting threads: [`run`](JobGate::run) does not return, or unwind,
/// until no helper is still running the closure, so the borrow is never used
/// after it ends. A helper that has not started when `run` finishes never
/// joins; `run` never waits for it.
///
/// A helper thread calls [`help`](JobGate::help) in a loop, with a [`Served`]
/// of its own. If `run` waits on a helper that makes no progress, the audio
/// thread spins and, on Linux, yields its core once per
/// [`BlockWaits::caller_yield_after`] (the gate's own, 250 microseconds by
/// default) in which no helper has left, so a helper queued behind a
/// `SCHED_FIFO` caller on the same core can run and leave.
///
/// # Examples
///
/// ```
/// use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
/// use std::time::{Duration, Instant};
/// use tutti_rt_parallel::{BlockWaits, JobGate, Served};
///
/// fn since_start() -> Duration {
///     static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
///     START.get_or_init(Instant::now).elapsed()
/// }
///
/// let gate = JobGate::new(2, BlockWaits::new(since_start)); // the caller and one helper
/// let calls = AtomicU32::new(0);
/// let stop = AtomicBool::new(false);
///
/// std::thread::scope(|scope| {
///     // A helper thread offers itself to every call of `run`.
///     scope.spawn(|| {
///         let mut served = Served::default();
///         while !stop.load(Ordering::Acquire) {
///             gate.help(&mut served);
///             std::thread::yield_now();
///         }
///     });
///
///     // The job borrows `calls` from this stack frame.
///     let open = gate.run(&|_who| { calls.fetch_add(1, Ordering::Relaxed); }, || {});
///     assert!(open); // the gate was free, so helpers could join
///     stop.store(true, Ordering::Release);
/// });
///
/// // The caller always ran it; the helper may have joined too.
/// assert!((1..=2).contains(&calls.load(Ordering::Relaxed)));
/// ```
///
/// # Implementation notes
///
/// The erasure of the borrow's lifetime is the only `unsafe` here. The protocol
/// that makes it sound is checked against the shipped code by the loom model in
/// `tests/job_gate_loom.rs` in the repository.
///
/// `state` holds a generation number and an open bit. The caller:
///
/// 1. takes the gate (`busy`; a caller that finds it taken, such as another
///    executor or a re-entrant call from inside a job, runs the job alone as
///    the caller and returns, or with `try_run` returns at once);
/// 2. writes the job, then opens the next generation (`Release`);
/// 3. runs the job as the caller;
/// 4. closes the gate, issues a `SeqCst` fence, then waits (`Acquire`) until
///    `entered` is zero.
///
/// A helper increments `entered`, issues a `SeqCst` fence, *then* re-reads
/// `state`: only if it still shows the open generation it saw does it read the
/// job. The two fences are totally ordered, so a helper that the caller's wait
/// did not see has seen the gate closed, and reads nothing (a store-load Dekker
/// pair). Fences rather than `SeqCst` accesses because a fence is what `loom`
/// models exactly (it treats `SeqCst` accesses as `AcqRel`, under which the
/// model finds the reordering). A helper serves each generation at most once.
///
/// The caller waits only for helpers inside the job, which leave as soon as the
/// job's own termination says so.
pub struct JobGate {
    /// `generation << 1 | open`.
    state: AtomicU64,
    /// Helpers inside the current generation (or about to find it closed).
    entered: AtomicU32,
    /// The next participant index to hand a helper.
    next: AtomicU32,
    /// Participants a job is run by at most: the caller and the helpers.
    participants: u32,
    busy: AtomicBool,
    job: UnsafeCell<Option<Job>>,
    /// The close's wait budget, and the one its pool hands the task graph.
    waits: BlockWaits,
}

// SAFETY: the job cell is written only by the caller holding `busy`, while
// the gate is closed and `entered` is zero (so no helper reads it), and read
// by helpers only between a successful entry and their exit, which the
// caller waits for before writing again (the type docs). The job itself is
// `Sync`, so calling it from several threads at once is allowed.
unsafe impl Sync for JobGate {}
// SAFETY: nothing in the gate is tied to a thread.
unsafe impl Send for JobGate {}

impl JobGate {
    /// Creates a closed gate for jobs run by at most `participants` threads (the
    /// caller and `participants - 1` helpers). The gate waits for helpers to
    /// leave as `waits` says (its
    /// [`caller_yield_after`](BlockWaits::caller_yield_after)), and keeps the
    /// whole of `waits`, so a pool built on it has one place to read them from
    /// ([`waits`](Self::waits)).
    ///
    /// # Panics
    ///
    /// If `participants` is zero.
    #[must_use]
    pub fn new(participants: usize, waits: BlockWaits) -> Self {
        assert!(participants > 0, "a job needs its caller");
        Self {
            state: AtomicU64::new(0),
            entered: AtomicU32::new(0),
            next: AtomicU32::new(1),
            participants: u32::try_from(participants).expect("participant count"),
            busy: AtomicBool::new(false),
            job: UnsafeCell::new(None),
            waits,
        }
    }

    /// Returns the wait budgets the gate was built with.
    pub fn waits(&self) -> BlockWaits {
        self.waits
    }

    /// Returns the most participants a job can have.
    pub fn participants(&self) -> usize {
        self.participants as usize
    }

    /// Runs `job` on this thread as [`Participant::Caller`] and on every helper
    /// that [`help`](Self::help)s before it ends, each as its own
    /// [`Participant::Helper`] with an index in `1..participants`.
    ///
    /// `opened` is called after the job becomes visible to helpers; use it to
    /// wake them. Returns once no helper is inside `job`, and whether helpers
    /// could join: `false` if the gate was busy (another caller holds it, or
    /// this is a call from inside a job), in which case `job` ran alone, as
    /// `Participant::Caller`.
    ///
    /// Never waits for a helper that has not entered. If `job` panics, the
    /// gate still closes and waits for the helpers inside before the panic
    /// continues.
    pub fn run(&self, job: &(dyn Fn(Participant) + Sync), opened: impl FnOnce()) -> bool {
        if self.try_run(job, opened) {
            return true;
        }
        job(Participant::Caller);
        false
    }

    /// As [`run`](Self::run), except that a busy gate runs nothing: it returns
    /// `false` at once, without calling `job`, so the caller can try another
    /// gate. Returns `true` once `job` has run as in `run`.
    pub fn try_run(&self, job: &(dyn Fn(Participant) + Sync), opened: impl FnOnce()) -> bool {
        if self
            .busy
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return false;
        }
        // SAFETY: only the lifetime changes. The pointer is read by helpers
        // only while the gate is open for this generation or while they are
        // counted in `entered`; `Close` below closes the gate and waits for
        // `entered` to reach zero before this function returns or unwinds,
        // so no helper dereferences it after `job`'s borrow ends.
        let erased: Job = unsafe {
            std::mem::transmute::<*const (dyn Fn(Participant) + Sync + '_), Job>(
                job as *const (dyn Fn(Participant) + Sync),
            )
        };
        // SAFETY: we hold `busy`, the gate is closed and `entered` was zero
        // when the previous holder released `busy` (its `Close`), and a
        // helper reads the cell only after seeing it open: nobody reads it
        // now.
        self.job.with_mut(|p| unsafe { *p = Some(erased) });
        self.next.store(1, Ordering::Relaxed);
        let open = (self.state.load(Ordering::Relaxed) | 1) + 2;
        self.state.store(open, Ordering::Release);
        let _close = Close(self);
        opened();
        job(Participant::Caller);
        true
    }

    /// Returns `true` if a call of `run` that this helper has not served (its
    /// last served one is `served`) is open. It is a cheap check for a helper's
    /// wait loop.
    pub fn pending(&self, served: Served) -> bool {
        let s = self.state.load(Ordering::Acquire);
        s & 1 == 1 && s >> 1 != served.0
    }

    /// Takes part, as a helper, in the open call of `run` if there is one this
    /// helper has not served: runs the job as a [`Participant::Helper`], then
    /// leaves. `served` is this helper's own [`Served`], kept for its life.
    /// Returns whether it ran the job.
    #[allow(
        clippy::missing_panics_doc,
        reason = "the caller stores the job before the Release store that opens the gate"
    )]
    pub fn help(&self, served: &mut Served) -> bool {
        let s = self.state.load(Ordering::Acquire);
        if s & 1 == 0 || s >> 1 == served.0 {
            return false;
        }
        self.entered.fetch_add(1, Ordering::Relaxed);
        let _leave = Leave(self);
        // The store-load pair with `Close::drop` (the type docs): either the
        // caller's wait sees this increment, or this load sees the gate
        // closed.
        fence(Ordering::SeqCst);
        if self.state.load(Ordering::Acquire) != s {
            return false;
        }
        served.0 = s >> 1;
        let idx = self.next.fetch_add(1, Ordering::Relaxed);
        if idx >= self.participants {
            return false;
        }
        // SAFETY: the gate is open for generation `s >> 1` and this helper is
        // counted in `entered` (the store-load pair in the type docs' implementation notes), so
        // the caller wrote the cell before opening and will not write it again
        // or return until this helper leaves.
        let job = self.job.with(|p| unsafe { *p });
        // A silent `false` here would drop this participant's share of the
        // job, so a broken gate protocol stops loudly instead.
        let Some(job) = job else {
            unreachable!("an open gate holds its job");
        };
        // SAFETY: as above: the job's borrow outlives this call.
        unsafe { (*job)(Participant::Helper(idx as usize)) };
        true
    }
}

impl std::fmt::Debug for JobGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JobGate")
            .field("participants", &self.participants)
            .finish()
    }
}

/// Closes the gate and waits out the helpers inside, on return or unwind.
struct Close<'g>(&'g JobGate);

impl Drop for Close<'_> {
    fn drop(&mut self) {
        let g = self.0;
        let open = g.state.load(Ordering::Relaxed);
        g.state.store(open & !1, Ordering::Relaxed);
        // The other half of `help`'s store-load pair.
        fence(Ordering::SeqCst);
        // `Acquire`: every helper's use of the job happens-before its exit's
        // `Release`, and so before this returns.
        let mut wait = SpinThenYield::new(u32::MAX, g.waits);
        loop {
            let inside = g.entered.load(Ordering::Acquire);
            if inside == 0 {
                break;
            }
            wait.wait(inside);
        }
        // Nobody reads the cell now; clear it so no stale address lingers.
        // SAFETY: closed, and `entered` is zero.
        g.job.with_mut(|p| unsafe { *p = None });
        g.busy.store(false, Ordering::Release);
    }
}

/// A helper's exit, on return or unwind.
struct Leave<'g>(&'g JobGate);

impl Drop for Leave<'_> {
    fn drop(&mut self) {
        self.0.entered.fetch_sub(1, Ordering::Release);
    }
}

#[cfg(all(test, not(loom)))]
mod tests;
