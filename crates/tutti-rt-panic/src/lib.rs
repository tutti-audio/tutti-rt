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
//! - [`catch`] catches the panic of one call and keeps nothing. Use it for a body
//!   that runs once, such as a thread's, or where nothing is remembered between
//!   calls.
//!
//! None of them unwinds. They add no allocation, lock or wait to a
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
//! - The audio thread puts it in a [`PayloadBin`], which the control side clears.
//!   It may also move it into a slot of its own that the control side empties; a
//!   payload that finds no room must be kept or leaked, never dropped there.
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
//! # The panic hook
//!
//! The panic runtime runs the panic hook before a guard sees the panic, and the
//! default hook writes to standard error and may capture a backtrace. A library
//! never sets the hook; the app opts in once with [`install_hook`]. It takes the
//! previous hook and sets one that, on a thread inside a guard, copies the
//! panic's location and the start of its message into a [`PanicSite`] in a
//! thread-local cell and returns: no I/O, no backtrace, no formatting. The guard
//! that catches the panic takes the record, and [`Payload::site`] returns it.
//! Outside a guard the hook calls the previous hook unchanged. Without the hook
//! installed every [`Payload::site`] is `None`; the panic is still caught and
//! counted.
//!
//! A guard marks its thread through a thread-local depth that it raises while
//! the body runs and lowers on every exit, unwinding included, so nested guards
//! keep the thread marked until the outermost one ends. The depth and the cell
//! are `const`-initialized and of a type with no destructor, so reading them
//! allocates nothing and registers nothing, and the hook cannot panic.
//!
//! ## Limits
//!
//! The hook removes the I/O, the backtrace and the formatting of a panic. It
//! cannot remove these:
//!
//! - A panic is never free. std boxes the payload and the unwinder allocates its
//!   exception object: two allocations even for a literal message, and the
//!   exception object is freed when the guard catches. The payload's box is the
//!   one allocation left, and only dropping the [`Payload`] frees it.
//! - A formatted message (`panic!("{x}")`) is built into a `String` by std before
//!   the hook runs; a literal message costs nothing extra.
//! - The unwinder's table lookup may take a lock. With glibc 2.35 or later and
//!   libgcc 12 or later it uses `_dl_find_object`, which takes none; older
//!   systems go through `dl_iterate_phdr`, which does. Other systems are not
//!   measured.
//! - A later `std::panic::set_hook` by anyone replaces this hook, and the guards
//!   then return `None` sites. Call [`install_hook`] last, or wrap it.
//! - With `panic = "abort"` a panic aborts the process and no guard catches it.
//! - A panic in a `Drop` while unwinding aborts the process, as in all Rust.
//! - A message is cut to [`PanicSite::MESSAGE_CAPACITY`] bytes.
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

//!
//! It needs native 64-bit atomics and refuses to build for a target without them.
#![forbid(unsafe_code)]

#[cfg(not(target_has_atomic = "64"))]
compile_error!(
    "tutti-rt-panic needs native 64-bit atomics: it counts caught panics with \
     tutti-rt-metrics, for any thread to read. There is no pure form of it: code on one \
     thread uses std::panic::catch_unwind."
);

mod payload_bin;

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, PanicHookInfo, catch_unwind};
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};

use tutti_rt_metrics::Count;
use tutti_rt_metrics::SharedCounter;
use tutti_rt_scope::ControlDrop;

pub use payload_bin::PayloadBin;

thread_local! {
    // How many guards are running a body on this thread. `const`-initialized with
    // a `Copy` type, so the first access allocates nothing and registers no
    // destructor.
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    // The site the hook recorded for the panic a guard is about to catch. Same
    // rules as `DEPTH`: `PanicSite` is `Copy`.
    static SITE: Cell<Option<PanicSite>> = const { Cell::new(None) };
}

/// Raises the thread's guard depth for as long as it lives; its drop lowers it,
/// on a return and on an unwind alike.
struct DepthMark;

impl DepthMark {
    fn enter() -> Self {
        DEPTH.with(|depth| depth.set(depth.get().saturating_add(1)));
        Self
    }
}

impl Drop for DepthMark {
    fn drop(&mut self) {
        DEPTH.with(|depth| depth.set(depth.get().saturating_sub(1)));
    }
}

/// Where a caught panic was raised and the start of its message: a `Copy`
/// record the hook installed by [`install_hook`] fills in without allocating.
///
/// The message is cut to [`MESSAGE_CAPACITY`](Self::MESSAGE_CAPACITY) bytes at a
/// `char` boundary. A payload that is neither a `&str` nor a `String` (a
/// `panic_any` of another type) has an empty message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanicSite {
    file: &'static str,
    line: u32,
    column: u32,
    len: u8,
    message: [u8; Self::MESSAGE_CAPACITY],
}

impl PanicSite {
    /// The most bytes of a panic's message a site keeps: 96, the text capacity of a
    /// `tutti-rt-log` record, which a site's message is copied into whole.
    pub const MESSAGE_CAPACITY: usize = 96;

    fn new(file: &'static str, line: u32, column: u32, text: &str) -> Self {
        let mut end = text.len().min(Self::MESSAGE_CAPACITY);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let mut message = [0; Self::MESSAGE_CAPACITY];
        let mut len = 0;
        if let (Some(head), Some(room)) = (text.get(..end), message.get_mut(..end)) {
            room.copy_from_slice(head.as_bytes());
            len = end;
        }
        Self {
            file,
            line,
            column,
            // `len` is at most `MESSAGE_CAPACITY`, which fits a `u8`.
            len: u8::try_from(len).unwrap_or(0),
            message,
        }
    }

