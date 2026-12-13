use crate::sync::{AtomicBool, AtomicU32, Ordering};

use crate::spin::{BlockWaits, SpinThenLeave, SpinThenYield};

/// The most edges a graph holds: its successor rows are indexed by `u32`.
const MAX_EDGES: usize = u32::MAX as usize;

/// An empty ready-list entry.
const EMPTY: u32 = u32::MAX;

/// Helpers' completion counters ([`TaskGraph`]'s `progress`): helper `i`
/// counts on slot `i % PROGRESS_SLOTS`.
const PROGRESS_SLOTS: usize = 8;

/// Waits between two reads of the helpers' completion counters by a waiting
/// caller: each read takes the counters' lines from their helpers, so it is
/// rare next to the caller's budget, 250 µs by default (a wait is 10 to
/// 100 ns, the clock read once every 64 waits). Under loom, every wait.
const PROGRESS_EVERY: u32 = if cfg!(loom) { 1 } else { 64 };

/// An atomic on a cache line pair of its own (128 bytes: adjacent-line
/// prefetch pulls lines in pairs on x86), so counters different threads hit
/// do not bounce one line between them.
#[repr(align(128))]
struct Padded<T>(T);

/// A task of a [`TaskGraph`], by its index in `0..tasks`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TaskId(u32);

impl TaskId {
    /// The task at `index`.
    #[must_use]
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    /// The index.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// The index, to index a slice by.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Why [`TaskGraph::new`] refused a graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TaskGraphError {
    /// The graph has `u32::MAX` or more tasks.
    #[error("{tasks} tasks is more than a graph holds")]
    TooManyTasks {
        /// The task count asked for.
        tasks: usize,
    },
    /// There are more edges than a `u32` counts.
    #[error("more edges than a graph holds")]
    TooManyEdges,
    /// An edge names a task outside `0..tasks`.
    #[error("task {} is not among the {tasks} tasks", task.get())]
    TaskOutOfRange {
        /// The task the edge names.
        task: TaskId,
        /// The task count of the graph.
        tasks: usize,
    },
    /// The edges lead a task back to itself, so its block could never finish.
    #[error("the task graph has a cycle")]
    Cycle,
}

/// Who is running [`TaskGraph::work`], which decides how it waits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Participant {
    /// The audio thread: spins while it waits, and on Linux yields its core
    /// once per [`BlockWaits::caller_yield_after`] in which no task finished
    /// (see [`TaskGraph`], "Waiting").
    Caller,
    /// A worker thread, by its index among the participants (the pool's
    /// `1..`; it picks the completion counter the caller watches): spins for
    /// at most [`BlockWaits::helper_leave_after`] with nothing to take, then
    /// leaves the block to the others.
    Helper(usize),
}

impl Participant {
    /// The participant's index among a pool's participants: `0` for the
    /// caller, the helper's own index otherwise. Indexes a per-participant
    /// table.
    #[must_use]
    pub fn index(self) -> usize {
        match self {
            Self::Caller => 0,
            Self::Helper(i) => i,
        }
    }
}

