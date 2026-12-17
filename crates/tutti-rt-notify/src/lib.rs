//! Wake an `async` task from the audio thread.
//!
//! The **audio thread** is the thread a sound driver calls to fill each buffer.
//! It has a deadline of a few milliseconds, so code that runs on it must not
//! allocate, free memory, take a lock or wait for another thread; an
//! executor's [`Waker::wake`] may do any of those. A **control thread** is any
//! other thread, where all of that is fine.
//!
//! The audio thread calls [`Notifier::notify`], which does not allocate, lock or
//! wait. A [`Listener`] on the other side is a future that completes after the
//! notification. A [`Tick`], run on a thread you start, notices the notification and calls the
//! waiting task's `Waker`, so no executor code ever runs on the audio thread.
//! A notifier is a flag, not a queue: two notifications before the future completes
//! complete it once.
//!
//! [`Notifiers`], one per program, is the set of notifiers that share one tick.
//! Dropping it wakes the futures waiting on raised notifiers and releases the rest. A
//! notification that happens after the [`Notifiers`] is dropped may be lost, so drop every
//! [`Notifier`] (or stop the thread that notifies) before you drop the [`Notifiers`].
//!
//! # The tick
//!
//! [`Notifiers::new`] returns the set and an `Option<`[`Tick`]`>`. Where a thread can
//! start it is `Some`: an inert value you run on a thread of your own with
//! [`Tick::run`], which sleeps until a notifier has a waiting future, wakes it, and
//! returns once the [`Notifiers`] is dropped. Join that thread after the drop; this
//! crate starts none. On `wasm32`, where no thread can start, it is `None` and
//! you call [`Notifiers::tick`] yourself, for example once per frame. On other
//! targets `Notifiers::tick` does nothing, so you can call it unconditionally.
//!
//! # Examples
//!
//! ```
//! use std::pin::pin;
//! use std::sync::Arc;
//! use std::task::{Context, Poll, Wake, Waker};
//! use std::thread;
//!
//! use tutti_rt_notify::Notifiers;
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
//! let (notifiers, tick) = Notifiers::new();
//! let tick = thread::spawn(move || tick.expect("this target can start a thread").run());
//! let (notifier, mut listener) = notifiers.notifier();
//!
//! // The audio thread notifies; it never touches the waker.
//! let audio = thread::spawn(move || notifier.notify());
//!
//! // A future waits for the notification (a real program awaits it on an executor).
//! let waker = Waker::from(Arc::new(Unpark(thread::current())));
//! let mut cx = Context::from_waker(&waker);
//! let mut raised = pin!(listener.notified());
//! while raised.as_mut().poll(&mut cx) == Poll::Pending {
//!     thread::park();
//! }
//!
//! audio.join().unwrap();
//! drop(notifiers); // ends the tick
//! tick.join().unwrap();
//! ```
//!
//! # Implementation notes
//!
//! The protocol the loom model checks.
//!
//! Each notifier has a flag (`raised`) and a slot for one `Waker`.
//!
//! - **notify** (audio thread): set `raised` (a swap), fence, then, only if
//!   `waiting` is set, [`Thread::unpark`] the tick thread. A notifier nobody waits
//!   on costs a swap, a fence and a load: it never wakes the tick.
//! - **tick pass**: for each notifier, if `raised` is set **and** a waker is stored,
//!   take the waker and wake it. A pass never clears `raised`: only the wait side
//!   does. The tick thread [parks](std::thread::park) until the set is shut or
//!   some notifier is raised and has a stored waker, so a raised notifier with nobody waiting
//!   does not make it spin, and a pass that took a waker leaves nothing pending.
//! - **wait poll** (control side):
//!   1. if `raised.swap(false)`, the poll is `Ready`;
//!   2. otherwise store the context's waker;
//!   3. fence, then check `raised` again: if it is set, take the waker back,
//!      clear `raised` and return `Ready`; otherwise `Pending`.
//!
//! The wait poll's fence and the notification's are the store-load pair (the poll
//! stores `waiting`, fences, loads `raised`; the notification stores `raised`, fences, loads
//! `waiting`): either the poll sees the notification in step 3, or the notification sees
//! `waiting` and unparks the tick, whose pass after it wakes the waker. A notification and a
//! pass that both land before step 2 are the case step 3 closes. A wake that
//! finds the flag already cleared is a spurious wake, which the future absorbs
//! by polling again. Two notifications before one resolve resolve once: the flag is one
//! bit, and the second notification finds the tick parked or the waker gone.
//!
//! Every write to `raised` is a swap: a plain store racing the wait side's swap is a case loom
//! orders inside the swap's read-modify-write, and its model then loses a
//! notification no execution of the swap has.
//!
//! The tick thread is woken by std's park token: [`Thread::unpark`] makes the
//! token available if it is not, and a [`park`](std::thread::park) that finds it
//! returns at once. A notification that races the tick's park is therefore never lost,
//! and the tick checks its condition again after every return, which absorbs a
//! stale token or a spurious wake. The notification's fence is the only one the wake-up
//! needs; the tick adds one when it records its thread, so a notification that finds no
//! thread yet has its `raised` seen by the tick's first check.
//!
//! What `Thread::unpark` costs on the audio thread depends on the target. It
//! is one atomic swap, and a wake only when the thread is parked: a futex wake
//! on Linux, Android, Windows and `wasm32` with atomics, a libdispatch
//! semaphore signal on Apple targets. It takes no lock and allocates nothing
//! there. On the other unix targets that std parks with a mutex and a condition
//! variable (such as illumos and Solaris) the wake takes that mutex, so a notification
//! is not lock-free there.
//!
//! # Shutdown
//!
//! Dropping the [`Notifiers`] sets `shut` and runs one **last pass** over every
//! live notifier: on the tick's way out of [`Tick::run`], or, with no
//! tick, in the drop itself. The last pass takes every stored waker.
//! A raised notifier's waker is woken, as in a pass; an unraised notifier's is dropped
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
//! Only a notification that happens-before the drop is delivered. A notification concurrent
//! with it can land after the last pass read the notifier unraised: its waker is
//! released unwoken, and the future stays parked under an executor that
//! outlives the set.
//!
//! The protocol is checked with the loom model checker (see
//! `tests/notify_loom.rs` in the repository).
//!
//! # Drops
//!
//! A [`Notifier`] holds an `Arc` of its notifier's state, so the last clone to drop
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

