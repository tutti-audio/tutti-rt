//! Stop a Rust panic from leaving a callback that C, the operating system or a plugin calls.
//!
//! A panic that unwinds out of an `extern "C"` function ends the whole program. So the body of such
//! a callback runs inside one of these guards, which catches the panic.
//!
//! Many of these callbacks run on the *audio thread*, which fills each sound buffer and must never
//! wait or free memory, or you hear a click. The guards add neither to a body that returns.
//!
//! # Examples
//!
//! A panic is caught and counted, and the callback can run again:
//!
//! ```
//! use tutti_rt_panic::tutti_rt_metrics::shared_counter;
//! use tutti_rt_panic::PanicCounter;
//!
//! let (writer, panics) = shared_counter::<u64>();
//! let guard = PanicCounter::new(writer);
//! assert_eq!(guard.run(|| 7).ok(), Some(7));
//!
//! let payload = guard.run(|| -> i32 { panic!("a plugin callback went wrong") }).unwrap_err();
//! assert_eq!(payload.message(), "a plugin callback went wrong");
//! drop(payload); // you free it, on a thread where that is allowed
//! assert_eq!(panics.get(), 1);
//! ```
//!
//! A body that must not run again after a panic, because it may have left things half-written:
//!
//! ```
//! use tutti_rt_panic::{Fuse, Fused};
//!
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
//! # Which guard should you use?
//!
//! - The callback is called again and each call stands alone: [`PanicCounter`].
//! - Its state may be half-updated after a panic: [`Fuse`]. The call that blew it returns
//!   [`Fused::Panicked`]. Record the panic (store the cause, say) before you raise any flag that
//!   other threads act on.
//! - The body runs once, such as a thread's, and nothing is remembered: [`catch`].
//!
//! None of them unwinds, even if a panic payload's own drop panics.
//!
//! # Who frees the payload
//!
//! A caught panic comes with a *payload*, a boxed value that Rust allocated. Freeing it is not
//! allowed on the audio thread, so no guard frees it. Each returns it as a [`Payload`], and
//! dropping that frees it.
//!
//! - An operating system callback or a control thread drops it, after reading
//!   [`Payload::message`] if it likes.
//! - The audio thread puts it in a [`PayloadBin`], which another thread clears. It may instead move
//!   it into a place of its own that another thread empties. A payload with no room is kept or
//!   leaked, never dropped there.
//!
//! A drop inside a [`RealtimeScope`](tutti_rt_scope::RealtimeScope), which marks the audio
//! callback, panics in a debug build. It frees the payload first, so the check leaks nothing. A
//! payload whose own drop panics is caught, and the new payload is dropped the same way.
//!
//! # What a panic still costs
//!
//! A body that returns costs nothing. A body that panics never frees on the calling thread through
//! a guard. The guards cannot remove the rest:
//!
//! - Rust allocates the payload's box and the unwinder its exception object: two allocations even
//!   for a literal message. The exception object is freed when the guard catches. Only dropping the
//!   [`Payload`] frees the box.
//! - A formatted message (`panic!("{x}")`) is built into a `String` before the hook runs; a
//!   literal message costs nothing extra.
//! - The panic hook runs before the guard sees the panic. The default one prints to standard error
//!   and may capture a backtrace.
//! - The unwinder's table lookup may take a lock. With glibc 2.35 and libgcc 12, or later, it uses
//!   `_dl_find_object`, which takes none. Older systems use `dl_iterate_phdr`, which does. Other
//!   systems are not measured.
//! - With `panic = "abort"` a panic ends the program and no guard catches it. So does a panic in a
//!   `Drop` while unwinding.
//!
//! # A quieter panic hook
//!
//! Call [`install_hook`] once in your app to replace the hook's work inside a guard. On a guarded
//! thread it then only records a [`PanicSite`] (where the panic was, and the start of its message),
//! with no I/O, backtrace or formatting. [`Payload::site`] returns it. Outside a guard the previous
//! hook runs unchanged. A library never installs it.
//!
//! Without it, every [`Payload::site`] is `None`, and panics are still caught and counted. A later
//! `std::panic::set_hook` replaces it, so call it last, or wrap it. A site's message is cut to
//! [`PanicSite::MESSAGE_CAPACITY`] bytes.
//!
//! [`tutti_rt_metrics`] is re-exported for the [`SharedCounterWriter`] that a [`PanicCounter`] counts
//! with.
//!
//! The crate needs `std` and native 64-bit atomics, and does not build without them. It has no
//! `unsafe` code.
#![forbid(unsafe_code)]

