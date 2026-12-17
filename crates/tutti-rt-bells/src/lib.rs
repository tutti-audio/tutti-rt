//! Wake an `async` task from the audio thread.
//!
//! The **audio thread** is the thread a sound driver calls to fill each buffer.
//! It has a deadline of a few milliseconds, so code that runs on it must not
//! allocate, free memory, take a lock or wait for another thread; an
//! executor's [`Waker::wake`] may do any of those. A **control thread** is any
//! other thread, where all of that is fine.
//!
//! The audio thread calls [`Bell::ring`], which does not allocate, lock or
//! wait. A [`Listener`] on the other side is a future that completes after the
//! ring. A [`Tick`], run on a thread you start, notices the ring and calls the
//! waiting task's `Waker`, so no executor code ever runs on the audio thread.
//! A bell is a flag, not a queue: two rings before the future completes
//! complete it once.
//!
//! [`Bells`], one per program, is the set of bells that share one tick.
//! Dropping it wakes the futures waiting on rung bells and releases the rest. A
//! ring that happens after the [`Bells`] is dropped may be lost, so drop every
//! [`Bell`] (or stop the thread that rings) before you drop the [`Bells`].
//!
//! # The tick
//!
//! [`Bells::new`] returns the set and an `Option<`[`Tick`]`>`. Where a thread can
//! start it is `Some`: an inert value you run on a thread of your own with
//! [`Tick::run`], which sleeps until a bell has a waiting future, wakes it, and
//! returns once the [`Bells`] is dropped. Join that thread after the drop; this
//! crate starts none. On `wasm32`, where no thread can start, it is `None` and
//! you call [`Bells::tick`] yourself, for example once per frame. On other
//! targets `Bells::tick` does nothing, so you can call it unconditionally.
//!
//! # Examples
//!
//! ```
//! use std::pin::pin;
//! use std::sync::Arc;
//! use std::task::{Context, Poll, Wake, Waker};
//! use std::thread;
//!
//! use tutti_rt_bells::Bells;
//!
//! /// A waker that unparks the thread blocked on the future.
//! struct Unpark(thread::Thread);
//!
//! impl Wake for Unpark {
//!     fn wake(self: Arc<Self>) {
//!         self.0.unpark();
//!     }
//! }
//!
//! // The tick is a loop the caller runs on a thread of its own.
//! let (bells, tick) = Bells::new();
//! let tick = thread::spawn(move || tick.expect("this target can start a thread").run());
//! let (bell, mut listener) = bells.bell();
//!
//! // The audio thread rings; it never touches the waker.
//! let audio = thread::spawn(move || bell.ring());
//!
//! // A future waits for the ring (a real program awaits it on an executor).
//! let waker = Waker::from(Arc::new(Unpark(thread::current())));
//! let mut cx = Context::from_waker(&waker);
//! let mut rung = pin!(listener.notified());
//! while rung.as_mut().poll(&mut cx) == Poll::Pending {
//!     thread::park();
//! }
//!
//! audio.join().unwrap();
//! drop(bells); // ends the tick
//! tick.join().unwrap();
//! ```
//!
//! # Implementation notes
//!
//! The protocol the loom model checks.
//!
//! Each bell has a flag (`rung`) and a slot for one `Waker`.
//!
//! - **ring** (audio thread): set `rung` (a swap), fence, then, only if
//!   `waiting` is set, [`Thread::unpark`] the tick thread. A bell nobody waits
//!   on costs a swap, a fence and a load: it never wakes the tick.
//! - **tick pass**: for each bell, if `rung` is set **and** a waker is stored,
//!   take the waker and wake it. A pass never clears `rung`: only the wait side
//!   does. The tick thread [parks](std::thread::park) until the set is shut or
//!   some bell is rung and has a stored waker, so a rung bell with nobody waiting
//!   does not make it spin, and a pass that took a waker leaves nothing pending.
//! - **wait poll** (control side):
//!   1. if `rung.swap(false)`, the poll is `Ready`;
//!   2. otherwise store the context's waker;
//!   3. fence, then check `rung` again: if it is set, take the waker back,
//!      clear `rung` and return `Ready`; otherwise `Pending`.
//!
//! The wait poll's fence and the ring's are the store-load pair (the poll
//! stores `waiting`, fences, loads `rung`; the ring stores `rung`, fences, loads
//! `waiting`): either the poll sees the ring in step 3, or the ring sees
//! `waiting` and unparks the tick, whose pass after it wakes the waker. A ring and a
//! pass that both land before step 2 are the case step 3 closes. A wake that
//! finds the flag already cleared is a spurious wake, which the future absorbs
//! by polling again. Two rings before one resolve resolve once: the flag is one
//! bit, and the second ring finds the tick parked or the waker gone.
//!
//! Every write to `rung` is a swap: a plain store racing the wait side's swap is a case loom
//! orders inside the swap's read-modify-write, and its model then loses a
//! ring no execution of the swap has.
//!
//! The tick thread is woken by std's park token: [`Thread::unpark`] makes the
//! token available if it is not, and a [`park`](std::thread::park) that finds it
//! returns at once. A ring that races the tick's park is therefore never lost,
//! and the tick checks its condition again after every return, which absorbs a
//! stale token or a spurious wake. The ring's fence is the only one the wake-up
//! needs; the tick adds one when it records its thread, so a ring that finds no
//! thread yet has its `rung` seen by the tick's first check.
//!
//! What `Thread::unpark` costs on the audio thread depends on the target. It
//! is one atomic swap, and a wake only when the thread is parked: a futex wake
//! on Linux, Android, Windows and `wasm32` with atomics, a libdispatch
//! semaphore signal on Apple targets. It takes no lock and allocates nothing
//! there. On the other unix targets that std parks with a mutex and a condition
//! variable (such as illumos and Solaris) the wake takes that mutex, so a ring
//! is not lock-free there.
//!
//! # Shutdown
//!
//! Dropping the [`Bells`] sets `shut` and runs one **last pass** over every
//! live bell: on the tick's way out of [`Tick::run`], or, with no
//! tick, in the drop itself. The last pass takes every stored waker.
//! A rung bell's waker is woken, as in a pass; an unrung bell's is dropped
//! unwoken, which breaks the cycle a parked future makes (executor task,
//! future, [`Listener`], its state, stored waker, task).
//!
//! After `shut`, a wait poll never leaves a waker stored: step 2 is skipped
//! when `shut` is already set, and a poll that stored one checks `shut` after
//! step 3's fence and takes the waker back if it is set. `shut`'s store, then
//! a fence, then the last pass's takes, pair with the poll's store of the
//! waker, then a fence, then its load of `shut`: either the last pass finds
//! the waker, or the poll sees `shut` and removes it itself.
//!
//! Only a ring that happens-before the drop is delivered. A ring concurrent
//! with it can land after the last pass read the bell unrung: its waker is
//! released unwoken, and the future stays parked under an executor that
//! outlives the set.
//!
//! The protocol is checked with the loom model checker (see
//! `tests/bells_loom.rs` in the repository).
//!
//! # Drops
//!
//! A [`Bell`] holds an `Arc` of its bell's state, so the last clone to drop
//! frees it: it is dropped on the control side, never on the audio thread (a
//! debug build panics otherwise, as [`ControlDrop`] does for any such handle).
//!

