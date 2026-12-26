//! Tells code whether it is running inside the audio callback.
//!
//! The *audio thread* is the thread a sound driver calls to fill each buffer. It has a few
//! milliseconds to do it, and if it waits for another thread or for the memory allocator and is
//! late, you hear a click. So code there must not allocate, free, take a lock or wait.
//!
//! This crate lets your own code notice when it is about to break that rule. Your callback marks
//! the thread once per *block* (one call of the callback). A destructor, an allocator or a lock can
//! then ask, and a debug build panics where it should not run.
//!
//! # Examples
//!
//! A value that must not be freed during a block:
//!
//! ```
//! use tutti_rt_scope::{ControlDrop, RealtimeScope};
//!
//! struct Buffers {
//!     _control: ControlDrop<Buffers>,
//!     frames: Vec<f32>,
//! }
//!
//! let buffers = Buffers { _control: ControlDrop::new(), frames: vec![0.0; 64] };
//! assert_eq!(buffers.frames.len(), 64);
//!
//! assert!(!RealtimeScope::is_inside());
//! let block = RealtimeScope::enter();
//! assert!(RealtimeScope::is_inside());
//!
//! // Freeing the buffers inside a block is a bug: a debug build panics.
//! let dropped = std::panic::catch_unwind(move || drop(buffers));
//! assert_eq!(dropped.is_err(), cfg!(debug_assertions));
//!
//! drop(block);
//! assert!(!RealtimeScope::is_inside());
//! ```
//!
//! # What should you use?
//!
//! - To mark the audio callback, use [`RealtimeScope::enter`].
//! - To check that a value is freed elsewhere, give it a [`ControlDrop`] field, or call
//!   [`RealtimeScope::assert_outside`] from its `Drop`.
//! - To check allocations in a global allocator, ask [`RealtimeScope::is_inside`].
//! - To make a system call that you know is safe, under the sanitizer, wrap it in [`permit`].
//!
//! The thread that is not inside a block is called a *control thread* here. It may allocate, lock
//! and wait.
//!
//! The mark belongs to the current thread, not to one chosen audio thread, because some hosts
//! (CoreAudio) move their callback between threads.
//!
//! # Crate features
//!
//! - `rtsan` (Linux and macOS): each scope also turns on LLVM's RealtimeSanitizer, which aborts on
//!   a `malloc`, a pthread lock or file I/O.
//!
//! The crate needs `std`. It has no `unsafe` code.

#![forbid(unsafe_code)]

use std::cell::Cell;

// The sanitizer seam: with the `rtsan` feature on a unix target the module drives
// RealtimeSanitizer's region, otherwise it is zero-sized and does nothing.
#[cfg(all(feature = "rtsan", unix))]
#[path = "region/rtsan.rs"]
mod region;
#[cfg(not(all(feature = "rtsan", unix)))]
#[path = "region/off.rs"]
mod region;

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// A mark on the current thread that says it is inside an audio callback.
///
/// The thread stays marked for as long as the value from [`enter`](Self::enter) lives. Code that
/// may block and allocate, such as an offline render, does not enter a scope.
///
/// # Examples
///
/// A check that passes outside a block and panics, in a debug build, inside one:
///
/// ```
/// use tutti_rt_scope::RealtimeScope;
///
/// let outside = || std::panic::catch_unwind(|| RealtimeScope::assert_outside("a value")).is_ok();
/// assert!(outside());
/// {
///     let _block = RealtimeScope::enter();
///     assert_eq!(outside(), !cfg!(debug_assertions));
/// }
/// assert!(outside());
/// ```
///
/// # The sanitizer
///
/// With the `rtsan` feature (a Unix target) each scope also holds a region of LLVM's
/// RealtimeSanitizer. A C `malloc`, a pthread lock or file I/O inside it aborts, with the stack of
/// the call. Without the feature the scope is a counter alone.
#[must_use = "the thread is marked only while the scope lives"]
#[derive(Debug)]
pub struct RealtimeScope {
    // `!Send`: the mark is per thread, so the scope must be dropped on the
    // thread that made it.
    _not_send: core::marker::PhantomData<*const ()>,
    // Ends the sanitizer's region when the scope drops; zero-sized without `rtsan`.
    _region: region::Region,
}

impl RealtimeScope {
    /// Marks the current thread as inside a block until the returned scope is dropped.
    ///
    /// Call it at the top of your audio callback. It does not allocate: the mark is a counter in a
    /// `const`-initialized thread local, with no destructor.
    ///
    /// Scopes nest, so the thread stays marked until the last one drops. The scope is not `Send`, so it
    /// drops on the thread that made it.
    ///
    /// # Examples
    ///
    /// Two nested scopes:
    ///
    /// ```
    /// use tutti_rt_scope::RealtimeScope;
    ///
    /// let outer = RealtimeScope::enter();
    /// let inner = RealtimeScope::enter();
    /// drop(inner);
    /// assert!(RealtimeScope::is_inside());
    /// drop(outer);
    /// assert!(!RealtimeScope::is_inside());
    /// ```
    pub fn enter() -> Self {
        DEPTH.with(|d| d.set(d.get() + 1));
        Self {
            _not_send: core::marker::PhantomData,
            _region: region::Region::enter(),
        }
    }

