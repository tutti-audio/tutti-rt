//! [`PanicTally`] and [`Fuse`]: the guards a body runs in when C, the OS or a
//! plugin calls it, so a panic in it never unwinds into the caller's frames.
//!
//! A panic that unwinds out of an `extern "C"` function aborts the process,
//! so a foreign callback's body runs inside one of these, and what the body's
//! owner does after a panic chooses which:
//!
//! - [`PanicTally`]: the callback may run again, and each call stands alone (a
//!   plugin calling a host callback). A panic answers the caller's fallback
//!   and counts one.
//! - [`Fuse`]: the owner stops after one panic, because what the body held may
//!   be half-written (an input's inlet, a device's render). The first panic
//!   blows the fuse and no later call runs its body. The fuse records nothing:
//!   the call that blew it answers [`Fused::Panicked`], and the owner records the
//!   panic in its own order (its cause before its latch).
//!
//! Both take `&self` and never unwind. What they add to a body that returns
//! never waits, allocates or frees. A panic is the fault path: it allocates
//! its payload before either guard sees it, and the guard drops the payload,
//! freeing it on the calling thread, so a callback that panics again and again
//! leaks nothing. A payload whose own drop panics is caught too, and that
//! panic's payload dropped in turn; nothing unwinds out.
//!
//! The panic hook runs on the panicking thread before either sees the panic:
//! the default hook formats the message and writes it to stderr, which locks
//! and may allocate. A library installs no hook; an app that panics on its
//! audio thread chooses its own.
//!
//! # Example
//!
//! ```
//! use tutti_rt_gauge::tally;
//! use tutti_rt_panic::{Fuse, Fused, PanicTally};
//!
//! // A callback that may be called again: a panic answers the fallback and is counted.
//! let panics = tally::<u64>();
//! let guard = PanicTally::new(panics.writer());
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
use tutti_rt_gauge::TallyWriter;

/// Runs a foreign callback's body that may be called again after a panic: a
/// panic answers the fallback and counts one call. A callback whose owner
/// stops after one panic runs in a [`Fuse`] instead.
///
/// `C` is the count a panic adds to: a one-word [`Count`] (a count of calls),
/// whose value `1` is added per contained panic.
///
/// A panic's payload is dropped on the calling thread, a drop that panics
/// included. The panic hook runs before the guard sees the panic, and the
/// default one writes to stderr; an app picks its own.
pub struct PanicTally<C: Count<Words = [u64; 1]>> {
    panics: TallyWriter<C>,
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
    /// A guard that counts each contained panic into `panics`.
    #[must_use]
    pub fn new(panics: TallyWriter<C>) -> Self {
        Self { panics }
    }

    /// Runs `body` and answers its value. If it panics, the payload is
    /// dropped, one call is counted and `fallback` is answered.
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

/// Runs a foreign callback's body whose owner stops after one panic: the
/// first panic blows the fuse, and no later call runs its body. A callback
/// that may run again after a panic runs in a [`PanicTally`] instead.
///
/// The fuse records nothing: the call that blew it answers [`Fused::Panicked`],
/// and the owner records the panic in its own order. The payload is dropped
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
    /// A fuse that has not blown.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs `body` unless the fuse is blown. A panic in it drops the
    /// payload, blows the fuse and answers [`Fused::Panicked`], exactly once per
    /// fuse; every later call answers [`Fused::Skipped`] without running its
    /// body.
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

    /// Whether a body has panicked in this fuse, so no later body runs. A
    /// call that answered [`Fused::Panicked`] has blown it before it returned.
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