#![forbid(unsafe_code)]

use std::sync::{OnceLock, PoisonError};
use std::task::{Context, Poll, Waker};

use tutti_rt_scope::{ControlDrop, sanctioned};

use crate::sync::{Arc, AtomicBool, Mutex, MutexGuard, Ordering, Thread, fence};

mod sync;
#[cfg_attr(loom, path = "tick_stepped.rs")]
#[cfg_attr(all(not(loom), target_arch = "wasm32"), path = "tick_inline.rs")]
#[cfg_attr(all(not(loom), not(target_arch = "wasm32")), path = "tick_thread.rs")]
mod tick;
#[cfg(any(loom, not(target_arch = "wasm32")))]
mod tick_body;

#[cfg(not(loom))]
pub use tick::Tick;

/// One bell's state, shared by its [`Bell`] clones and its [`Listener`].
struct State {
    /// Rung since the listener last resolved.
    rung: AtomicBool,
    /// The waker of the future waiting on the bell. Control-side threads only.
    waker: Mutex<Option<Waker>>,
    /// `waker` is `Some`: set and cleared inside `waker`'s lock, and read
    /// without it, so the tick thread's park check is two atomic loads that
    /// the fences order (a mutex is not ordered by a fence).
    waiting: AtomicBool,
    /// The set's `shut` flag, which the wait poll reads.
    shut: Arc<AtomicBool>,
}