/// One notifier's state, shared by its [`Notifier`] clones and its [`Listener`].
struct State {
    /// Raised since the listener last resolved.
    raised: AtomicBool,
    /// The waker of the future waiting on the notifier. Control-side threads only.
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

/// What the ticks and the notifiers share.
struct Shared {
    notifiers: Mutex<Vec<Arc<State>>>,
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

    fn notifiers(&self) -> MutexGuard<'_, Vec<Arc<State>>> {
        self.notifiers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// One pass: wake the waker of every raised notifier that has one, and forget
    /// the notifiers whose both sides are gone. Wakes outside every lock, since a
    /// `Waker` may do anything, including poll the listener.
    fn pass(&self) {
        let live: Vec<Arc<State>> = {
            let mut notifiers = self.notifiers();
            notifiers.retain(|state| Arc::strong_count(state) > 1);
            notifiers.clone()
        };
        for state in live {
            if state.raised.load(Ordering::Acquire) {
                let waker = state.take_waker();
                if let Some(waker) = waker {
                    waker.wake();
                }
            }
        }
    }

    /// The pass at shutdown: take the waker of every live notifier, waking a raised
    /// notifier's and dropping an unraised one's unwoken, so no stored waker
    /// outlives the set. Call it after `shut` is set; the fence pairs with a
    /// wait poll's (see "Shutdown" in the crate docs' implementation notes). Wakes and drops
    /// outside every lock.
    fn last_pass(&self) {
        fence(Ordering::SeqCst);
        let live: Vec<Arc<State>> = self.notifiers().clone();
        for state in live {
            let raised = state.raised.load(Ordering::Acquire);
            // An unraised notifier's waker drops unwoken at the end of the `if`.
            if let Some(waker) = state.take_waker()
                && raised
            {
                waker.wake();
            }
        }
    }
}

/// A set of notifiers that share one tick.
///
/// Create one `Notifiers` per program and open notifiers with [`Notifiers::notifier`]. Dropping
/// it ends the tick.
///
/// Dropping it shuts the set: the [`Tick`] (or, with no tick, the drop
/// itself) runs the last pass, and [`Tick::run`] returns. A notifier raised before
/// the drop wakes its waiting future; a future still waiting on an unraised notifier
/// is never woken again, and its waker is released. After the drop a wait poll
/// stores no waker. Only a notification that happens-before the drop is delivered, so
/// drop what notifies at shutdown first.
#[must_use]
pub struct Notifiers {
    shared: Arc<Shared>,
}

impl Notifiers {
    fn shared() -> Arc<Shared> {
        Arc::new(Shared {
            notifiers: Mutex::new(Vec::new()),
            shut: Arc::new(AtomicBool::new(false)),
            tick_thread: OnceLock::new(),
        })
    }