    /// Returns `true` if the current thread is inside an [`enter`](Self::enter) scope.
    ///
    /// It does not allocate and never panics, so a global allocator may call it on every `alloc` and
    /// `dealloc`. During thread teardown it returns `false`.
    ///
    /// # Examples
    ///
    /// The mark is per thread:
    ///
    /// ```
    /// use tutti_rt_scope::RealtimeScope;
    ///
    /// let _block = RealtimeScope::enter();
    /// assert!(RealtimeScope::is_inside());
    /// assert!(!std::thread::spawn(RealtimeScope::is_inside).join().unwrap());
    /// ```
    #[must_use]
    pub fn is_inside() -> bool {
        DEPTH.try_with(|d| d.get() > 0).unwrap_or(false)
    }

    /// Panics, in a debug build, if the current thread is inside a [`RealtimeScope`].
    ///
    /// Call it from the `Drop` of a value that must be freed on a control thread. `what` names the
    /// value in the message. In a release build it does nothing.
    ///
    /// # Panics
    ///
    /// In a debug build, when called inside an [`enter`](Self::enter) scope. It does not panic on a
    /// thread that is already unwinding, so a first panic is not turned into an abort.
    ///
    /// # Examples
    ///
    /// A value that returns quietly outside a block and panics inside one:
    ///
    /// ```
    /// use tutti_rt_scope::RealtimeScope;
    ///
    /// struct Sample(Vec<f32>);
    ///
    /// impl Drop for Sample {
    ///     fn drop(&mut self) {
    ///         RealtimeScope::assert_outside("a sample");
    ///     }
    /// }
    ///
    /// drop(Sample(vec![0.0; 64])); // no block: fine
    ///
    /// let sample = Sample(vec![0.0; 64]);
    /// let _block = RealtimeScope::enter();
    /// let dropped = std::panic::catch_unwind(move || drop(sample));
    /// assert_eq!(dropped.is_err(), cfg!(debug_assertions));
    /// ```
    pub fn assert_outside(what: &str) {
        Self::forbid(
            what,
            "dropped on the audio thread: it must be freed on the control thread",
        );
    }

    /// `what` followed by `rule` as a panic, in a debug build, inside a scope,
    /// unless the thread is already unwinding.
    fn forbid(what: &str, rule: &str) {
        if cfg!(debug_assertions) && Self::is_inside() && !std::thread::panicking() {
            // Formatting and printing the panic allocates; the sanitizer stays quiet
            // until the unwind drops this guard, so the message is what prints.
            let _quiet = region::Quiet::new();
            panic!("{what} {rule}");
        }
    }
}

/// Runs `call` with the sanitizer's reports turned off.
///
/// The `rtsan` feature reports every system call inside a scope, and a few are safe on the audio
/// thread. Waking another thread is one: a futex wake returns at once. `sched_yield` is another: it
/// gives the core to a helper and waits on no thread.
///
/// Do not use it for anything that can block, sleep or allocate. Without the `rtsan` feature it
/// just calls `call`.
///
/// # Examples
///
/// ```
/// use tutti_rt_scope::permit;
///
/// let answer = permit(|| {
///     std::thread::yield_now();
///     42
/// });
/// assert_eq!(answer, 42);
/// ```
pub fn permit<R>(call: impl FnOnce() -> R) -> R {
    let _permit = region::Quiet::new();
    call()
}

impl Drop for RealtimeScope {
    fn drop(&mut self) {
        DEPTH.with(|d| d.set(d.get() - 1));
    }
}

/// A field that panics, in a debug build, if its owner is dropped inside an audio block.
///
/// Give one to a value that must be freed on a control thread. Unlike a `Drop` impl on the value,
/// it still lets you take the value apart by a move.
///
/// It is zero-sized, and `Send` and `Sync` whatever `Owner` is. The panic is that of
/// [`RealtimeScope::assert_outside`], naming the type `Owner`.
///
/// # Examples
///
/// ```
/// use tutti_rt_scope::{ControlDrop, RealtimeScope};
///
/// struct Buffers {
///     _control: ControlDrop<Buffers>,
///     frames: Vec<f32>,
/// }
///
/// let buffers = Buffers { _control: ControlDrop::new(), frames: vec![0.0; 64] };
/// let _block = RealtimeScope::enter();
/// let dropped = std::panic::catch_unwind(move || drop(buffers));
/// assert_eq!(dropped.is_err(), cfg!(debug_assertions));
/// ```
pub struct ControlDrop<Owner: ?Sized> {
    _owner: core::marker::PhantomData<fn() -> Owner>,
}

impl<Owner: ?Sized> ControlDrop<Owner> {
    /// Creates the guard for one `Owner`.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            _owner: core::marker::PhantomData,
        }
    }
}

impl<Owner: ?Sized> Default for ControlDrop<Owner> {
    fn default() -> Self {
        Self::new()
    }
}

impl<Owner: ?Sized> core::fmt::Debug for ControlDrop<Owner> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("ControlDrop")
    }
}

impl<Owner: ?Sized> Drop for ControlDrop<Owner> {
    fn drop(&mut self) {
        RealtimeScope::assert_outside(core::any::type_name::<Owner>());
    }
}

#[cfg(test)]
mod tests;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