impl State {
    fn waker(&self) -> MutexGuard<'_, Option<Waker>> {
        self.waker.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Stores the waiting future's waker.
    fn store_waker(&self, waker: Waker) {
        let mut slot = self.waker();
        *slot = Some(waker);
        self.waiting.store(true, Ordering::Release);
    }

    /// Takes the waker back, if there is one.
    fn take_waker(&self) -> Option<Waker> {
        let mut slot = self.waker();
        self.waiting.store(false, Ordering::Release);
        slot.take()
    }
}

/// What the ticks and the bells share.
struct Shared {
    bells: Mutex<Vec<Arc<State>>>,
    shut: Arc<AtomicBool>,
    /// The thread running the tick, set by its first step. Never set where no
    /// thread runs one.
    tick_thread: OnceLock<Thread>,
}

impl Shared {
    /// Wakes the tick thread if it is parked, or makes its next park return at
    /// once. Call it after a `SeqCst` fence that follows the write the tick
    /// reads. It does not allocate or lock: `Thread::unpark` is one atomic swap,
    /// plus a futex wake (a libdispatch semaphore signal on Apple targets) only
    /// when the thread is parked.
    fn wake_tick(&self) {
        if let Some(thread) = self.tick_thread.get() {
            sanctioned(|| thread.unpark());
        }
    }

    fn bells(&self) -> MutexGuard<'_, Vec<Arc<State>>> {
        self.bells.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// One pass: wake the waker of every rung bell that has one, and forget
    /// the bells whose both sides are gone. Wakes outside every lock, since a
    /// `Waker` may do anything, including poll the listener.
    fn pass(&self) {
        let live: Vec<Arc<State>> = {
            let mut bells = self.bells();
            bells.retain(|state| Arc::strong_count(state) > 1);
            bells.clone()
        };
        for state in live {
            if state.rung.load(Ordering::Acquire) {
                let waker = state.take_waker();
                if let Some(waker) = waker {
                    waker.wake();
                }
            }
        }
    }

    /// The pass at shutdown: take the waker of every live bell, waking a rung
    /// bell's and dropping an unrung one's unwoken, so no stored waker
    /// outlives the set. Call it after `shut` is set; the fence pairs with a
    /// wait poll's (see "Shutdown" in the crate docs' implementation notes). Wakes and drops
    /// outside every lock.
    fn last_pass(&self) {
        fence(Ordering::SeqCst);
        let live: Vec<Arc<State>> = self.bells().clone();
        for state in live {
            let rung = state.rung.load(Ordering::Acquire);
            // An unrung bell's waker drops unwoken at the end of the `if`.
            if let Some(waker) = state.take_waker()
                && rung
            {
                waker.wake();
            }
        }
    }
}

/// A set of bells that share one tick.
///
/// Create one `Bells` per program and open bells with [`Bells::bell`]. Dropping
/// it ends the tick.
///
/// Dropping it shuts the set: the [`Tick`] (or, with no tick, the drop
/// itself) runs the last pass, and [`Tick::run`] returns. A bell rung before
/// the drop wakes its waiting future; a future still waiting on an unrung bell
/// is never woken again, and its waker is released. After the drop a wait poll
/// stores no waker. Only a ring that happens-before the drop is delivered, so
/// drop what rings at shutdown first.
#[must_use]
pub struct Bells {
    shared: Arc<Shared>,
}

impl Bells {
    fn shared() -> Arc<Shared> {
        Arc::new(Shared {
            bells: Mutex::new(Vec::new()),
            shut: Arc::new(AtomicBool::new(false)),
            tick_thread: OnceLock::new(),
        })
    }

    /// Creates a bell in the set: the [`Bell`] to ring from the audio thread
    /// and the [`Listener`] a control thread's future waits on.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_bells::Bells;
    ///
    /// let (bells, _tick) = Bells::new();
    /// let (bell, _listener) = bells.bell();
    /// bell.ring();
    /// ```
    pub fn bell(&self) -> (Bell, Listener) {
        self.handle().bell()
    }

