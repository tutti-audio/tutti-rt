//! Wake an `async` task from the audio callback.
//!
//! The *audio thread* is the thread a sound driver calls to fill each buffer. If it waits, you hear
//! a click. Waking a task the normal way, with [`Waker::wake`], runs your executor's code, which
//! may lock or allocate.
//!
//! Here the audio thread only raises a flag with [`Notifier::notify`], which does not allocate
//! or wait. A thread of your own, running a [`Tick`], sees the flag and calls the `Waker`. The
//! waiting side is a future on a [`Listener`].
//!
//! A notifier is a flag, not a queue: two notifications before the future completes complete it
//! once.
//!
//! # Examples
//!
//! One notification, awaited by blocking the thread:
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
//! // The tick is a loop you run on a thread of your own.
//! let (notifiers, tick) = Notifiers::new();
//! let tick = thread::spawn(move || tick.expect("this target can start a thread").run());
//! let (notifier, mut listener) = notifiers.notifier();
//!
//! // The audio thread notifies; it never touches the waker.
//! let audio = thread::spawn(move || notifier.notify());
//!
//! // A future waits for it (a real program awaits it on an executor).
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
//! # The parts
//!
//! - [`Notifiers`] is the set of notifiers that share one tick, usually one per program.
//! - [`Notifiers::notifier`] makes a [`Notifier`] for the audio thread and a [`Listener`] for the
//!   waiting side.
//! - [`Notifiers::handle`] lets other code make notifiers without owning the set.
//! - [`NotifierList`] notifies all who asked to hear of one thing.
//! - [`Tick`] notices notifications and wakes the waiting futures.
//!
//! # The tick
//!
//! [`Notifiers::new`] returns an `Option<`[`Tick`]`>`. Where a thread can start it is `Some`. Run
//! it with [`Tick::run`] on a thread of your own: it sleeps until a future waits on a raised
//! notifier, wakes it, and returns once the [`Notifiers`] is dropped. The crate starts no thread. A
//! thread that also has other work calls [`Tick::run_once`] in its loop instead. Several threads
//! can take turns at it: a notification wakes the thread of the latest call.
//!
//! On `wasm32`, where no thread can start, it is `None`: call [`Notifiers::tick`] yourself, for
//! example once per frame. Elsewhere `Notifiers::tick` does nothing, so you may call it anywhere.
//!
//! If a `Tick` is `Some` but never run, nothing is woken, and stored wakers are not released when
//! the set is dropped.
//!
//! # Shutting down
//!
//! Dropping the [`Notifiers`] wakes the futures waiting on raised notifiers and releases the
//! others. Only a notification that happens before the drop is sure to be delivered. So drop every
//! [`Notifier`], or stop the thread that notifies, before you drop the [`Notifiers`].
//!
//! Drop a [`Notifier`] on a control thread (any thread but the audio thread). The last clone to
//! drop frees memory, and a debug build panics if that happens in a `RealtimeScope`.
//!
//! # Platform-specific behavior
//!
//! A notification never waits. One that wakes the tick tries to read which thread that is, and
//! gives up where it would have to wait, since a later tick then sees the notification by itself.
//!
//! On Linux, Android, Windows and Apple targets `unpark` takes no lock. On the Unix targets
//! where std parks a thread with a mutex, such as illumos and Solaris, it takes that mutex.