    /// Creates a notifier in the set: the [`Notifier`] to notify from the audio thread
    /// and the [`Listener`] a control thread's future waits on.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_notify::Notifiers;
    ///
    /// let (notifiers, _tick) = Notifiers::new();
    /// let (notifier, _listener) = notifiers.notifier();
    /// notifier.notify();
    /// ```
    pub fn notifier(&self) -> (Notifier, Listener) {
        self.handle().notifier()
    }

    /// Returns a handle that can create notifiers in this set without owning it.
    ///
    /// Give a handle to code that only needs to open new notifiers; the [`Notifiers`]
    /// itself stays with the code that decides when the set shuts down.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_notify::Notifiers;
    ///
    /// let (notifiers, _tick) = Notifiers::new();
    /// let handle = notifiers.handle();
    /// let (notifier, _listener) = handle.notifier();
    /// notifier.notify();
    /// ```
    pub fn handle(&self) -> NotifiersHandle {
        NotifiersHandle {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Wakes the waiting future of every raised notifier, on the calling thread.
    ///
    /// Call it where [`Notifiers::new`] returned no [`Tick`] (`wasm32`), for
    /// example once per frame. Where a `Tick` runs it does nothing, so you can
    /// call it unconditionally.
    ///
    /// # Examples
    ///
    /// ```
    /// use std::future::Future;
    /// use std::pin::pin;
    /// use std::task::{Context, Poll, Waker};
    /// use tutti_rt_notify::Notifiers;
    ///
    /// let (notifiers, _tick) = Notifiers::new();
    /// let (notifier, mut listener) = notifiers.notifier();
    /// let mut cx = Context::from_waker(Waker::noop());
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Pending);
    /// notifier.notify();
    /// notifiers.tick(); // a no-op where a `Tick` thread runs
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));
    /// ```
    pub fn tick(&self) {
        tick::inline_pass(&self.shared);
    }
}

/// A handle that makes notifiers in a [`Notifiers`] it does not own. Made by
/// [`Notifiers::handle`]; `Clone`.
///
/// It does not keep the set running: once the [`Notifiers`] is dropped, a notifier it
/// makes is never woken, and a future waiting on its listener stays pending.
#[derive(Clone)]
pub struct NotifiersHandle {
    shared: Arc<Shared>,
}

impl NotifiersHandle {
    /// Creates a notifier in the set (see [`Notifiers::notifier`]).
    ///
    /// Before it adds the new notifier it drops the set's entries for notifiers whose
    /// [`Notifier`] and [`Listener`] have both been dropped, so the set's size
    /// follows the number of live notifiers.
    pub fn notifier(&self) -> (Notifier, Listener) {
        let state = Arc::new(State {
            raised: AtomicBool::new(false),
            waker: Mutex::new(None),
            waiting: AtomicBool::new(false),
            shut: Arc::clone(&self.shared.shut),
        });
        {
            let mut notifiers = self.shared.notifiers();
            notifiers.retain(|state| Arc::strong_count(state) > 1);
            notifiers.push(Arc::clone(&state));
        }
        (
            Notifier {
                _control: ControlDrop::new(),
                state: Arc::clone(&state),
                shared: Arc::clone(&self.shared),
            },
            Listener { state },
        )
    }
}

impl Drop for Notifiers {
    fn drop(&mut self) {
        self.shared.shut.store(true, Ordering::Release);
        fence(Ordering::SeqCst);
        self.shared.wake_tick();
        // With a `Tick`, it runs the last pass on its way out of `run`.
        tick::drop_pass(&self.shared);
    }
}

