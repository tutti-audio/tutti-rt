//! [`Mutex`], [`RwLock`] and [`Condvar`] that catch a lock taken on the audio thread.
//!
//! The *audio thread* is the thread a sound driver calls to fill each buffer. If it waits for a
//! lock that another thread has, the buffer can be late and you hear a click.
//!
//! These are std's locks with two changes. In a debug build, every call that can wait panics inside
//! a [`RealtimeScope`] (which marks the audio callback), and the message names the call. And a
//! poisoned lock is recovered, so no call returns a poison error.
//!
//! # Examples
//!
//! ```
//! use tutti_rt_lock::Mutex;
//!
//! let counter = Mutex::new(0);
//! *counter.lock() += 1;
//! assert_eq!(counter.into_inner(), 1);
//! ```
//!
//! On the audio thread, only try:
//!
//! ```
//! use tutti_rt_lock::Mutex;
//! use tutti_rt_scope::RealtimeScope;
//!
//! let level = Mutex::new(0.5_f32);
//! let _block = RealtimeScope::enter();
//! assert_eq!(level.try_lock().map(|level| *level), Some(0.5));
//! ```
//!
//! # Which lock should you use?
//!
//! - One thread at a time: [`Mutex`].
//! - Many readers or one writer: [`RwLock`].
//! - Sleeping until another thread changes something: [`Condvar`].
//!
//! The `try_lock`, `try_read` and `try_write` calls never wait, so the audio thread may use them.
//! To move data to or from the audio thread without any lock, see the other `tutti-rt` crates.
//!
//! # Poisoned locks
//!
//! std marks a lock *poisoned* when a thread panics while it has it. These locks hand out the guard
//! anyway. So keep the value inside valid at every point where a panic can happen: the guard does
//! not repair a half-written state.
//!
//! # Crate features
//!
//! - `rtsan`: turns on the feature of that name in `tutti-rt-scope`.
//!
//! The crate needs `std`. It has no `unsafe` code.

#![forbid(unsafe_code)]

// The wrapped types are std's under every cfg: a loom model that needs loom's `Mutex` names it
// itself.

use std::fmt;
use std::sync::{
    self, MutexGuard, PoisonError, RwLockReadGuard, RwLockWriteGuard, WaitTimeoutResult,
};
use std::time::Duration;

use tutti_rt_scope::RealtimeScope;

/// A mutual-exclusion lock that panics, in a debug build, if you wait for it in an audio callback.
///
/// It wraps [`std::sync::Mutex`] and hands out its [`MutexGuard`], so [`std::sync::Condvar`] works
/// with it too. Unlike std's, [`lock`](Self::lock) returns the guard even if an earlier holder
/// panicked.
///
/// # Examples
///
/// ```
/// use tutti_rt_lock::Mutex;
///
/// let counter = Mutex::new(0);
/// *counter.lock() += 1;
/// assert_eq!(counter.into_inner(), 1);
/// ```
#[derive(Default)]
pub struct Mutex<T: ?Sized>(sync::Mutex<T>);

