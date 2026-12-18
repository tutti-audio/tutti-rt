//! Stop a Rust panic at the boundary where foreign code calls into Rust.
//!
//! Unwinding out of an `extern "C"` function aborts the process, so the body of
//! such a callback (one that C, the OS or a plugin calls) runs inside one of
//! these guards. What the body's owner does after a panic chooses which:
//!
//! - [`PanicCounter`] catches the panic, counts it and returns the [`Payload`]
//!   as the `Err` of a [`Result`]. Use it for a callback that may be called
//!   again and whose calls are independent.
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
//! wait).
//!
//! # Who frees the payload
//!
//! A caught panic carries a payload, a boxed value the panic runtime allocated.
//! Freeing it is the caller's choice and no guard makes it: a guard that freed
//! it would free on the audio thread, which breaks the rule that the audio
//! thread never frees. Each guard hands the payload back as a [`Payload`], and
//! its drop is the free. Drop it on a thread where freeing is allowed:
//!
//! - An OS callback thread or a control thread drops it, or reads
//!   [`Payload::message`] and then drops it.
//! - The audio thread moves it out instead: into a slot the control side sized
//!   beforehand (an `Option<Payload>` in a bounded queue, a cell that moves it) and
//!   that the control side empties. A refused move gives the `Payload` back to
//!   the audio thread, which must then keep it in place (the slot stays full
//!   until the control side drains it) rather than drop it.
//!
//! A `Payload` holds a [`tutti_rt_scope::ControlDrop`], so a drop
//! inside a [`tutti_rt_scope::RealtimeScope`] panics in a debug build and
//! the mistake shows in a test run. It frees the payload before that check
//! fires, so the check leaks nothing. A payload whose own drop panics is caught
//! inside `Payload`'s drop, which retries with each new payload that panic
//! carries: nothing unwinds out of it.
//!
//! # What a panic still costs
//!
//! The guards cannot remove two costs of a panic on the audio thread. The panic
//! runtime allocates the payload's box (and a `String` for a formatted
//! message) while the panic is raised, and it runs the panic hook before the
//! guard sees the panic; the default hook prints to standard error. A library
//! installs no hook; an app that panics on its audio thread chooses its own.
//! What the guards promise is narrower: a body that returns normally costs
//! nothing, and a body that panics never frees on the calling thread through
//! the guard.
//!
//! # Examples
//!
//! ```
//! use tutti_rt_metrics::SharedCounter;
//! use tutti_rt_panic::{Fuse, Fused, PanicCounter};
//!
//! // A callback that may be called again: a panic is counted and its payload returned.
//! let panics = SharedCounter::<u64>::new();
//! let guard = PanicCounter::new(panics.clone());
//! assert_eq!(guard.run(|| 7).ok(), Some(7));
//! let payload = guard.run(|| -> i32 { panic!("a plugin callback went wrong") }).unwrap_err();
//! assert_eq!(payload.message(), "a plugin callback went wrong");
//! drop(payload); // the caller frees it, here on a thread where that is allowed
//! assert_eq!(panics.get(), 1);
//!
//! // A body whose owner stops after one panic: the first panic blows the fuse.
//! let fuse = Fuse::new();
//! assert!(matches!(fuse.run(|| 1), Fused::Ran(1)));
//! let Fused::Panicked(payload) = fuse.run(|| -> i32 { panic!("half-written state") }) else {
//!     unreachable!("the body panics");
//! };
//! assert_eq!(payload.message(), "half-written state");
//! assert!(matches!(fuse.run(|| 2), Fused::Skipped)); // the body does not run again
//! assert!(fuse.is_blown());
//! ```

#![forbid(unsafe_code)]

use std::panic::{AssertUnwindSafe, catch_unwind};

use std::sync::atomic::{AtomicBool, Ordering};

use tutti_rt_metrics::Count;
use tutti_rt_metrics::SharedCounter;
use tutti_rt_scope::ControlDrop;