/// A directed acyclic graph of tasks that any number of threads run together,
/// once per block.
///
/// Each task runs exactly once per block, after all of its predecessors. Build it
/// with [`new`](TaskGraph::new) on a control thread, call
/// [`begin`](TaskGraph::begin) before each block, and have every participant (a
/// thread that calls [`work`](TaskGraph::work)) call `work`. A **block** is one
/// call of the audio callback; the **audio thread** is the thread a sound driver
/// calls to fill each buffer, and it must not allocate, lock or wait. The
/// threads that help it are a pool of helper threads you own.
///
/// # Implementation notes
///
/// ## The protocol
///
/// Each task has a counter holding how many of its predecessors have not run
/// yet this block. [`begin`](TaskGraph::begin) (with `&mut`, so between
/// blocks) lists the tasks with no predecessor as ready. Each participant
/// then loops in [`work`](TaskGraph::work): take a ready task, run it,
/// decrement each successor's counter; a successor whose counter reaches
/// zero is ready. The **first** such successor is run next by the same
/// participant without going through the list (its inputs are hot in this
/// core's cache, and no other participant needs to wake for it); the rest
/// are pushed. A participant leaves when every task of the block has run.
///
/// [`begin`](TaskGraph::begin) re-arms every counter and clears the ready
/// list: one pass over the tasks per block, on the audio thread before any
/// helper is let in. The ready list needs the pass anyway, and one reset in
/// one place is also right after an aborted block.
///
/// ## The ready list
///
/// Every task becomes ready at most once per block, so the list is a plain
/// array of one entry per task, filled front to back: a push reserves an
/// index with one `fetch_add` and stores the task there; a pop
/// compare-exchanges the head forward past an index whose entry has been
/// stored. A pop that finds the head's entry reserved but not yet stored
/// reports nothing and the caller tries again — the pusher is between two
/// instructions. (If the pusher is descheduled right there, the entries
/// behind it wait too, even when they are stored: a FIFO's head-of-line
/// cost, bounded by one preemption.) No
/// allocation, no lock, and one shared cache line per counter pair
/// (`head`, `tail`) padded apart.
///
/// This is a shared FIFO, not per-worker LIFO deques with stealing: with chains already fused into one task each and
/// the first ready successor run inline, a block's graph dispatches tens to
/// hundreds of tasks, not the millions work stealing is built for, and one
/// list keeps the model small enough to check exhaustively.
///
/// ## Ordering
///
/// A task's writes happen-before its successors' reads: the counter
/// decrement is `AcqRel` (so the decrement that reaches zero has acquired
/// every earlier one's release), a push stores `Release` and a pop loads
/// `Acquire`, and a successor run inline is in the same thread's program
/// order.
///
/// Every task's writes happen-before `work` returning on any participant,
/// and only the **sinks** (tasks with no successor) are counted for it:
/// `remaining` starts at the sink count, and a sink decrements it
/// (`Release`) after it runs. A participant returns once it loads 0
/// (`Acquire`). The argument:
///
/// 1. Every task `t` has a sink descendant `s`: follow any successor from
///    `t`; the graph is finite and acyclic (`new` refuses a cycle), so the
///    walk ends at a task with none.
/// 2. Along that path each step is the ordering above: the task's run, then
///    its `AcqRel` decrement of the next task's counter, which the decrement
///    that reaches zero acquires (the counter's RMWs form one release
///    sequence), then the next task's run on that thread or, through the
///    push's `Release` and the pop's `Acquire`, on another. So `t`'s writes
///    happen-before `s` runs, and before `s`'s `Release` decrement of
///    `remaining`.
/// 3. `remaining` only ever changes by RMW after `begin`, so a load that
///    reads 0 reads the last of them and synchronises with every sink's
///    `Release` decrement. So every sink, and by 2 every task, happens-before
///    the load, and before `work` returns.
///
/// Counting every task would make each one an RMW on the one line every
/// participant polls; counting the sinks leaves that line to the few tasks
/// that end the block. An aborted block still reports not done
/// ([`done`](TaskGraph::done)): a sink can only run after every task it
/// descends from, so `remaining` reaches 0 only when every task has run.
/// The `loom` model in `tests/task_graph_loom.rs` checks both properties
/// against the shipped code, the second on a graph whose tasks read nothing,
/// so only the counted sinks order a task before the return.
///
/// ## Waiting
///
/// A participant with nothing to take while tasks are still running spins.
/// The audio thread ([`Participant::Caller`]) waits until the block is done:
/// it spins, and on Linux, once no task has finished anywhere for
/// [`BlockWaits::caller_yield_after`] (250 µs by default), it yields its
/// core once and spins again. A healthy
/// block rarely waits that long without a task finishing, so its wait is
/// the plain spin. `remaining` counts only sinks, so it is not that signal:
/// each helper also counts the tasks it finishes on a counter of its own
/// (`progress`, a cache line per helper, a plain `Relaxed` load and store
/// by its one writer), the caller counts its own, and the waiting caller
/// reads the helpers' counters once per `PROGRESS_EVERY` waits. That costs
/// a helper no RMW on a shared line, and a line transfer only when a
/// waiting caller has just read it. The yield is for a helper queued behind
/// the caller on the caller's own core: under `SCHED_FIFO`, which does not
/// time-slice, a caller that only spun would keep it off that core until
/// the kernel migrated it, or for good. Under `SCHED_FIFO` or `SCHED_RR`
/// the yield returns at once when no thread of the caller's priority is
/// ready on its core; under `SCHED_OTHER` it may give the core to another
/// task for a slice, which is why only a stuck wait yields. Elsewhere than
/// Linux the caller only spins (see [`BlockWaits`]).
/// A [`Participant::Helper`] with nothing to take spins for at most
/// [`BlockWaits::helper_leave_after`] (15 µs by default)
/// and then **leaves** `work`, forfeiting the rest of the block, rather than
/// yielding: the caller waits for every helper still inside the job before
/// the block ends, so a helper that yielded the CPU while inside it would
/// make the audio thread wait on the scheduler. Its idle backoff (yield,
/// park) happens outside the job, in the pool.
///
/// Both budgets are the pool's ([`BlockWaits`]): `work` takes them per call,
/// so one graph can run on any pool.
///
/// ## Panics in a task
///
/// A task whose `run` panics unwinds out of `work` on its participant, and
/// the block is aborted on the way out: the task never decrements its
/// successors, so `remaining` would never reach 0 and every other
/// participant would wait for it. The abort ends the block for them (a
/// caller returns with [`done`](TaskGraph::done) false); the pool needs no
/// handler of its own for it.
pub struct TaskGraph {
    /// Predecessor count per task.
    initial: Box<[u32]>,
    /// Predecessors not yet run this block, per task.
    pending: Box<[Padded<AtomicU32>]>,
    /// Successors, as CSR rows.
    offsets: Box<[u32]>,
    targets: Box<[u32]>,
    /// Tasks with no predecessor, in task order.
    roots: Box<[u32]>,
    /// Tasks with no successor.
    sinks: u32,
    ready: Box<[AtomicU32]>,
    head: Padded<AtomicU32>,
    tail: Padded<AtomicU32>,
    /// Sinks not yet finished this block (the type docs, "Ordering").
    remaining: Padded<AtomicU32>,
    /// Set by [`abort`](Self::abort): every participant leaves.
    aborted: AtomicBool,
    /// Tasks each helper has finished, ever (wrapping), one line per slot:
    /// the waiting caller's progress signal (the type docs, "Waiting"). Never
    /// reset, so a new block needs no pass over them.
    progress: Box<[Padded<AtomicU32>]>,
}