impl std::fmt::Debug for NotifiersHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NotifiersHandle").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Notifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Notifier").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Listener {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Listener").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Notifiers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Notifiers")
            .field("notifiers", &self.shared.notifiers().len())
            .finish_non_exhaustive()
    }
}

/// The half of a notifier that you notify through, from the audio thread. Made by
/// [`Notifiers::notifier`].
///
/// `Clone`, `Send` and `Sync`; every clone notifies the same notifier. Drop it on a
/// control thread: dropping the last clone frees memory, and a debug build
/// panics if that happens on the audio thread.
#[must_use]
pub struct Notifier {
    _control: ControlDrop<Notifier>,
    state: Arc<State>,
    shared: Arc<Shared>,
}

impl Notifier {
    /// Notifies the listener.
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
    /// use tutti_rt_notify::Notifiers;
    ///
    /// let (notifiers, _tick) = Notifiers::new();
    /// let (notifier, mut listener) = notifiers.notifier();
    /// notifier.notify();
    /// notifier.notify(); // two notifications before the future resolves count once
    /// let mut cx = Context::from_waker(Waker::noop());
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Pending);
    /// ```
    #[inline]
    pub fn notify(&self) {
        self.state.raised.swap(true, Ordering::Release);
        // Pairs with the wait poll's fence: the poll stored `waiting` before it,
        // so either this load sees it or the poll sees `raised`.
        fence(Ordering::SeqCst);
        if self.state.waiting.load(Ordering::Acquire) {
            self.shared.wake_tick();
        }
    }
}

impl Clone for Notifier {
    fn clone(&self) -> Self {
        Self {
            _control: ControlDrop::new(),
            state: Arc::clone(&self.state),
            shared: Arc::clone(&self.shared),
        }
    }
}

/// The half of a notifier that a control thread's future waits on. Made by
/// [`Notifiers::notifier`]; not `Clone`, so one future waits on a notifier.
#[must_use]
pub struct Listener {
    state: Arc<State>,
}

impl Listener {
    /// A future that resolves once the notifier has raised since the last time one
    /// resolved. Resolving clears the notification, so two notifications before it resolve it
    /// once.
    ///
    /// ```
    /// use std::future::Future;
    /// use std::pin::pin;
    /// use std::task::{Context, Poll, Waker};
    /// use tutti_rt_notify::Notifiers;
    ///
    /// let (notifiers, _tick) = Notifiers::new();
    /// let (notifier, mut listener) = notifiers.notifier();
    /// notifier.notify();
    /// let mut cx = Context::from_waker(Waker::noop());
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Pending);
    /// ```
    pub fn notified(&mut self) -> impl Future<Output = ()> + '_ {
        std::future::poll_fn(|cx| self.poll_raised(cx))
    }

    /// The wait poll of the protocol in the crate docs.
    fn poll_raised(&self, cx: &mut Context<'_>) -> Poll<()> {
        let state = &*self.state;
        if state.raised.swap(false, Ordering::Acquire) {
            return Poll::Ready(());
        }
        if state.shut.load(Ordering::Acquire) {
            // A notification before the shut may land after the swap above.
            return Self::after_shut(state);
        }
        state.store_waker(cx.waker().clone());
        // Pairs with the fence in the notification: a notification after this fence finds
        // `waiting` set; one before it is seen here.
        fence(Ordering::SeqCst);
        if state.raised.load(Ordering::Acquire) {
            state.take_waker();
            state.raised.swap(false, Ordering::Release);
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

    /// A poll that sees `shut` stores no waker: `Ready` for a notification that
    /// landed before the shut (the load of `shut` acquires it), else
    /// `Pending`.
    fn after_shut(state: &State) -> Poll<()> {
        if state.raised.swap(false, Ordering::Acquire) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }
}

/// The loom model's way in: a set with no tick task, and the tick's body one
/// step at a time.
#[cfg(loom)]
impl Notifiers {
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
    /// The shipped tick step: park until a notifier has a waiter or the set is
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

// Its threads and `Arc`s are std's: the loom model is `tests/notify_loom.rs`.
#[cfg(all(test, not(loom)))]
mod tests;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