/// Runs a callback body that may be called again after a panic: a panic returns
/// the fallback and adds one to a count. A callback whose owner stops after one
/// panic runs in a [`Fuse`] instead.
///
/// `C` is a counting type (see [`Count`]) such as `u64` with one total; each
/// contained panic adds one to the shared [`SharedCounter`].
///
/// A panic's payload is handed back as a [`Payload`], never freed here. The panic
/// hook runs before the guard sees the panic, and the default one writes to
/// stderr; an app picks its own.
pub struct PanicCounter<C: Count<Words = [u64; 1]>> {
    panics: SharedCounter<C>,
}

impl<C: Count<Words = [u64; 1]>> Clone for PanicCounter<C> {
    fn clone(&self) -> Self {
        Self {
            panics: self.panics.clone(),
        }
    }
}

impl<C: Count<Words = [u64; 1]>> std::fmt::Debug for PanicCounter<C> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PanicCounter")
            .field("panics", &self.panics)
            .finish()
    }
}

impl<C: Count<Words = [u64; 1]>> PanicCounter<C> {
    /// Creates a guard that counts each contained panic into `panics`.
    #[must_use]
    pub fn new(panics: SharedCounter<C>) -> Self {
        Self { panics }
    }

    /// Runs `body` and returns its value. If it panics, one is added to the count
    /// and the payload is returned as the `Err`; the caller frees it.
    ///
    /// # Errors
    ///
    /// The [`Payload`] of the panic, counted once however the caller treats it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::SharedCounter;
    /// use tutti_rt_panic::PanicCounter;
    ///
    /// let panics = SharedCounter::<u64>::new();
    /// let guard = PanicCounter::new(panics.clone());
    /// assert_eq!(guard.run(|| 5).ok(), Some(5));
    /// let payload = guard.run(|| -> i32 { panic!("callback failed") }).unwrap_err();
    /// assert_eq!(payload.message(), "callback failed");
    /// assert_eq!(panics.get(), 1);
    /// ```
    pub fn run<R>(&self, body: impl FnOnce() -> R) -> Result<R, Payload> {
        catch_unwind(AssertUnwindSafe(body)).map_err(|payload| {
            self.panics.add(C::from_words([1]));
            Payload::new(payload)
        })
    }
}

/// A guard that runs a callback body until it panics once. After the first
/// panic, [`run`](Fuse::run) skips the body. A callback that may run again after
/// a panic runs in a [`PanicCounter`] instead.
///
/// The fuse records nothing about the panic: the call that blew it returns
/// [`Fused::Panicked`] with its [`Payload`], and the caller records the panic and
/// frees the payload as [`PanicCounter`]'s caller does.
#[derive(Debug, Default)]
pub struct Fuse {
    blown: AtomicBool,
}

/// What one [`Fuse::run`] did.
#[derive(Debug)]
#[must_use = "the call that blew the fuse is the one its owner records"]
pub enum Fused<R> {
    /// The body returned this value.
    Ran(R),
    /// This call's body panicked and blew the fuse. Exactly one call per fuse
    /// answers this; the caller records the panic and frees the payload.
    Panicked(Payload),
    /// This call's body panicked after another call's panic had blown the fuse
    /// first. The payload is handed back to be freed; there is nothing to
    /// record, as the call that answered [`Fused::Panicked`] records the panic.
    AlsoPanicked(Payload),
    /// The fuse was already blown: the body did not run.
    Skipped,
}