impl TaskGraph {
    /// A graph of `tasks` tasks, `0..tasks` as [`TaskId`]s, where an edge
    /// `(a, b)` makes `b` run after `a`. A task's successors keep the order
    /// of its edges, and the first of them to become ready is the one run
    /// inline. Allocates: the pool builds one on the control side, never in
    /// a block.
    ///
    /// # Errors
    ///
    /// A graph whose blocks could never finish, or that does not fit the
    /// ready list, is refused: see [`TaskGraphError`].
    pub fn new(
        tasks: usize,
        edges: impl IntoIterator<Item = (TaskId, TaskId)>,
    ) -> Result<Self, TaskGraphError> {
        if tasks >= EMPTY as usize {
            return Err(TaskGraphError::TooManyTasks { tasks });
        }
        let edges = edges.into_iter();
        // A lower bound already past the limit is a refusal that needs no
        // pass over the edges.
        if edges.size_hint().0 > MAX_EDGES {
            return Err(TaskGraphError::TooManyEdges);
        }
        let mut list: Vec<(u32, u32)> = Vec::new();
        for (from, to) in edges {
            for id in [from, to] {
                if id.index() >= tasks {
                    return Err(TaskGraphError::TaskOutOfRange { task: id, tasks });
                }
            }
            if list.len() == MAX_EDGES {
                return Err(TaskGraphError::TooManyEdges);
            }
            list.push((from.get(), to.get()));
        }
        // CSR rows by a counting sort, stable within a source.
        let mut initial = vec![0u32; tasks];
        let mut offsets = vec![0u32; tasks + 1];
        for &(from, to) in &list {
            initial[to as usize] += 1;
            offsets[from as usize + 1] += 1;
        }
        for t in 0..tasks {
            offsets[t + 1] += offsets[t];
        }
        let mut cursor = offsets.clone();
        let mut targets = vec![0u32; list.len()];
        for &(from, to) in &list {
            targets[cursor[from as usize] as usize] = to;
            cursor[from as usize] += 1;
        }
        // Kahn: a cycle would leave its tasks waiting forever, and the audio
        // thread spinning with them. Refused here, where it costs a pass on
        // the control side, rather than found on the audio thread.
        let mut left = initial.clone();
        let mut ready: Vec<u32> = (0..tasks as u32)
            .filter(|&t| left[t as usize] == 0)
            .collect();
        let mut out = 0;
        while let Some(t) = ready.pop() {
            out += 1;
            for &s in &targets[offsets[t as usize] as usize..offsets[t as usize + 1] as usize] {
                left[s as usize] -= 1;
                if left[s as usize] == 0 {
                    ready.push(s);
                }
            }
        }
        if out != tasks {
            return Err(TaskGraphError::Cycle);
        }
        Ok(Self {
            pending: initial.iter().map(|&c| Padded(AtomicU32::new(c))).collect(),
            roots: (0..tasks as u32)
                .filter(|&t| initial[t as usize] == 0)
                .collect(),
            sinks: (0..tasks).filter(|&t| offsets[t] == offsets[t + 1]).count() as u32,
            initial: initial.into(),
            offsets: offsets.into(),
            targets: targets.into(),
            ready: (0..tasks).map(|_| AtomicU32::new(EMPTY)).collect(),
            head: Padded(AtomicU32::new(0)),
            tail: Padded(AtomicU32::new(0)),
            remaining: Padded(AtomicU32::new(0)),
            aborted: AtomicBool::new(false),
            progress: (0..PROGRESS_SLOTS)
                .map(|_| Padded(AtomicU32::new(0)))
                .collect(),
        })
    }