// A guard marks its thread with a thread-local depth that it raises while the body runs and lowers
// on every exit, unwinding included, so nested guards keep the thread marked until the outermost
// one ends. The depth and the site cell are `const`-initialized and have no destructor, so reading
// them allocates nothing and registers nothing, and the hook cannot panic.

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
use tutti_rt_metrics::SharedCounterWriter;
use tutti_rt_scope::ControlDrop;

pub use payload_bin::PayloadBin;
/// Its `shared_counter` and `Count` are what a [`PanicCounter`] counts with.
pub use tutti_rt_metrics;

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

/// Where a caught panic happened, and the start of its message.
///
/// The hook from [`install_hook`] fills it in without allocating, and it is `Copy`. A payload that
/// is neither a `&str` nor a `String` (a `panic_any` of another type) gives an empty message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanicSite {
    file: &'static str,
    line: u32,
    column: u32,
    len: u8,
    message: [u8; Self::MESSAGE_CAPACITY],
}

impl PanicSite {
    /// The most bytes of a message a site keeps: 96, the text a `tutti-rt-log` record keeps, so
    /// that a message copies into one whole.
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

    /// Returns the source file of the panic, as `file!()` names it.
    #[must_use]
    pub fn file(&self) -> &'static str {
        self.file
    }

    /// Returns the line of the panic, counted from 1.
    #[must_use]
    pub fn line(&self) -> u32 {
        self.line
    }

    /// Returns the column of the panic, counted from 1.
    #[must_use]
    pub fn column(&self) -> u32 {
        self.column
    }

    /// Returns the start of the panic's message, cut at a `char` boundary to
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

/// Installs the panic hook that records [`PanicSite`]s. A second call does nothing.
///
/// Call it from your app, after any `std::panic::set_hook` of your own, because a later one
/// replaces this hook. It takes the previous hook with `std::panic::take_hook`. The new one records
/// a site on a thread inside a guard, and otherwise calls the previous hook unchanged.
///
/// # Panics
///
/// If called from a thread that is panicking, as `std::panic::set_hook` does.
///
/// # Examples
///
/// ```
/// use tutti_rt_panic::{catch, install_hook};
///
/// install_hook();
/// let payload = catch(|| panic!("lost the device")).unwrap_err();
/// let site = payload.site().unwrap();
/// assert_eq!(site.file(), file!());
/// assert_eq!(site.message(), "lost the device");
/// ```
///
/// A long message is cut:
///
/// ```
/// use tutti_rt_panic::{PanicSite, catch, install_hook};
///
/// install_hook();
/// let payload = catch(|| panic!("{}", "x".repeat(200))).unwrap_err();
/// assert_eq!(payload.site().unwrap().message().len(), PanicSite::MESSAGE_CAPACITY);
/// assert_eq!(payload.message().len(), 200); // the payload keeps all of it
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

/// Runs `body` and returns its value, or the payload of its panic.
///
/// Nothing is counted or remembered. To count panics use a [`PanicCounter`]; for a body that must
/// not run again after one, a [`Fuse`].
///
/// # Errors
///
/// Returns the [`Payload`] of the panic. You free it.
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

/// A guard for a callback that may be called again after a panic: it counts each one.
///
/// `C` is a [`Count`] with one total, such as `u64`. Each caught panic adds one to the
/// [`SharedCounterWriter`]'s total. Clones share the count. For a callback that must stop after one
/// panic, use a [`Fuse`].
///
/// The panic hook runs before the guard sees the panic, and the default one writes to standard
/// error.
pub struct PanicCounter<C: Count<Words = [u64; 1]>> {
    panics: SharedCounterWriter<C>,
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
    /// Creates a guard that counts into `panics`.
    ///
    /// Keep the reader that came with it to read the count.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::shared_counter;
    /// use tutti_rt_panic::PanicCounter;
    ///
    /// let (writer, panics) = shared_counter::<u64>();
    /// let guard = PanicCounter::new(writer);
    /// assert!(guard.run(|| 1).is_ok());
    /// assert_eq!(panics.get(), 0); // nothing panicked
    /// ```
    #[must_use]
    pub fn new(panics: SharedCounterWriter<C>) -> Self {
        Self { panics }
    }