impl Fuse {
    /// Creates a fuse that has not blown.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Runs `body` unless the fuse is blown. A panic in it blows the fuse and
    /// returns [`Fused::Panicked`] with the payload, exactly once per fuse; a
    /// body that panics after another one blew it returns [`Fused::AlsoPanicked`]; every
    /// later call returns [`Fused::Skipped`] without running its body.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_panic::{Fuse, Fused};
    ///
    /// let fuse = Fuse::new();
    /// assert!(matches!(fuse.run(|| 1), Fused::Ran(1)));
    /// assert!(matches!(fuse.run(|| -> i32 { panic!("boom") }), Fused::Panicked(_)));
    /// assert!(matches!(fuse.run(|| 2), Fused::Skipped));
    /// ```
    pub fn run<R>(&self, body: impl FnOnce() -> R) -> Fused<R> {
        // `Relaxed`: the flag publishes nothing. A caller that hands the fuse
        // to another thread orders that move itself.
        if self.blown.load(Ordering::Relaxed) {
            return Fused::Skipped;
        }
        match catch_unwind(AssertUnwindSafe(body)) {
            Ok(value) => Fused::Ran(value),
            Err(payload) => {
                let payload = Payload::new(payload);
                // One `Panicked` per fuse: of two bodies that panicked side by
                // side, the one whose swap finds the fuse whole answers it.
                if self.blown.swap(true, Ordering::Relaxed) {
                    Fused::AlsoPanicked(payload)
                } else {
                    Fused::Panicked(payload)
                }
            }
        }
    }

    /// Returns `true` if a body has panicked in this fuse, so no later body runs.
    /// A call that returned [`Fused::Panicked`] or [`Fused::AlsoPanicked`] has blown it before it returned.
    ///
    /// `Relaxed`, as [`run`](Self::run)'s flag: an owner that needs the read
    /// ordered against its own state orders it with its own lock.
    #[must_use]
    pub fn is_blown(&self) -> bool {
        self.blown.load(Ordering::Relaxed)
    }
}

/// A caught panic's payload, owned by the caller of the guard that caught it.
///
/// The guards never free a payload: whoever receives a `Payload` frees it by
/// dropping it, on a thread where freeing is allowed (see the
/// [crate docs](crate#who-frees-the-payload)). It holds a
/// [`ControlDrop`], so a drop inside a [`tutti_rt_scope::RealtimeScope`]
/// panics in a debug build. Its drop never unwinds, even when the payload's own
/// drop panics.
///
/// It is `Send`, so the audio thread can move it to the control side. It is not
/// `Clone`: there is one owner and one free.
///
/// ```
/// use tutti_rt_panic::PanicCounter;
/// use tutti_rt_metrics::SharedCounter;
///
/// let guard = PanicCounter::new(SharedCounter::<u64>::new());
/// let payload = guard.run(|| panic!("lost the {}", "device")).unwrap_err();
/// assert_eq!(payload.message(), "lost the device");
/// ```
pub struct Payload {
    // Taken by `Drop`, which frees it before `_control` checks the thread.
    payload: Option<Box<dyn core::any::Any + Send>>,
    _control: ControlDrop<Payload>,
}

impl Payload {
    fn new(payload: Box<dyn core::any::Any + Send>) -> Self {
        Self {
            payload: Some(payload),
            _control: ControlDrop::new(),
        }
    }

    /// The panic's message: the payload's text when it is a `&str` or a
    /// `String` (what `panic!` with a message builds), or `(not a string)` for a
    /// payload of another type (what `panic_any` can raise).
    #[must_use]
    pub fn message(&self) -> &str {
        let payload = self.payload.as_deref();
        payload
            .and_then(|p| p.downcast_ref::<&str>().copied())
            .or_else(|| payload.and_then(|p| p.downcast_ref::<String>().map(String::as_str)))
            .unwrap_or("(not a string)")
    }
}

impl core::fmt::Debug for Payload {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("Payload").field(&self.message()).finish()
    }
}

impl Drop for Payload {
    /// Frees the payload. A drop that panics hands over that panic's payload,
    /// which is dropped the same way, so nothing unwinds out and nothing leaks.
    fn drop(&mut self) {
        if let Some(mut payload) = self.payload.take() {
            while let Err(again) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                payload = again;
            }
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