    /// Returns the number of tasks.
    pub fn len(&self) -> usize {
        self.initial.len()
    }

    /// Returns `true` if the graph has no tasks.
    pub fn is_empty(&self) -> bool {
        self.initial.is_empty()
    }

    /// Arms the next block: every task pending, the roots ready. It takes
    /// `&mut`, so no participant of the previous block is still inside
    /// [`work`](Self::work). It does not allocate.
    pub fn begin(&mut self) {
        for (p, &c) in self.pending.iter().zip(self.initial.iter()) {
            p.0.store(c, Ordering::Relaxed);
        }
        for r in self.ready.iter() {
            r.store(EMPTY, Ordering::Relaxed);
        }
        for (r, &t) in self.ready.iter().zip(self.roots.iter()) {
            r.store(t, Ordering::Relaxed);
        }
        self.head.0.store(0, Ordering::Relaxed);
        self.tail
            .0
            .store(self.roots.len() as u32, Ordering::Relaxed);
        self.remaining.0.store(self.sinks, Ordering::Relaxed);
        self.aborted.store(false, Ordering::Relaxed);
    }

    /// Stops the block: every participant leaves [`work`](Self::work) at its
    /// next task boundary, whatever is still pending. [`work`](Self::work)
    /// calls it when a task's `run` unwinds, so the others do not wait for
    /// work that will never be done; a pool calls it to end a block for
    /// another reason.
    pub fn abort(&self) {
        self.aborted.store(true, Ordering::Release);
    }

    /// Returns `true` if [`abort`](Self::abort) was called this block.
    pub fn is_aborted(&self) -> bool {
        self.aborted.load(Ordering::Acquire)
    }

    /// Returns `true` if every task of the block has run.
    pub fn done(&self) -> bool {
        self.remaining.0.load(Ordering::Acquire) == 0
    }

    fn push(&self, t: u32) {
        let i = self.tail.0.fetch_add(1, Ordering::Relaxed);
        // Each task is pushed at most once per block (its counter reaches
        // zero once), so `i` stays below the task count.
        self.ready[i as usize].store(t, Ordering::Release);
    }

    fn pop(&self) -> Option<u32> {
        loop {
            let h = self.head.0.load(Ordering::Relaxed);
            if h >= self.tail.0.load(Ordering::Relaxed) {
                return None;
            }
            let t = self.ready[h as usize].load(Ordering::Acquire);
            if t == EMPTY {
                // Reserved, not yet stored: the pusher is mid-push.
                return None;
            }
            if self
                .head
                .0
                .compare_exchange_weak(h, h + 1, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                return Some(t);
            }
        }
    }