// How a notification reaches its waiter.
//
// Each notifier has a flag (`raised`) and a slot for one `Waker`.
//
// **notify** (audio thread): set `raised` (a swap), make a `SeqCst` fence, then
// unpark the tick thread only if `waiting` is set. A notifier nobody
// waits on costs a swap, a fence and a load.
//
// **tick pass**: for each notifier with `raised` set and a waker stored, take the waker and wake
// it. A pass never clears `raised`; only the waiting side does. The tick thread parks until the set
// is shut or some notifier is raised and has a stored waker. So a raised notifier with nobody
// waiting does not make it spin, and a pass that took a waker leaves nothing pending.
//
// **wait poll** (control side):
//
// 1. if `raised.swap(false)`, the poll is `Ready`;
// 2. otherwise store the context's waker;
// 3. make a fence, then check `raised` again: if it is set, take the waker back, clear `raised` and
//    return `Ready`; otherwise `Pending`.
//
// The ordering:
//
// The poll's fence and the notification's are a store-load pair. The poll stores `waiting`, fences,
// loads `raised`; the notification stores `raised`, fences, loads `waiting`. So either the poll
// sees the notification in step 3, or the notification sees `waiting` and unparks the tick, whose
// next pass wakes the waker.
//
// Step 3 covers a notification and a pass that both land before step 2. A wake that finds the flag
// already cleared is spurious, and the future polls again.
//
// Every write to `raised` is a swap. A plain store racing the waiting side's swap is a case loom
// orders inside the swap's read-modify-write, and its model then loses a notification that no
// execution of the swap loses.
//
// Waking the tick:
//
// `Thread::unpark` makes std's park token available, and a
// `park` that finds it returns at once. So a notification that races the
// tick's park is never lost. The tick checks its condition after every return, which absorbs a
// stale token or a spurious wake.
//
// The notification's fence is the only one the wake-up needs. The tick makes one when it records
// its thread, so a notification that finds no thread yet has its `raised` seen by the tick's first
// check.
//
// Which thread is unparked is in `tick_threads.rs`. The audio thread tries to read it and never
// waits: it gives up only while a later thread is being recorded, which sees `raised` itself.
//
// What `unpark` costs on the audio thread:
//
// It is one atomic swap, and a wake only when the thread is parked:
//
// - a futex wake on Linux, Android, Windows and `wasm32` with atomics;
// - a libdispatch semaphore signal on Apple targets.
//
// It takes no lock and allocates nothing there. Other Unix targets that std parks with a mutex and
// a condition variable (such as illumos and Solaris) take that mutex, so a notification is not
// lock-free there.
//
// Shutdown:
//
// Dropping the `Notifiers` sets `shut` and runs one **last pass** over every live notifier: on
// the thread of the tick when it notices the drop, or, where there is no tick, in the drop itself.
//
// The last pass takes every stored waker. A raised notifier's waker is woken. An unraised one's is
// dropped unwoken, which breaks the cycle a parked future makes (executor task, future,
// `Listener`, its state, stored waker, task).
//
// After `shut`, a wait poll never leaves a waker stored. Step 2 is skipped when `shut` is already
// set, and a poll that stored one checks `shut` after step 3's fence and takes the waker back.
//
// `shut`'s store, a fence, then the last pass's takes pair with the poll's store of the waker, a
// fence, then its load of `shut`. So either the last pass finds the waker, or the poll sees `shut`
// and removes it itself.
//
// A notification concurrent with the drop can land after the last pass read the notifier unraised.
// Its waker is released unwoken, and the future stays parked under an executor that outlives the
// set.

#![forbid(unsafe_code)]

// The protocol above is checked with loom: `tests/notify_loom.rs`.

use std::sync::PoisonError;
use std::task::{Context, Poll, Waker};

use tutti_rt_scope::ControlDrop;

pub use list::NotifierList;

use crate::sync::{Arc, AtomicBool, Mutex, MutexGuard, Ordering, fence};
use crate::tick_threads::TickThreads;

mod list;
mod sync;
#[cfg_attr(loom, path = "tick_stepped.rs")]
#[cfg_attr(all(not(loom), target_arch = "wasm32"), path = "tick_inline.rs")]
#[cfg_attr(all(not(loom), not(target_arch = "wasm32")), path = "tick_thread.rs")]
mod tick;
#[cfg(any(loom, not(target_arch = "wasm32")))]
mod tick_body;
mod tick_threads;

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
    /// The `Listener` is dropped.
    closed: AtomicBool,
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
    /// The thread of the latest tick step. None where no thread runs one.
    tick_threads: TickThreads,
}

