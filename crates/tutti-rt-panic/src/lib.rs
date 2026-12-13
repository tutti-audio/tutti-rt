//! Stop a Rust panic at the boundary where foreign code calls into Rust.
//!
//! Unwinding out of an `extern "C"` function aborts the process, so the body of
//! such a callback (one that C, the OS or a plugin calls) runs inside one of
//! these guards. What the body's owner does after a panic chooses which:
//!
//! - [`PanicTally`] catches the panic, returns a fallback value and counts it.
//!   Use it for a callback that may be called again and whose calls are
//!   independent.
//! - [`Fuse`] catches the first panic and then refuses to run the body again.
//!   Use it for a callback whose captured state may be half-updated after a
//!   panic. The fuse records nothing about the panic itself: the one call that
//!   blew it returns [`Fused::Panicked`], and the caller should record the panic
//!   (for example, store an error cause) before it raises any flag that other
//!   threads act on.
//!
//! Both take `&self` and never unwind. They add no allocation, lock or wait to a
//! body that returns normally, so they are safe on the audio thread (the thread
//! a sound driver calls to fill each buffer, which must not allocate, lock or
//! wait). A panic itself allocates (its message) and runs the panic hook, which
//! may print to standard error; the guard drops the payload on the calling
//! thread, so a callback that panics again and again leaks nothing. A payload
//! whose own drop panics is caught too; nothing unwinds out. A library installs
//! no hook; an app that panics on its audio thread chooses its own.
//!
//! # Examples
//!
//! ```
//! use tutti_rt_gauge::Tally;
//! use tutti_rt_panic::{Fuse, Fused, PanicTally};
//!
//! // A callback that may be called again: a panic answers the fallback and is counted.
//! let panics = Tally::<u64>::new();
//! let guard = PanicTally::new(panics.clone());
//! assert_eq!(guard.run(-1, || 7), 7);
//! assert_eq!(guard.run(-1, || panic!("a plugin callback went wrong")), -1);
//! assert_eq!(panics.get(), 1);
//!
//! // A body whose owner stops after one panic: the first panic blows the fuse.
//! let fuse = Fuse::new();
//! assert_eq!(fuse.run(|| 1), Fused::Ran(1));
//! assert_eq!(fuse.run(|| -> i32 { panic!("half-written state") }), Fused::Panicked);
//! assert_eq!(fuse.run(|| 2), Fused::Skipped); // the body does not run again
//! assert!(fuse.is_blown());
//! ```

#![forbid(unsafe_code)]

use std::panic::{AssertUnwindSafe, catch_unwind};

use std::sync::atomic::{AtomicBool, Ordering};

use tutti_rt_atomic_cell::Count;
use tutti_rt_gauge::Tally;

/// Runs a callback body that may be called again after a panic: a panic returns
/// the fallback and adds one to a count. A callback whose owner stops after one
/// panic runs in a [`Fuse`] instead.
///
/// `C` is a counting type (see [`Count`]) such as `u64` with one total; each
/// contained panic adds one to the shared [`Tally`].
///
/// A panic's payload is dropped on the calling thread, a drop that panics
/// included. The panic hook runs before the guard sees the panic, and the
/// default one writes to stderr; an app picks its own.
pub struct PanicTally<C: Count<Words = [u64; 1]>> {
    panics: Tally<C>,
}

impl<C: Count<Words = [u64; 1]>> Clone for PanicTally<C> {
    fn clone(&self) -> Self {
        Self {
            panics: self.panics.clone(),
        }
    }
}

impl<C: Count<Words = [u64; 1]>> std::fmt::Debug for PanicTally<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PanicTally")
            .field("panics", &self.panics)
            .finish()
    }
}

impl<C: Count<Words = [u64; 1]>> PanicTally<C> {
    /// Creates a guard that counts each contained panic into `panics`.
    #[must_use]
    pub fn new(panics: Tally<C>) -> Self {
        Self { panics }
    }