    /// Runs tasks of the current block on the calling thread until the block is
    /// finished.
    ///
    /// Every participant calls it between [`begin`](Self::begin) and the end of
    /// the block. `run` is called once for each task this thread takes, with
    /// the task's [`TaskId`]. A [`Participant::Caller`] returns when every task
    /// has run or the block is aborted; a [`Participant::Helper`] may also
    /// return earlier, after [`BlockWaits::helper_leave_after`] with nothing to
    /// take. `waits` are the pool's budgets (see "Waiting" in the
    /// [`TaskGraph`] notes). Any number of participants, including one caller,
    /// runs every task exactly once, each after all its predecessors.
    ///
    /// # Panics
    ///
    /// If `run` panics, the block is aborted for all participants and the panic
    /// continues on the calling thread.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::cell::RefCell;
    /// use std::time::Duration;
    /// use tutti_rt_parallel::{BlockWaits, Participant, TaskGraph, TaskId};
    ///
    /// // Task 0 runs before task 1.
    /// let mut graph = TaskGraph::new(2, [(TaskId::new(0), TaskId::new(1))]).unwrap();
    /// let order = RefCell::new(Vec::new());
    /// graph.begin();
    /// graph.work(Participant::Caller, BlockWaits::new(|| Duration::ZERO), |task| {
    ///     order.borrow_mut().push(task.get());
    /// });
    /// assert_eq!(*order.borrow(), [0, 1]);
    /// assert!(graph.done());
    /// ```
    pub fn work(&self, who: Participant, waits: BlockWaits, mut run: impl FnMut(TaskId)) {
        // Helper: its wait with nothing to take.
        let mut idle = SpinThenLeave::new(waits);
        // Caller: its wait, on every task finishing anywhere: the sinks'
        // `remaining`, its own tasks, and the helpers' counters, read once
        // per `PROGRESS_EVERY` waits.
        let mut caller = SpinThenYield::new(u32::MAX, waits);
        let (mut mine, mut theirs, mut polls) = (0u32, 0u32, 0u32);
        // Helper: its completion counter.
        let progress = match who {
            Participant::Caller => None,
            Participant::Helper(i) => Some(&self.progress[i % PROGRESS_SLOTS].0),
        };
        let mut next = None;
        loop {
            if self.aborted.load(Ordering::Relaxed) {
                return;
            }
            let t = match next.take().or_else(|| self.pop()) {
                Some(t) => t,
                None => {
                    let left = self.remaining.0.load(Ordering::Acquire);
                    if left == 0 {
                        return;
                    }
                    match who {
                        Participant::Caller => {
                            if polls == 0 {
                                theirs = self
                                    .progress
                                    .iter()
                                    .fold(0u32, |n, p| n.wrapping_add(p.0.load(Ordering::Relaxed)));
                            }
                            // A compare and reset, not `% PROGRESS_EVERY`: under
                            // loom the constant is 1, which clippy rejects.
                            polls += 1;
                            if polls == PROGRESS_EVERY {
                                polls = 0;
                            }
                            caller.wait(left.wrapping_add(mine).wrapping_add(theirs));
                        }
                        Participant::Helper(_) => {
                            if !idle.wait() {
                                return;
                            }
                        }
                    }
                    continue;
                }
            };
            idle.reset();
            let unwind = AbortOnUnwind(self);
            run(TaskId::new(t));
            std::mem::forget(unwind);
            // Progress for a waiting caller. The one writer of its slot
            // (unless more than `PROGRESS_SLOTS` helpers share one, when a
            // lost count only delays a yield), on a line of its own: a
            // plain load and store, no RMW on a shared line.
            match progress {
                Some(p) => p.store(p.load(Ordering::Relaxed).wrapping_add(1), Ordering::Relaxed),
                None => mine = mine.wrapping_add(1),
            }
            let row = self.offsets[t as usize] as usize..self.offsets[t as usize + 1] as usize;
            if row.is_empty() {
                self.remaining.0.fetch_sub(1, Ordering::Release);
                continue;
            }
            for &s in &self.targets[row] {
                if self.pending[s as usize].0.fetch_sub(1, Ordering::AcqRel) == 1 {
                    if next.is_none() {
                        next = Some(s);
                    } else {
                        self.push(s);
                    }
                }
            }
        }
    }
}

/// Aborts the block when dropped: [`TaskGraph::work`] holds one across a
/// task's `run` and forgets it when `run` returns, so only an unwind drops it.
struct AbortOnUnwind<'g>(&'g TaskGraph);

impl Drop for AbortOnUnwind<'_> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl std::fmt::Debug for TaskGraph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TaskGraph")
            .field("tasks", &self.len())
            .field("roots", &self.roots.len())
            .finish()
    }
}

#[cfg(all(test, not(loom)))]
mod tests;