    /// Returns a handle that can create bells in this set without owning it.
    ///
    /// Give a handle to code that only needs to open new bells; the [`Bells`]
    /// itself stays with the code that decides when the set shuts down.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_bells::Bells;
    ///
    /// let (bells, _tick) = Bells::new();
    /// let handle = bells.handle();
    /// let (bell, _listener) = handle.bell();
    /// bell.ring();
    /// ```
    pub fn handle(&self) -> BellsHandle {
        BellsHandle {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Wakes the waiting future of every rung bell, on the calling thread.
    ///
    /// Call it where [`Bells::new`] returned no [`Tick`] (`wasm32`), for
    /// example once per frame. Where a `Tick` runs it does nothing, so you can
    /// call it unconditionally.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::future::Future;
    /// use std::pin::pin;
    /// use std::task::{Context, Poll, Waker};
    /// use tutti_rt_bells::Bells;
    ///
    /// let (bells, _tick) = Bells::new();
    /// let (bell, mut listener) = bells.bell();
    /// let mut cx = Context::from_waker(Waker::noop());
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Pending);
    /// bell.ring();
    /// bells.tick(); // a no-op where a `Tick` thread runs
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));
    /// ```
    pub fn tick(&self) {
        tick::inline_pass(&self.shared);
    }
}

/// A handle that makes bells in a [`Bells`] it does not own. Made by
/// [`Bells::handle`]; `Clone`.
///
/// It does not keep the set running: once the [`Bells`] is dropped, a bell it
/// makes is never woken, and a future waiting on its listener stays pending.
#[derive(Clone)]
pub struct BellsHandle {
    shared: Arc<Shared>,
}

impl BellsHandle {
    /// Creates a bell in the set (see [`Bells::bell`]).
    ///
    /// Before it adds the new bell it drops the set's entries for bells whose
    /// [`Bell`] and [`Listener`] have both been dropped, so the set's size
    /// follows the number of live bells.
    pub fn bell(&self) -> (Bell, Listener) {
        let state = Arc::new(State {
            rung: AtomicBool::new(false),
            waker: Mutex::new(None),
            waiting: AtomicBool::new(false),
            shut: Arc::clone(&self.shared.shut),
        });
        {
            let mut bells = self.shared.bells();
            bells.retain(|state| Arc::strong_count(state) > 1);
            bells.push(Arc::clone(&state));
        }
        (
            Bell {
                _control: ControlDrop::new(),
                state: Arc::clone(&state),
                shared: Arc::clone(&self.shared),
            },
            Listener { state },
        )
    }
}

impl Drop for Bells {
    fn drop(&mut self) {
        self.shared.shut.store(true, Ordering::Release);
        fence(Ordering::SeqCst);
        self.shared.wake_tick();
        // With a `Tick`, it runs the last pass on its way out of `run`.
        tick::drop_pass(&self.shared);
    }
}

impl std::fmt::Debug for BellsHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BellsHandle").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Bell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bell").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Listener").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Bells {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Bells")
            .field("bells", &self.shared.bells().len())
            .finish_non_exhaustive()
    }
}

/// The half of a bell that you ring, from the audio thread. Made by
/// [`Bells::bell`].
///
/// `Clone`, `Send` and `Sync`; every clone rings the same bell. Drop it on a
/// control thread: dropping the last clone frees memory, and a debug build
/// panics if that happens on the audio thread.
#[must_use]
pub struct Bell {
    _control: ControlDrop<Bell>,
    state: Arc<State>,
    shared: Arc<Shared>,
}

impl Bell {
    /// Rings the bell.
    ///
    /// It does not allocate, lock or wait, and it never touches a `Waker`. When
    /// a future is waiting it also wakes the tick thread, which is one system
    /// call (a futex wake on Linux) that does not block.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::future::Future;
    /// use std::pin::pin;
    /// use std::task::{Context, Poll, Waker};
    /// use tutti_rt_bells::Bells;
    ///
    /// let (bells, _tick) = Bells::new();
    /// let (bell, mut listener) = bells.bell();
    /// bell.ring();
    /// bell.ring(); // two rings before the future resolves count once
    /// let mut cx = Context::from_waker(Waker::noop());
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Pending);
    /// ```
    #[inline]
    pub fn ring(&self) {
        self.state.rung.swap(true, Ordering::Release);
        // Pairs with the wait poll's fence: the poll stored `waiting` before it,
        // so either this load sees it or the poll sees `rung`.
        fence(Ordering::SeqCst);
        if self.state.waiting.load(Ordering::Acquire) {
            self.shared.wake_tick();
        }
    }
}