    /// Runs `body` and returns its value.
    ///
    /// # Errors
    ///
    /// If `body` panics, it adds one to the count and returns the [`Payload`], which you free. The
    /// panic is counted once, whatever you do with the payload.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_metrics::shared_counter;
    /// use tutti_rt_panic::PanicCounter;
    ///
    /// let (writer, panics) = shared_counter::<u64>();
    /// let guard = PanicCounter::new(writer);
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

/// A guard that runs a callback until it panics once. After that, [`run`](Fuse::run) skips it.
///
/// The fuse records nothing about the panic. The call that blew it returns [`Fused::Panicked`] with
/// the [`Payload`], and you record the panic and free the payload. For a callback that may run
/// again after a panic, use a [`PanicCounter`].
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
    /// This call's body panicked and blew the fuse. Exactly one call per fuse returns this; record
    /// the panic and free the payload.
    Panicked(Payload),
    /// This call's body panicked after another call had already blown the fuse. Free the payload;
    /// the call that returned [`Fused::Panicked`] records the panic.
    AlsoPanicked(Payload),
    /// The fuse was already blown, so the body did not run.
    Skipped,
}

impl<R> Fused<R> {
    /// Returns `true` if the body ran to its end. It is `false` if it panicked or was skipped.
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

    /// Runs `body`, unless the fuse is blown.
    ///
    /// A panic in it blows the fuse and returns [`Fused::Panicked`], exactly once per fuse. A body
    /// that panics after another one blew it returns [`Fused::AlsoPanicked`]. Every later call
    /// returns [`Fused::Skipped`] without running its body.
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

    /// Returns `true` if a body has panicked in this fuse, so no later one runs.
    ///
    /// A call that returned [`Fused::Panicked`] or [`Fused::AlsoPanicked`] had blown the fuse
    /// before it returned. The read is `Relaxed`, as the flag in [`run`](Self::run) is: to order it
    /// against your own state, use your own lock.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_panic::Fuse;
    ///
    /// let fuse = Fuse::new();
    /// assert!(!fuse.is_blown());
    /// let _ = fuse.run(|| panic!("boom"));
    /// assert!(fuse.is_blown());
    /// ```
    #[must_use]
    pub fn is_blown(&self) -> bool {
        self.blown.load(Ordering::Relaxed)
    }
}

/// The payload of a caught panic. Whoever has it frees it by dropping it.
///
/// Drop it on a thread where freeing is allowed (see
/// [who frees the payload](crate#who-frees-the-payload)). A drop inside a
/// [`RealtimeScope`](tutti_rt_scope::RealtimeScope) panics in a debug build. Its drop never
/// unwinds, even if the payload's own drop panics.
///
/// It is `Send`, so the audio thread can move it elsewhere. It is not `Clone`: there is one owner
/// and one free.
///
/// # Examples
///
/// ```
/// use tutti_rt_panic::catch;
///
/// let payload = catch(|| panic!("lost the {}", "device")).unwrap_err();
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

    /// Returns where the panic happened, or `None` if [`install_hook`] was not called (or a later
    /// `set_hook` replaced it).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_panic::{catch, install_hook};
    ///
    /// install_hook();
    /// let payload = catch(|| panic!("boom")).unwrap_err();
    /// assert_eq!(payload.site().unwrap().file(), file!());
    /// ```
    #[must_use]
    pub fn site(&self) -> Option<PanicSite> {
        self.site
    }

    /// Returns the panic's message.
    ///
    /// It is the text of a `&str` or `String` payload, which `panic!` with a message makes. For
    /// another type, as `panic_any` can raise, it is `(not a string)`.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_panic::catch;
    ///
    /// let payload = catch(|| std::panic::panic_any(7_u32)).unwrap_err();
    /// assert_eq!(payload.message(), "(not a string)");
    /// ```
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
    /// Frees the payload. A drop that panics hands over that panic's payload, which is dropped the
    /// same way, so nothing unwinds out and nothing leaks.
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