impl Shared {
    /// Wakes the tick thread if it is parked, or makes its next park return at
    /// once. Call it after a `SeqCst` fence that follows the write the tick
    /// reads. It does not allocate or wait: `Thread::unpark` is one atomic swap,
    /// plus a futex wake (a libdispatch semaphore signal on Apple targets) only
    /// when the thread is parked.
    fn wake_tick(&self) {
        self.tick_threads.unpark();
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
        // Only the raised ones are kept, so that a pass over many idle notifiers copies none.
        let raised: Vec<Arc<State>> = {
            let mut notifiers = self.notifiers();
            notifiers.retain(|state| Arc::strong_count(state) > 1);
            let raised = notifiers
                .iter()
                .filter(|state| state.raised.load(Ordering::Acquire));
            raised.cloned().collect()
        };
        for state in raised {
            let waker = state.take_waker();
            if let Some(waker) = waker {
                waker.wake();
            }
        }
    }

    /// The pass at shutdown: take the waker of every live notifier, waking a raised
    /// notifier's and dropping an unraised one's unwoken, so no stored waker
    /// outlives the set. Call it after `shut` is set; the fence pairs with a
    /// wait poll's (see "Shutdown" at the top of the file). Wakes and drops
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
/// Make notifiers with [`Notifiers::notifier`]. Dropping the set ends the tick: the [`Tick`], or
/// the drop itself where there is none, runs the last pass. [`Tick::run`] returns then, and
/// [`Tick::run_once`] returns `false`.
///
/// # Examples
///
/// A set, its tick on a thread, and the shutdown:
///
/// ```
/// use tutti_rt_notify::Notifiers;
///
/// let (notifiers, tick) = Notifiers::new();
/// let ticker = std::thread::spawn(move || tick.map(|tick| tick.run()));
/// let (notifier, _listener) = notifiers.notifier();
/// notifier.notify();
/// drop(notifier);
/// drop(notifiers); // ends the tick
/// ticker.join().unwrap();
/// ```
///
/// A notification made before the set is dropped still reaches its future:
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
/// drop(notifiers);
/// let mut cx = Context::from_waker(Waker::noop());
/// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));
/// ```
///
/// # Shutting down
///
/// A notifier raised before the drop wakes its waiting future. A future still waiting on an
/// unraised notifier is never woken again, and its waker is released. After the drop a poll stores
/// no waker. Only a notification that happens before the drop is delivered, so drop what notifies
/// first.
#[must_use]
pub struct Notifiers {
    shared: Arc<Shared>,
}

impl Notifiers {
    fn shared() -> Arc<Shared> {
        Arc::new(Shared {
            notifiers: Mutex::new(Vec::new()),
            shut: Arc::new(AtomicBool::new(false)),
            tick_threads: TickThreads::new(),
        })
    }

    /// Creates a notifier: the [`Notifier`] for the audio thread and the [`Listener`] that a
    /// control thread's future waits on.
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

    /// Returns a handle that makes notifiers in this set without owning it.
    ///
    /// Give one to code that only needs to open notifiers. The set stays with the code that decides
    /// when to shut it down.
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
    /// Call it where [`Notifiers::new`] returned no [`Tick`] (`wasm32`), for example once per
    /// frame. Where a `Tick` runs it does nothing, so you can call it anywhere.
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
    /// notifiers.tick(); // does nothing where a `Tick` thread runs
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));
    /// ```
    pub fn tick(&self) {
        tick::inline_pass(&self.shared);
    }
}

/// A handle that makes notifiers in a [`Notifiers`] it does not own. Made by
/// [`Notifiers::handle`].
///
/// It does not keep the set running. Once the [`Notifiers`] is dropped, a notifier it makes is
/// never woken, and a future waiting on its listener stays pending.
///
/// # Examples
///
/// A handle that outlives its set:
///
/// ```
/// use std::future::Future;
/// use std::pin::pin;
/// use std::task::{Context, Poll, Waker};
/// use tutti_rt_notify::Notifiers;
///
/// let (notifiers, _tick) = Notifiers::new();
/// let handle = notifiers.handle();
/// drop(notifiers);
/// let (_notifier, mut listener) = handle.notifier();
/// let mut cx = Context::from_waker(Waker::noop());
/// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Pending);
/// ```
#[derive(Clone)]
pub struct NotifiersHandle {
    shared: Arc<Shared>,
}