impl Clone for Bell {
    fn clone(&self) -> Self {
        Self {
            _control: ControlDrop::new(),
            state: Arc::clone(&self.state),
            shared: Arc::clone(&self.shared),
        }
    }
}

/// The half of a bell that a control thread's future waits on. Made by
/// [`Bells::bell`]; not `Clone`, so one future waits on a bell.
#[must_use]
pub struct Listener {
    state: Arc<State>,
}

impl Listener {
    /// A future that resolves once the bell has rung since the last time one
    /// resolved. Resolving clears the ring, so two rings before it resolve it
    /// once.
    ///
    /// ```
    /// use std::future::Future;
    /// use std::pin::pin;
    /// use std::task::{Context, Poll, Waker};
    /// use tutti_rt_bells::Bells;
    ///
    /// let (bells, _tick) = Bells::new();
    /// let (bell, mut listener) = bells.bell();
    /// bell.ring();
    /// let mut cx = Context::from_waker(Waker::noop());
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Pending);
    /// ```
    pub fn notified(&mut self) -> impl Future<Output = ()> + '_ {
        std::future::poll_fn(|cx| self.poll_rung(cx))
    }

    /// The wait poll of the protocol in the crate docs.
    fn poll_rung(&self, cx: &mut Context<'_>) -> Poll<()> {
        let state = &*self.state;
        if state.rung.swap(false, Ordering::Acquire) {
            return Poll::Ready(());
        }
        if state.shut.load(Ordering::Acquire) {
            // A ring before the shut may land after the swap above.
            return Self::after_shut(state);
        }
        state.store_waker(cx.waker().clone());
        // Pairs with the fence in the ring: a ring after this fence finds
        // `waiting` set; one before it is seen here.
        fence(Ordering::SeqCst);
        if state.rung.load(Ordering::Acquire) {
            state.take_waker();
            state.rung.swap(false, Ordering::Release);
            return Poll::Ready(());
        }
        // The last pass's fence is the other half: it finds the waker stored
        // above, or `shut` is seen here and the waker is not left behind.
        if state.shut.load(Ordering::Acquire) {
            state.take_waker();
            return Self::after_shut(state);
        }
        Poll::Pending
    }

    /// A poll that sees `shut` stores no waker: `Ready` for a ring that
    /// landed before the shut (the load of `shut` acquires it), else
    /// `Pending`.
    fn after_shut(state: &State) -> Poll<()> {
        if state.rung.swap(false, Ordering::Acquire) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

/// The loom model's way in: a set with no tick task, and the tick's body one
/// step at a time.
#[cfg(loom)]
impl Bells {
    /// A set with no tick task, and the [`Ticker`] that steps it.
    pub fn stepped() -> (Self, Ticker) {
        let shared = Self::shared();
        let ticker = Ticker {
            shared: Arc::clone(&shared),
        };
        (Self { shared }, ticker)
    }

    /// Ask the stepped tick to end: its [`Ticker::tick_once`] returns `false`.
    pub fn shut(&self) {
        self.shared.shut.store(true, Ordering::Release);
        fence(Ordering::SeqCst);
        self.shared.wake_tick();
    }
}

/// The tick task's body, stepped by a loom model.
#[cfg(loom)]
pub struct Ticker {
    shared: Arc<Shared>,
}

#[cfg(loom)]
impl Ticker {
    /// The shipped tick step: park until a bell has a waiter or the set is
    /// shut, then one pass. `false` once shut.
    pub fn tick_once(&mut self) -> bool {
        self.shared.tick_once()
    }
}

#[cfg(loom)]
impl std::fmt::Debug for Ticker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ticker").finish_non_exhaustive()
    }
}

// Its threads and `Arc`s are std's: the loom model is `tests/bells_loom.rs`.
#[cfg(all(test, not(loom)))]
mod tests;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