    /// The source file of the panic, as `file!()` names it.
    #[must_use]
    pub fn file(&self) -> &'static str {
        self.file
    }

    /// The line of the panic, counted from 1.
    #[must_use]
    pub fn line(&self) -> u32 {
        self.line
    }

    /// The column of the panic, counted from 1.
    #[must_use]
    pub fn column(&self) -> u32 {
        self.column
    }

    /// The start of the panic's message, at most
    /// [`MESSAGE_CAPACITY`](Self::MESSAGE_CAPACITY) bytes.
    #[must_use]
    pub fn message(&self) -> &str {
        self.message
            .get(..usize::from(self.len))
            .and_then(|bytes| core::str::from_utf8(bytes).ok())
            .unwrap_or("")
    }
}

/// The hook's body inside a guard: records the site and returns. It never
/// panics, allocates or does I/O.
fn record(info: &PanicHookInfo<'_>) {
    let Some(location) = info.location() else {
        return;
    };
    let site = PanicSite::new(
        location.file(),
        location.line(),
        location.column(),
        info.payload_as_str().unwrap_or(""),
    );
    // `try_with`: a thread that is tearing down has no cell, and the hook must
    // not panic. The cell has no destructor, so it never is.
    let _ = SITE.try_with(|cell| cell.set(Some(site)));
}

/// Takes the site the hook recorded for the panic a guard just caught.
fn take_site() -> Option<PanicSite> {
    SITE.try_with(Cell::take).ok().flatten()
}

/// Installs the panic hook that fills in [`PanicSite`]s, once per process.
///
/// Call it from the app, after any other `std::panic::set_hook` of its own: a
/// later `set_hook` replaces this hook. It takes the previous hook with
/// `std::panic::take_hook` and sets one that, on a thread inside a guard,
/// records the panic's [`PanicSite`] and returns, and otherwise calls the
/// previous hook unchanged. The library never installs it on its own.
///
/// A second call does nothing: the first call's previous hook stays the one
/// outside a guard, and no hook wraps another copy of itself.
///
/// # Examples
///
/// ```
/// use tutti_rt_metrics::SharedCounter;
/// use tutti_rt_panic::{PanicCounter, install_hook};
///
/// install_hook();
/// let guard = PanicCounter::new(SharedCounter::<u64>::new());
/// let payload = guard.run(|| -> () { panic!("lost the device") }).unwrap_err();
/// let site = payload.site().unwrap();
/// assert_eq!(site.file(), file!());
/// assert_eq!(site.message(), "lost the device");
/// ```
pub fn install_hook() {
    static INSTALLED: Once = Once::new();
    INSTALLED.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if DEPTH.try_with(|depth| depth.get() > 0).unwrap_or(false) {
                record(info);
            } else {
                previous(info);
            }
        }));
    });
}

/// Runs `body` and returns its value, or the payload of its panic; the caller
/// frees it. Nothing is counted or remembered: a panic to count goes through a
/// [`PanicCounter`], and a body that must not run again after one through a
/// [`Fuse`].
///
/// # Errors
///
/// The [`Payload`] of the panic.
///
/// # Examples
///
/// ```
/// use tutti_rt_panic::catch;
///
/// assert_eq!(catch(|| 5).ok(), Some(5));
/// let payload = catch(|| -> i32 { panic!("the thread's body failed") }).unwrap_err();
/// assert_eq!(payload.message(), "the thread's body failed");
/// ```
#[expect(
    clippy::result_large_err,
    reason = "the Err is a caught panic, a cold path; boxing the payload would allocate"
)]
pub fn catch<R>(body: impl FnOnce() -> R) -> Result<R, Payload> {
    let _mark = DepthMark::enter();
    catch_unwind(AssertUnwindSafe(body)).map_err(|payload| Payload::new(payload, take_site()))
}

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
    #[expect(
        clippy::result_large_err,
        reason = "the Err is a caught panic, a cold path; boxing the payload would allocate"
    )]
    pub fn run<R>(&self, body: impl FnOnce() -> R) -> Result<R, Payload> {
        catch(body).inspect_err(|_| self.panics.add(C::from_words([1])))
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

impl<R> Fused<R> {
    /// Returns `true` if the body ran to its end: [`Ran`](Self::Ran). It did not
    /// if it panicked, or if the fuse was already blown.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_panic::Fuse;
    ///
    /// let fuse = Fuse::new();
    /// let mut undelivered = 0;
    /// for event in [1, 2, 3] {
    ///     if !fuse.run(|| assert_ne!(event, 2)).is_ran() {
    ///         undelivered += 1;
    ///     }
    /// }
    /// // The event whose body panicked, and the one the blown fuse skipped.
    /// assert_eq!(undelivered, 2);
    /// ```
    #[must_use]
    pub const fn is_ran(&self) -> bool {
        matches!(self, Self::Ran(_))
    }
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
        match catch(body) {
            Ok(value) => Fused::Ran(value),
            Err(payload) => {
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
    // Where the panic was raised, when the hook is installed. It is a fact of the
    // caught panic, so it lives here once and `Fused` and `Result` carry it.
    site: Option<PanicSite>,
    _control: ControlDrop<Payload>,
}

impl Payload {
    fn new(payload: Box<dyn core::any::Any + Send>, site: Option<PanicSite>) -> Self {
        Self {
            payload: Some(payload),
            site,
            _control: ControlDrop::new(),
        }
    }

    /// Where the panic was raised and the start of its message, or `None` when
    /// [`install_hook`] was not called (or a later `set_hook` replaced it).
    #[must_use]
    pub fn site(&self) -> Option<PanicSite> {
        self.site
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