impl<T> Mutex<T> {
    /// Creates an unlocked lock around `value`.
    ///
    /// See [`Mutex`](Self#examples) for an example.
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self(sync::Mutex::new(value))
    }

    /// Creates a lock and locks it once, so that no later [`lock`](Self::lock) allocates.
    ///
    /// On some targets std's `Mutex` allocates the first time it is locked: on macOS it boxes a
    /// `pthread_mutex_t` then. Use this constructor, on a control thread, for a lock that a thread
    /// which must not allocate will take, such as an audio callback or an input delivery thread.
    ///
    /// Where std's mutex needs no heap, this is [`new`](Self::new) plus one uncontended lock. It is
    /// not `const`, and it takes the lock.
    ///
    /// # Panics
    ///
    /// In a debug build, inside a [`RealtimeScope`].
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_lock::Mutex;
    ///
    /// let queue = Mutex::new_initialized(Vec::<u8>::new());
    /// queue.lock().push(1);
    /// assert_eq!(queue.into_inner(), [1]);
    /// ```
    #[must_use]
    pub fn new_initialized(value: T) -> Self {
        let lock = Self::new(value);
        drop(lock.lock());
        lock
    }

    /// Consumes the lock and returns the value, even if a holder panicked.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_lock::Mutex;
    ///
    /// let lock = Mutex::new(440);
    /// assert_eq!(lock.into_inner(), 440);
    /// ```
    pub fn into_inner(self) -> T {
        self.0.into_inner().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<T: ?Sized> Mutex<T> {
    /// Waits until the lock is free and returns its guard.
    ///
    /// A poisoned lock returns its guard like any other.
    ///
    /// # Panics
    ///
    /// In a debug build, inside a [`RealtimeScope`]. It may also panic or deadlock if this thread
    /// already has the lock, as std's `Mutex` does.
    ///
    /// # Examples
    ///
    /// Inside an audio block it panics in a debug build:
    ///
    /// ```
    /// use tutti_rt_lock::Mutex;
    /// use tutti_rt_scope::RealtimeScope;
    ///
    /// let lock = Mutex::new(0);
    /// let _block = RealtimeScope::enter();
    /// let waited = std::panic::catch_unwind(|| drop(lock.lock()));
    /// assert_eq!(waited.is_err(), cfg!(debug_assertions));
    /// ```
    pub fn lock(&self) -> MutexGuard<'_, T> {
        check_not_blocking("Mutex::lock");
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns the guard if the lock is free now, or `None` if another thread has it.
    ///
    /// It never waits, so an audio callback may call it. A poisoned lock returns its guard.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_lock::Mutex;
    ///
    /// let lock = Mutex::new(1);
    /// let guard = lock.try_lock().expect("free");
    /// assert!(lock.try_lock().is_none());
    /// drop(guard);
    /// assert_eq!(lock.try_lock().as_deref(), Some(&1));
    /// ```
    pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        match self.0.try_lock() {
            Ok(guard) => Some(guard),
            Err(sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(sync::TryLockError::WouldBlock) => None,
        }
    }

    /// Returns the value through `&mut self`, without locking.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_lock::Mutex;
    ///
    /// let mut lock = Mutex::new(1);
    /// *lock.get_mut() = 2;
    /// assert_eq!(*lock.lock(), 2);
    /// ```
    pub fn get_mut(&mut self) -> &mut T {
        self.0.get_mut().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<T> From<T> for Mutex<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

impl<T: ?Sized + fmt::Debug> fmt::Debug for Mutex<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A reader-writer lock that panics, in a debug build, if you wait for it in an audio callback.
///
/// Many readers, or one writer, can have it at once. It wraps [`std::sync::RwLock`] and hands out
/// its guards. Unlike std's, [`read`](Self::read) and [`write`](Self::write) return the guard even
/// if an earlier holder panicked.
///
/// # Examples
///
/// ```
/// use tutti_rt_lock::RwLock;
///
/// let live = RwLock::new(true);
/// *live.write() = false;
/// assert!(!*live.read());
/// ```
pub struct RwLock<T: ?Sized>(sync::RwLock<T>);

impl<T> RwLock<T> {
    /// Creates an unlocked lock around `value`.
    ///
    /// See [`RwLock`](Self#examples) for an example.
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self(sync::RwLock::new(value))
    }
}

impl<T: ?Sized> RwLock<T> {
    /// Waits until no writer has the lock and returns a shared guard.
    ///
    /// A poisoned lock returns its guard like any other.
    ///
    /// # Panics
    ///
    /// In a debug build, inside a [`RealtimeScope`]. It may also panic if this thread already has
    /// the lock, as std's `RwLock` does.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_lock::RwLock;
    ///
    /// let lock = RwLock::new(3);
    /// let (a, b) = (lock.read(), lock.read());
    /// assert_eq!(*a + *b, 6);
    /// ```
    pub fn read(&self) -> RwLockReadGuard<'_, T> {
        check_not_blocking("RwLock::read");
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Returns a shared guard if no writer has the lock now, or `None`.
    ///
    /// It never waits, so an audio callback may call it. A poisoned lock returns its guard.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_lock::RwLock;
    ///
    /// let lock = RwLock::new(3);
    /// let writer = lock.write();
    /// assert!(lock.try_read().is_none());
    /// drop(writer);
    /// assert!(lock.try_read().is_some());
    /// ```
    pub fn try_read(&self) -> Option<RwLockReadGuard<'_, T>> {
        match self.0.try_read() {
            Ok(guard) => Some(guard),
            Err(sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(sync::TryLockError::WouldBlock) => None,
        }
    }

    /// Returns the exclusive guard if no one has the lock now, or `None`.
    ///
    /// It never waits, so an audio callback may call it. A poisoned lock returns its guard.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_lock::RwLock;
    ///
    /// let lock = RwLock::new(3);
    /// let reader = lock.read();
    /// assert!(lock.try_write().is_none());
    /// drop(reader);
    /// assert!(lock.try_write().is_some());
    /// ```
    pub fn try_write(&self) -> Option<RwLockWriteGuard<'_, T>> {
        match self.0.try_write() {
            Ok(guard) => Some(guard),
            Err(sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(sync::TryLockError::WouldBlock) => None,
        }
    }

    /// Waits until no one has the lock and returns the exclusive guard.
    ///
    /// A poisoned lock returns its guard like any other.
    ///
    /// # Panics
    ///
    /// In a debug build, inside a [`RealtimeScope`]. It may also panic if this thread already has
    /// the lock, as std's `RwLock` does.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_lock::RwLock;
    ///
    /// let lock = RwLock::new(3);
    /// *lock.write() += 1;
    /// assert_eq!(*lock.read(), 4);
    /// ```
    pub fn write(&self) -> RwLockWriteGuard<'_, T> {
        check_not_blocking("RwLock::write");
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<T: ?Sized + fmt::Debug> fmt::Debug for RwLock<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// A condition variable: a thread sleeps on it until another says something changed.
///
/// It wraps [`std::sync::Condvar`] and takes a [`Mutex`]'s guard. Each wait panics, in a debug
/// build, inside a [`RealtimeScope`], and returns the guard even if a holder panicked. Notifying
/// never waits and is allowed anywhere.
///
/// Every `wait` method may also panic if you use one `Condvar` with two different mutexes, as std's
/// does.
///
/// # Examples
///
/// One thread waits until another sets a flag:
///
/// ```
/// use std::sync::Arc;
/// use tutti_rt_lock::{Condvar, Mutex};
///
/// let pair = Arc::new((Mutex::new(false), Condvar::new()));
/// let other = Arc::clone(&pair);
/// let setter = std::thread::spawn(move || {
///     let (ready, signal) = &*other;
///     *ready.lock() = true;
///     signal.notify_one();
/// });
///
/// let (ready, signal) = &*pair;
/// let guard = signal.wait_while(ready.lock(), |ready| !*ready);
/// assert!(*guard);
/// drop(guard);
/// setter.join().unwrap();
/// ```
#[derive(Default)]
pub struct Condvar(sync::Condvar);

impl Condvar {
    /// Creates a condition variable.
    #[must_use]
    pub const fn new() -> Self {
        Self(sync::Condvar::new())
    }

    /// Releases the lock, sleeps until notified, and returns the guard of the relocked mutex.
    ///
    /// It may wake without a notification, so check your condition in a loop, or use
    /// [`wait_while`](Self::wait_while).
    ///
    /// # Panics
    ///
    /// In a debug build, inside a [`RealtimeScope`].
    ///
    /// # Examples
    ///
    /// Waiting in a loop for another thread's flag:
    ///
    /// ```
    /// use std::sync::Arc;
    /// use tutti_rt_lock::{Condvar, Mutex};
    ///
    /// let pair = Arc::new((Mutex::new(false), Condvar::new()));
    /// let other = Arc::clone(&pair);
    /// let setter = std::thread::spawn(move || {
    ///     *other.0.lock() = true;
    ///     other.1.notify_one();
    /// });
    ///
    /// let (ready, signal) = &*pair;
    /// let mut guard = ready.lock();
    /// while !*guard {
    ///     guard = signal.wait(guard); // the lock is free while it sleeps
    /// }
    /// assert!(*guard);
    /// drop(guard);
    /// setter.join().unwrap();
    /// ```
    pub fn wait<'a, T>(&self, guard: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
        check_not_blocking("Condvar::wait");
        self.0.wait(guard).unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits, as [`wait`](Self::wait) does, for as long as `condition` returns `true`.
    ///
    /// # Panics
    ///
    /// In a debug build, inside a [`RealtimeScope`].
    ///
    /// # Examples
    ///
    /// A condition that is already false does not wait:
    ///
    /// ```
    /// use tutti_rt_lock::{Condvar, Mutex};
    ///
    /// let ready = Mutex::new(true);
    /// let guard = Condvar::new().wait_while(ready.lock(), |ready| !*ready);
    /// assert!(*guard);
    /// ```
    pub fn wait_while<'a, T, F>(&self, guard: MutexGuard<'a, T>, condition: F) -> MutexGuard<'a, T>
    where
        F: FnMut(&mut T) -> bool,
    {
        check_not_blocking("Condvar::wait_while");
        self.0
            .wait_while(guard, condition)
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits, as [`wait`](Self::wait) does, for at most `timeout`.
    ///
    /// The returned [`WaitTimeoutResult`] says whether the time ran out. It may also wake early
    /// with no notification, so [`wait_timeout_while`](Self::wait_timeout_while) is usually what
    /// you want.
    ///
    /// # Panics
    ///
    /// In a debug build, inside a [`RealtimeScope`].
    ///
    /// # Examples
    ///
    /// A wait that nobody ends runs its time out:
    ///
    /// ```
    /// use std::time::Duration;
    /// use tutti_rt_lock::{Condvar, Mutex};
    ///
    /// let lock = Mutex::new(());
    /// let signal = Condvar::new();
    /// let mut guard = lock.lock();
    /// loop {
    ///     let (next, result) = signal.wait_timeout(guard, Duration::from_millis(1));
    ///     guard = next;
    ///     if result.timed_out() {
    ///         break;
    ///     }
    /// }
    /// drop(guard);
    /// ```
    pub fn wait_timeout<'a, T>(
        &self,
        guard: MutexGuard<'a, T>,
        timeout: Duration,
    ) -> (MutexGuard<'a, T>, WaitTimeoutResult) {
        check_not_blocking("Condvar::wait_timeout");
        self.0
            .wait_timeout(guard, timeout)
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits, as [`wait_while`](Self::wait_while) does, for at most `timeout`.
    ///
    /// The returned [`WaitTimeoutResult`] says whether the time ran out with `condition` still
    /// `true`.
    ///
    /// # Panics
    ///
    /// In a debug build, inside a [`RealtimeScope`].
    ///
    /// # Examples
    ///
    /// A condition that is already false, then one that never becomes false:
    ///
    /// ```
    /// use std::time::Duration;
    /// use tutti_rt_lock::{Condvar, Mutex};
    ///
    /// let done = Mutex::new(true);
    /// let signal = Condvar::new();
    /// let (guard, result) =
    ///     signal.wait_timeout_while(done.lock(), Duration::from_millis(1), |done| !*done);
    /// assert!(!result.timed_out());
    /// drop(guard);
    ///
    /// let (_guard, result) =
    ///     signal.wait_timeout_while(done.lock(), Duration::from_millis(1), |done| *done);
    /// assert!(result.timed_out());
    /// ```
    pub fn wait_timeout_while<'a, T, F>(
        &self,
        guard: MutexGuard<'a, T>,
        timeout: Duration,
        condition: F,
    ) -> (MutexGuard<'a, T>, WaitTimeoutResult)
    where
        F: FnMut(&mut T) -> bool,
    {
        check_not_blocking("Condvar::wait_timeout_while");
        self.0
            .wait_timeout_while(guard, timeout, condition)
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Wakes one waiting thread, if there is one. See [`Condvar`] for an example.
    pub fn notify_one(&self) {
        self.0.notify_one();
    }

    /// Wakes every waiting thread.
    ///
    /// # Examples
    ///
    /// Both waiters wake, where [`notify_one`](Self::notify_one) would wake only one:
    ///
    /// ```
    /// use std::sync::Arc;
    /// use tutti_rt_lock::{Condvar, Mutex};
    ///
    /// let pair = Arc::new((Mutex::new(false), Condvar::new()));
    /// let waiters: Vec<_> = (0..2)
    ///     .map(|_| {
    ///         let pair = Arc::clone(&pair);
    ///         std::thread::spawn(move || drop(pair.1.wait_while(pair.0.lock(), |go| !*go)))
    ///     })
    ///     .collect();
    ///
    /// *pair.0.lock() = true;
    /// pair.1.notify_all();
    /// for waiter in waiters {
    ///     waiter.join().unwrap();
    /// }
    /// ```
    pub fn notify_all(&self) {
        self.0.notify_all();
    }
}

impl fmt::Debug for Condvar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// In a debug build, panics naming `call` when the thread is inside an
/// [`RealtimeScope`], unless it is already unwinding (so a first panic is not turned
/// into an abort).
fn check_not_blocking(call: &str) {
    if cfg!(debug_assertions) && RealtimeScope::is_inside() && !std::thread::panicking() {
        panic!("{call} on the audio thread: the audio thread never waits on a lock");
    }
}