    /// Runs `body` and returns its value. If it panics, the payload is dropped,
    /// one is added to the count and `fallback` is returned.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_gauge::Tally;
    /// use tutti_rt_panic::PanicTally;
    ///
    /// let panics = Tally::<u64>::new();
    /// let guard = PanicTally::new(panics.clone());
    /// assert_eq!(guard.run(0, || 5), 5);
    /// assert_eq!(guard.run(0, || panic!("callback failed")), 0);
    /// assert_eq!(panics.get(), 1);
    /// ```
    pub fn run<R>(&self, fallback: R, body: impl FnOnce() -> R) -> R {
        match catch_unwind(AssertUnwindSafe(body)) {
            Ok(value) => value,
            Err(payload) => {
                drop_payload(payload);
                self.panics.add(C::from_words([1]));
                fallback
            }
        }
    }
}

/// A guard that runs a callback body until it panics once. After the first
/// panic, [`run`](Fuse::run) skips the body. A callback that may run again after
/// a panic runs in a [`PanicTally`] instead.
///
/// The fuse records nothing about the panic: the call that blew it returns
/// [`Fused::Panicked`], and the caller records the panic. The payload is dropped
/// as [`PanicTally`]'s is.
#[derive(Debug, Default)]
pub struct Fuse {
    blown: AtomicBool,
}

/// What one [`Fuse::run`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use = "the call that blew the fuse is the one its owner records"]
pub enum Fused<R> {
    /// The body returned this value.
    Ran(R),
    /// This call's body panicked and blew the fuse.
    Panicked,
    /// The fuse was already blown: the body did not run. A body that panicked
    /// while another call's panic blew the fuse first also answers this, so
    /// exactly one call per fuse answers [`Fused::Panicked`].
    Skipped,
}

impl Fuse {
    /// Creates a fuse that has not blown.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs `body` unless the fuse is blown. A panic in it drops the payload,
    /// blows the fuse and returns [`Fused::Panicked`], exactly once per fuse;
    /// every later call returns [`Fused::Skipped`] without running its body.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_panic::{Fuse, Fused};
    ///
    /// let fuse = Fuse::new();
    /// assert_eq!(fuse.run(|| 1), Fused::Ran(1));
    /// assert_eq!(fuse.run(|| -> i32 { panic!("boom") }), Fused::Panicked);
    /// assert_eq!(fuse.run(|| 2), Fused::Skipped);
    /// ```
    pub fn run<R>(&self, body: impl FnOnce() -> R) -> Fused<R> {
        // `Relaxed`: the flag publishes nothing. A caller that hands the fuse
        // to another thread orders that handoff itself.
        if self.blown.load(Ordering::Relaxed) {
            return Fused::Skipped;
        }
        match catch_unwind(AssertUnwindSafe(body)) {
            Ok(value) => Fused::Ran(value),
            Err(payload) => {
                drop_payload(payload);
                // One `Panicked` per fuse: of two bodies that panicked side by
                // side, the one whose swap finds the fuse whole answers it.
                if self.blown.swap(true, Ordering::Relaxed) {
                    Fused::Skipped
                } else {
                    Fused::Panicked
                }
            }
        }
    }

    /// Returns `true` if a body has panicked in this fuse, so no later body runs.
    /// A call that returned [`Fused::Panicked`] has blown it before it returned.
    ///
    /// `Relaxed`, as [`run`](Self::run)'s flag: an owner that needs the read
    /// ordered against its own state orders it with its own lock.
    #[must_use]
    pub fn is_blown(&self) -> bool {
        self.blown.load(Ordering::Relaxed)
    }
}

/// Drops a caught panic's payload. A drop that panics hands over that panic's
/// payload, which is dropped the same way, so nothing unwinds out of a guard
/// and nothing leaks.
fn drop_payload(mut payload: Box<dyn core::any::Any + Send>) {
    while let Err(again) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
        payload = again;
    }
}

/// A panic's message: the payload's text when it is a `&str` or a `String`, or
/// `(not a string)` for a payload of another type.
///
/// ```
/// let payload = std::panic::catch_unwind(|| panic!("lost the {}", "device")).unwrap_err();
/// assert_eq!(tutti_rt_panic::panic_message(payload.as_ref()), "lost the device");
/// ```
#[must_use]
pub fn panic_message(payload: &(dyn core::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(not a string)".to_owned())
}

#[cfg(test)]
mod tests;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
