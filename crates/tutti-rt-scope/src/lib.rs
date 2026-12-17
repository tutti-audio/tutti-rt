//! Tells code whether the current thread is inside the audio callback.
//!
//! The **audio thread** is the thread a sound driver calls to fill each buffer.
//! It has a deadline of a few milliseconds, so code that runs on it must not
//! allocate, free memory, take a lock or wait for another thread. A **block** is
//! one call of the audio callback. A **control thread** is any other thread,
//! where all of that is fine.
//!
//! The audio callback wraps each block in [`RealtimeScope::enter`]; a destructor, a
//! checking allocator or a lock can then ask [`RealtimeScope::is_inside`] and, in a
//! debug build, panic instead of freeing memory on the audio thread. The scope
//! marks the current thread for as long as it lives, rather than naming one
//! thread as "the" audio thread, because some hosts (CoreAudio) move their
//! callback between threads. It is cheap enough to enter every block: a
//! `const`-initialized thread-local counter, so entering neither allocates nor
//! registers a destructor.
//!
//! - [`RealtimeScope::assert_outside`] and [`ControlDrop`]: a value that must be freed
//!   off the audio thread panics, in a debug build, when dropped inside a scope.
//!   `ControlDrop` is a field that does this check for its owner.
//! - [`RealtimeScope::is_inside`]: what a checking global allocator asks on every
//!   allocation.
//! - The `rtsan` feature (Linux and macOS): each scope also enables LLVM's
//!   RealtimeSanitizer, and [`permit`] marks the system calls the audio
//!   thread makes by design.
//!
//! # Examples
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

/// A per-thread marker that says "this code is inside an audio callback".
///
/// It records that the current thread is running a block, for as long as the
/// value [`enter`](Self::enter) returns lives. What it answers is the question a
/// destructor needs: "am I about to free memory inside a block?"
/// [`assert_outside`](Self::assert_outside) is that question asked from a `Drop`
/// impl. Code that may block and allocate (an offline render) does not enter a
/// scope.
///
/// With the `rtsan` feature (a unix target) each scope also
/// holds LLVM's RealtimeSanitizer region, so a C `malloc`, a pthread lock or file
/// I/O inside the scope aborts with the interceptor's stack. Without it the scope
/// is the counter alone.
///
/// # Examples
///
/// ```
/// use tutti_rt_scope::RealtimeScope;
///
/// // `assert_outside` panics, in a debug build, only inside a block.
/// let outside = || std::panic::catch_unwind(|| RealtimeScope::assert_outside("a value")).is_ok();
/// assert!(outside());
/// {
///     let _block = RealtimeScope::enter();
///     assert_eq!(outside(), !cfg!(debug_assertions));
/// }
/// assert!(outside());
/// ```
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
    /// Marks the current thread as inside a block until the returned scope
    /// drops. Scopes nest: the thread stays marked until the last one drops.
    /// The scope is not `Send`, so it drops on the thread that made it.
    ///
    /// Call it at the top of your audio callback, once per block (one call of
    /// the callback). It does not allocate.
    pub fn enter() -> Self {
        DEPTH.with(|d| d.set(d.get() + 1));
        Self {
            _not_send: core::marker::PhantomData,
            _region: region::Region::enter(),
        }
    }

    /// Returns `true` if the current thread is inside an [`enter`](Self::enter)
    /// scope.
    ///
    /// Allocation-free and never panics, so a global allocator may call it on
    /// every `alloc` and `dealloc`, including during thread teardown, where it
    /// answers `false`. A checking allocator refuses an allocation while it is
    /// `true`.
    #[must_use]
    pub fn is_inside() -> bool {
        DEPTH.try_with(|d| d.get() > 0).unwrap_or(false)
    }

    /// In a debug build, panics if the current thread is inside an
    /// [`RealtimeScope`]. Does nothing in a release build.
    ///
    /// Call it from `Drop` for a value that must be freed on a control thread.
    /// `what` names the value in the message.
    ///
    /// # Panics
    ///
    /// In debug builds, when called inside an [`enter`](Self::enter) scope,
    /// unless the thread is already unwinding (so a first panic is not turned
    /// into an abort).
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

/// Runs `call` with RealtimeSanitizer's reporting suspended.
///
/// Use it around a system call that is safe on the audio thread although the
/// sanitizer flags every system call: waking another thread (a futex wake, which
/// returns at once) and `sched_yield` (which gives the core to a helper the work
/// is waiting on and waits on no other thread). Without the `rtsan` feature it
/// just calls `call`. Do not use it for anything that can block, sleep or
/// allocate.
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

/// A field whose drop asserts, in a debug build, that its owner is dropped
/// outside an audio block: [`RealtimeScope::assert_outside`] named for `Owner`.
///
/// A value that must be freed on a control thread holds one instead of writing
/// a `Drop` impl, so it can still be taken apart by a move. It is zero-sized,
/// and `Send` and `Sync` whatever `Owner` is.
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