impl NotifiersHandle {
    /// Creates a notifier in the set, as [`Notifiers::notifier`] does.
    ///
    /// It first forgets the notifiers whose [`Notifier`] and [`Listener`] have both been dropped,
    /// so the set's size follows the number of live notifiers.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_notify::Notifiers;
    ///
    /// let (notifiers, _tick) = Notifiers::new();
    /// let (notifier, _listener) = notifiers.handle().notifier();
    /// notifier.notify();
    /// ```
    pub fn notifier(&self) -> (Notifier, Listener) {
        let state = Arc::new(State {
            raised: AtomicBool::new(false),
            waker: Mutex::new(None),
            waiting: AtomicBool::new(false),
            shut: Arc::clone(&self.shared.shut),
            closed: AtomicBool::new(false),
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
        // With a `Tick`, that runs the last pass when it notices the drop.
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

/// The sending half of a notifier, for the audio thread. Made by [`Notifiers::notifier`].
///
/// Every clone notifies the same notifier. Drop it on a control thread: dropping the last clone
/// frees memory, and a debug build panics if that happens in a `RealtimeScope`.
///
/// # Examples
///
/// A clone raises the same flag:
///
/// ```
/// use std::future::Future;
/// use std::pin::pin;
/// use std::task::{Context, Poll, Waker};
/// use tutti_rt_notify::Notifiers;
///
/// let (notifiers, _tick) = Notifiers::new();
/// let (notifier, mut listener) = notifiers.notifier();
/// notifier.clone().notify();
/// let mut cx = Context::from_waker(Waker::noop());
/// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));
/// ```
#[must_use]
pub struct Notifier {
    _control: ControlDrop<Notifier>,
    state: Arc<State>,
    shared: Arc<Shared>,
}

impl Notifier {
    /// Notifies the listener. It never allocates or waits, and never touches a `Waker`.
    ///
    /// When a future is waiting it also wakes the tick thread, which is one system call that does
    /// not block (a futex wake on Linux). See
    /// [what `unpark` costs](crate#what-unpark-costs-on-the-audio-thread) for other targets.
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
    /// notifier.notify(); // two notifications before the future completes count once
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

impl Notifier {
    /// Returns whether the [`Listener`] or the [`Notifiers`] is dropped, so that there is no use in
    /// notifying any more. It stays `true`.
    ///
    /// After the drop of the [`Notifiers`] alone, a notification still completes the next poll of
    /// the listener, and the last pass of the [`Tick`] may wake a future that waits.
    ///
    /// Something that keeps many notifiers to notify them all can drop the closed ones.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_notify::Notifiers;
    ///
    /// let (notifiers, _tick) = Notifiers::new();
    /// let (notifier, listener) = notifiers.notifier();
    /// assert!(!notifier.is_closed());
    /// drop(listener);
    /// assert!(notifier.is_closed());
    /// ```
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.state.closed.load(Ordering::Acquire) || self.state.shut.load(Ordering::Acquire)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.state.closed.store(true, Ordering::Release);
        // Outside the lock: the drop of a waker is the executor's code.
        let waker = self.state.take_waker();
        drop(waker);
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

/// The waiting half of a notifier. Made by [`Notifiers::notifier`].
///
/// It is not `Clone`, so one future waits on a notifier at a time.
#[must_use]
pub struct Listener {
    state: Arc<State>,
}

impl Listener {
    /// Returns a future that completes once the notifier has been notified.
    ///
    /// Completing clears the flag, so two notifications before it complete it once. A notification
    /// made before you call this is not lost.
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
    /// let mut cx = Context::from_waker(Waker::noop());
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Ready(()));
    /// assert_eq!(pin!(listener.notified()).poll(&mut cx), Poll::Pending);
    /// ```
    pub fn notified(&mut self) -> impl Future<Output = ()> + '_ {
        std::future::poll_fn(|cx| self.poll_raised(cx))
    }

    /// The wait poll of the protocol at the top of the file.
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

    /// The start of a step alone: the calling thread becomes the one a notification unparks.
    pub fn record(&mut self) {
        self.shared.tick_threads.record();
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
