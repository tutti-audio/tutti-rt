//! Make sure that a call which must run on the program's main thread does run there.
//!
//! Window toolkits, plugin formats and some operating system frameworks require some calls on the
//! *main thread*: the thread the operating system started your program on. A [`MainThreadMarker`]
//! is a small value that proves you are on it. A function that takes one cannot be called from any
//! other thread.
//!
//! This matters for audio programs, because their *audio thread* (the one a sound driver calls to
//! fill each buffer) must never wait or do the work a user interface does, or you hear a click.
//!
//! # Examples
//!
//! The marker is made on the main thread and passed to what needs it:
//!
//! ```
//! use tutti_rt_main_thread::MainThreadMarker;
//!
//! fn open_window(_: MainThreadMarker) {}
//!
//! // A doctest's `main` runs on the process's main thread.
//! let main = MainThreadMarker::new().expect("on the main thread");
//! open_window(main);
//! ```
//!
//! On any other thread there is no marker:
//!
//! ```
//! use tutti_rt_main_thread::MainThreadMarker;
//!
//! let other = std::thread::spawn(|| MainThreadMarker::new().is_none());
//! assert!(other.join().unwrap());
//! ```
//!
//! # What should you use?
//!
//! - To require the main thread in your function: take a [`MainThreadMarker`].
//! - To ask later, from a callback on an unknown thread, whether this is that thread:
//!   [`MainThreadMarker::thread`] and [`MainThreadId::is_current`].
//! - To keep a value that only the main thread may touch inside a shared structure:
//!   [`MainThreadCell`].
//! - To number the threads you meet: [`current_thread_id`].
//!
//! # Making a marker
//!
//! [`MainThreadMarker::new`] asks the operating system, and is `Some` only on the main thread:
//!
//! - macOS, FreeBSD, DragonFly and OpenBSD: `pthread_main_np`.
//! - Linux and Android: the thread id equals the process id (the main thread leads the thread
//!   group).
//! - Windows: code that the loader runs on the primary thread before `main` records its id, and the
//!   query compares it with the caller's.
//! - Any other target, the web included: no thread is known to be the main one, so it is always
//!   `None`.
//!
//! Make the marker once in `main` and pass it down. A test harness, whose tests run on its own
//! threads, can use the `unsafe` constructor [`MainThreadMarker::new_unchecked`]. A crate that
//! forbids `unsafe` cannot make a marker anywhere else.
//!
//! # Platform support
//!
//! `current_thread_id` exists on Unix and Windows only. The crate is `no_std`.

// The `unsafe` in this crate.
//
// The `unsafe` is of three kinds: the operating system queries, one module per system, each behind
// a safe function; `new_unchecked`, whose `# Safety` section names your duty; and the `Send` and
// `Sync` implementations of `MainThreadCell`, which its thread check makes sound.

#![cfg_attr(not(test), no_std)]

use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::mem::ManuallyDrop;

#[cfg_attr(any(target_os = "linux", target_os = "android"), path = "linux.rs")]
#[cfg_attr(
    any(
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "openbsd"
    ),
    path = "pthread.rs"
)]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(
    not(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        target_os = "freebsd",
        target_os = "dragonfly",
        target_os = "openbsd",
        windows
    )),
    path = "unsupported.rs"
)]
mod os;

#[cfg_attr(unix, path = "id_unix.rs")]
#[cfg_attr(windows, path = "id_windows.rs")]
#[cfg_attr(not(any(unix, windows)), path = "id_unsupported.rs")]
mod id;

/// The calling thread's raw OS identity, where the target can tell threads apart.
fn this_thread() -> Option<usize> {
    id::KNOWN.then(id::raw)
}

/// Returns a number that names the calling thread.
///
/// No two threads running at once get the same number, and a thread always gets the same one. The
/// operating system may give a finished thread's number to a new one. The number is never zero and
/// its top bit is clear, so `0` in an atomic can mean "no thread", and you can shift it left by one
/// to keep a flag beside it.
///
/// It allocates nothing, takes no lock and makes no system call, so the audio thread may call it.
/// `std::thread::current` allocates on some first calls.
///
/// # Examples
///
/// ```
/// use tutti_rt_main_thread::current_thread_id;
///
/// let here = current_thread_id();
/// assert_eq!(here, current_thread_id()); // the same thread, the same number
/// let there = std::thread::spawn(current_thread_id).join().unwrap();
/// assert_ne!(here, there);
/// ```
#[cfg(any(unix, windows))]
#[must_use]
pub fn current_thread_id() -> core::num::NonZeroUsize {
    // On a 64-bit target the raw value is a user-space address or a 32-bit id, so
    // its top bit is already clear. On a 32-bit target an address may use the top
    // bit; `pthread_t` addresses and Windows thread ids are even, so halving keeps
    // them distinct.
    let spare = u32::from(usize::BITS == 32);
    core::num::NonZeroUsize::MIN.saturating_add(id::raw() >> spare)
}

/// Proof that the holder is on the process's main thread.
///
/// Make one with [`MainThreadMarker::new`]. It is zero-sized and `Copy`, but neither `Send` nor
/// `Sync`, so it cannot leave the thread that made it.
///
/// # Examples
///
/// It copies freely on its own thread:
///
/// ```
/// use tutti_rt_main_thread::MainThreadMarker;
///
/// // A doctest's `main` runs on the process's main thread.
/// let main = MainThreadMarker::new().expect("on the main thread");
/// let again = main; // `Copy`
/// let _ = (main, again);
/// ```
///
/// It cannot be sent to another thread:
///
/// ```compile_fail
/// use tutti_rt_main_thread::MainThreadMarker;
///
/// let main = MainThreadMarker::new().unwrap();
/// std::thread::spawn(move || {
///     drop(main);
/// });
/// ```
///
/// Nor shared by reference:
///
/// ```compile_fail
/// use tutti_rt_main_thread::MainThreadMarker;
///
/// let main = MainThreadMarker::new().unwrap();
/// std::thread::scope(|s| {
///     s.spawn(|| {
///         let shared: &MainThreadMarker = &main;
///         drop(*shared);
///     });
/// });
/// ```
///
/// And the unchecked constructor needs `unsafe`:
///
/// ```compile_fail
/// use tutti_rt_main_thread::MainThreadMarker;
///
/// let _main = MainThreadMarker::new_unchecked();
/// ```
#[derive(Debug, Clone, Copy)]
pub struct MainThreadMarker {
    // A raw pointer is neither `Send` nor `Sync`.
    _not_send: PhantomData<*const ()>,
}

impl MainThreadMarker {
    /// Returns the marker if the calling thread is the process's main thread, or `None`.
    ///
    /// On Windows, in a DLL loaded from another thread than the primary one, the main thread is the
    /// one that loaded it. An embedder in that case uses [`new_unchecked`](Self::new_unchecked).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_main_thread::MainThreadMarker;
    ///
    /// // A doctest's `main` runs on the process's main thread.
    /// assert!(MainThreadMarker::new().is_some());
    ///
    /// // Any other thread gets `None`.
    /// assert!(std::thread::spawn(|| MainThreadMarker::new().is_none()).join().unwrap());
    /// ```
    #[must_use]
    pub fn new() -> Option<MainThreadMarker> {
        os::is_main_thread().then_some(MainThreadMarker {
            _not_send: PhantomData,
        })
    }

    /// Returns the marker without asking the operating system.
    ///
    /// It is for a test harness, whose tests run on threads the harness started, and for an
    /// embedder whose user interface thread is not the operating system's main thread (a plugin in
    /// a host application).
    ///
    /// # Safety
    ///
    /// The caller must ensure that this thread acts as the program's main thread for as long as the
    /// marker exists. Code that takes the marker is only sound on one thread (a UI toolkit call,
    /// for example), so no other thread may hold a marker or call such code at the same time. If a
    /// [`MainThreadCell`] is made for this thread, the thread must also run for as long as the cell
    /// is used, because a later thread may be given its identity.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_main_thread::MainThreadMarker;
    ///
    /// // A test thread stands in for the main thread.
    /// std::thread::spawn(|| {
    ///     // SAFETY: this is the only thread that uses main-thread-only code.
    ///     let _main = unsafe { MainThreadMarker::new_unchecked() };
    /// })
    /// .join()
    /// .unwrap();
    /// ```
    #[must_use]
    pub unsafe fn new_unchecked() -> MainThreadMarker {
        MainThreadMarker {
            _not_send: PhantomData,
        }
    }
}

impl MainThreadMarker {
    /// Returns the identity of the marker's thread, which can be sent to other threads.
    ///
    /// A callback that a C library runs on a thread of its own can then ask
    /// [`MainThreadId::is_current`] whether it is on that thread. For a marker made with
    /// [`new_unchecked`](Self::new_unchecked), it names the thread the embedder chose.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_main_thread::MainThreadMarker;
    ///
    /// let id = MainThreadMarker::new().expect("on the main thread").thread();
    /// assert!(id.is_current());
    /// assert!(!std::thread::spawn(move || id.is_current()).join().unwrap());
    /// ```
    #[must_use]
    pub fn thread(self) -> MainThreadId {
        MainThreadId { id: this_thread() }
    }
}

/// The identity of a marker's thread, from [`MainThreadMarker::thread`].
///
/// Unlike the marker it is `Send` and `Sync`: holding it proves nothing. It only answers
/// [`is_current`](Self::is_current). It names the thread while that thread runs; the operating
/// system may give the identity to a thread started after it ends.
#[derive(Debug, Clone, Copy)]
pub struct MainThreadId {
    /// The whole identity the OS gave, and `None` where the target cannot tell
    /// threads apart.
    id: Option<usize>,
}

impl MainThreadId {
    /// Returns `true` if the calling thread is the one this id names.
    ///
    /// It allocates nothing, takes no lock and makes no system call, so the audio thread may ask.
    ///
    /// On a target that is neither Unix nor Windows, it is `true` on a web target without the
    /// `atomics` feature (which has one thread) and `false` elsewhere.
    ///
    /// # Examples
    ///
    /// A callback on a thread of its own is not on the main thread:
    ///
    /// ```
    /// use tutti_rt_main_thread::MainThreadMarker;
    ///
    /// let id = MainThreadMarker::new().expect("on the main thread").thread();
    /// let on_main = std::thread::spawn(move || id.is_current()).join().unwrap();
    /// assert!(!on_main);
    /// ```
    #[must_use]
    pub fn is_current(self) -> bool {
        self.id.is_some() && self.id == this_thread()
    }
}

/// A slot for a value that only the main thread may put in or take out.
///
/// The cell is `Send` and `Sync` whatever `T` is. So it can sit in a structure that other threads
/// share and drop, while its value (an `Rc`, a UI handle, a pointer a C library ties to one thread)
/// stays on the thread a [`MainThreadId`] names. Every call from another thread is refused.
///
/// # Examples
///
/// Another thread has the cell but cannot reach the value:
///
/// ```
/// use std::rc::Rc;
/// use std::sync::Arc;
/// use tutti_rt_main_thread::{MainThreadCell, MainThreadMarker};
///
/// let main = MainThreadMarker::new().expect("on the main thread");
/// let cell = Arc::new(MainThreadCell::new(main.thread()));
/// assert!(cell.set(Rc::new(7)).is_ok());
///
/// let shared = Arc::clone(&cell);
/// std::thread::spawn(move || assert!(shared.take().is_none()))
///     .join()
///     .unwrap();
///
/// assert_eq!(cell.take().as_deref(), Some(&7));
/// ```
///
/// # The value is never dropped by the cell
///
/// A value still in the cell when the cell is dropped is leaked. The cell may be dropped on any
/// thread, and only the main one may run the value's destructor. Take the value out first.
pub struct MainThreadCell<T> {
    thread: MainThreadId,
    value: UnsafeCell<Option<ManuallyDrop<T>>>,
}

// SAFETY: `value` is read or written only by `set` and `take`, each after seeing
// that the calling thread is the one `thread` names, so a `T` is put in, reached
// and taken out on that thread alone. Neither call lends a reference out or runs
// code of `T`'s, so no two accesses overlap. Dropping the cell does not touch the
// `T` (`ManuallyDrop`), so a cell moved to and dropped on another thread leaks
// it there.
unsafe impl<T> Send for MainThreadCell<T> {}
// SAFETY: as above; `&MainThreadCell` offers only `set` and `take`.
unsafe impl<T> Sync for MainThreadCell<T> {}

impl<T> MainThreadCell<T> {
    /// Creates an empty cell for the thread `thread` names.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_main_thread::{MainThreadCell, MainThreadMarker};
    ///
    /// let main = MainThreadMarker::new().expect("on the main thread");
    /// let cell = MainThreadCell::<u32>::new(main.thread());
    /// assert_eq!(cell.take(), None);
    /// ```
    #[must_use]
    pub const fn new(thread: MainThreadId) -> Self {
        Self {
            thread,
            value: UnsafeCell::new(None),
        }
    }

    /// Puts `value` in the cell.
    ///
    /// # Errors
    ///
    /// Returns `value` back, and leaves the cell as it was, if the calling thread is not the cell's
    /// or the cell already has a value.
    ///
    /// # Examples
    ///
    /// A full cell refuses, and so does another thread:
    ///
    /// ```
    /// use tutti_rt_main_thread::{MainThreadCell, MainThreadMarker};
    ///
    /// let main = MainThreadMarker::new().expect("on the main thread");
    /// let cell = MainThreadCell::new(main.thread());
    /// assert_eq!(cell.set(1), Ok(()));
    /// assert_eq!(cell.set(2), Err(2)); // already full
    ///
    /// std::thread::scope(|s| {
    ///     s.spawn(|| assert_eq!(cell.set(3), Err(3))); // the wrong thread
    /// });
    /// ```
    pub fn set(&self, value: T) -> Result<(), T> {
        if !self.thread.is_current() {
            return Err(value);
        }
        // SAFETY: this is the cell's thread, the only one that reaches `value`,
        // and no reference into the cell outlives a call, so this one is alone.
        let slot = unsafe { &mut *self.value.get() };
        if slot.is_some() {
            return Err(value);
        }
        *slot = Some(ManuallyDrop::new(value));
        Ok(())
    }

    /// Takes the value out, leaving the cell empty.
    ///
    /// It returns `None` when the cell is empty, and on any thread but the cell's, where the value
    /// stays in.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_main_thread::{MainThreadCell, MainThreadMarker};
    ///
    /// let main = MainThreadMarker::new().expect("on the main thread");
    /// let cell = MainThreadCell::new(main.thread());
    /// cell.set("window").unwrap();
    ///
    /// std::thread::scope(|s| {
    ///     s.spawn(|| assert_eq!(cell.take(), None)); // not from here
    /// });
    /// assert_eq!(cell.take(), Some("window"));
    /// assert_eq!(cell.take(), None); // empty now
    /// ```
    #[must_use = "a value taken and ignored is dropped here"]
    pub fn take(&self) -> Option<T> {
        if !self.thread.is_current() {
            return None;
        }
        // SAFETY: as in `set`.
        let slot = unsafe { &mut *self.value.get() };
        slot.take().map(ManuallyDrop::into_inner)
    }
}

impl<T> core::fmt::Debug for MainThreadCell<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // The value is not read: the caller may be on any thread.
        f.debug_struct("MainThreadCell")
            .field("thread", &self.thread)
            .finish_non_exhaustive()
    }
}

// The README's examples are compiled as tests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicUsize, Ordering};

    /// **A token is made only on the main thread**: the test harness runs this
    /// on a thread it spawned, and the OS says that is not the main thread.
    #[test]
    fn a_spawned_thread_is_not_the_main_thread() {
        assert!(MainThreadMarker::new().is_none());
        assert!(
            std::thread::spawn(|| MainThreadMarker::new().is_none())
                .join()
                .unwrap()
        );
    }

    /// **An id names the marker's thread**, also for a marker an embedder made
    /// with `new_unchecked` on a thread that is not the OS's main thread, and no
    /// other thread.
    #[test]
    fn an_id_is_current_on_its_thread_only() {
        // SAFETY: this test thread is the only one that uses main-thread-only code.
        let id = unsafe { MainThreadMarker::new_unchecked() }.thread();
        assert!(id.is_current());
        assert!(!std::thread::spawn(move || id.is_current()).join().unwrap());
        assert!(id.is_current());
    }

    /// **An id made on another thread is not this one's.**
    #[test]
    fn an_id_from_another_thread_is_not_current_here() {
        let id = std::thread::spawn(|| {
            // SAFETY: this thread is the only one that uses main-thread-only code.
            let id = unsafe { MainThreadMarker::new_unchecked() }.thread();
            assert!(id.is_current());
            id
        })
        .join()
        .unwrap();
        assert!(!id.is_current());
    }

    /// The id crosses threads, and so does a cell of a value that does not.
    const _: () = {
        const fn send_sync<T: Send + Sync>() {}
        send_sync::<MainThreadId>();
        send_sync::<MainThreadCell<std::rc::Rc<()>>>();
    };

    /// A value that counts its drops, with no heap of its own: the tests leak it.
    struct Counted<'a>(&'a AtomicUsize);

    impl Drop for Counted<'_> {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn here() -> MainThreadId {
        // SAFETY: each test thread uses only the cells it makes, and outlives them.
        unsafe { MainThreadMarker::new_unchecked() }.thread()
    }

    /// **The cell's thread puts a value in and takes it out**, once.
    #[test]
    fn a_cell_gives_back_what_was_set() {
        let cell = MainThreadCell::new(here());
        assert_eq!(cell.take(), None);
        assert_eq!(cell.set(1), Ok(()));
        assert_eq!(cell.take(), Some(1));
        assert_eq!(cell.take(), None);
    }

    /// **A full cell refuses**: the new value comes back and the old one stays.
    #[test]
    fn a_full_cell_refuses_a_second_value() {
        let cell = MainThreadCell::new(here());
        assert_eq!(cell.set(1), Ok(()));
        assert_eq!(cell.set(2), Err(2));
        assert_eq!(cell.take(), Some(1));
    }

    /// **Another thread neither puts in nor takes out**, whether the cell is
    /// empty or full.
    #[test]
    fn another_thread_is_refused() {
        let cell = MainThreadCell::new(here());
        std::thread::scope(|s| {
            s.spawn(|| assert_eq!(cell.set(1), Err(1)));
        });
        assert_eq!(cell.take(), None);
        assert_eq!(cell.set(2), Ok(()));
        std::thread::scope(|s| {
            s.spawn(|| assert_eq!(cell.take(), None));
        });
        assert_eq!(cell.take(), Some(2));
    }

    /// **Dropping a full cell leaks its value**, on its own thread and on
    /// another, and a value that is taken or refused is the caller's to drop.
    #[test]
    fn a_dropped_cell_leaks_its_value() {
        let drops = AtomicUsize::new(0);

        {
            let cell = MainThreadCell::new(here());
            assert!(cell.set(Counted(&drops)).is_ok());
        }
        assert_eq!(drops.load(Ordering::Relaxed), 0);

        let cell = MainThreadCell::new(here());
        assert!(cell.set(Counted(&drops)).is_ok());
        std::thread::scope(|s| {
            s.spawn(move || {
                let _dropped_here = cell;
            });
        });
        assert_eq!(drops.load(Ordering::Relaxed), 0);

        let cell = MainThreadCell::new(here());
        assert!(cell.set(Counted(&drops)).is_ok());
        drop(cell.set(Counted(&drops)));
        assert_eq!(drops.load(Ordering::Relaxed), 1);
        drop(cell.take());
        assert_eq!(drops.load(Ordering::Relaxed), 2);
    }

    /// **Threads that run at once have different numbers**, each non-zero with a
    /// clear top bit, and each the same at every call.
    #[test]
    fn running_threads_have_distinct_numbers() {
        const THREADS: usize = 16;
        let all_running = std::sync::Barrier::new(THREADS);
        let mut ids: Vec<usize> = std::thread::scope(|s| {
            let spawned: Vec<_> = (0..THREADS)
                .map(|_| {
                    s.spawn(|| {
                        let id = current_thread_id();
                        all_running.wait();
                        assert_eq!(id, current_thread_id());
                        id.get()
                    })
                })
                .collect();
            spawned.into_iter().map(|t| t.join().unwrap()).collect()
        });
        ids.push(current_thread_id().get());
        for &id in &ids {
            assert_eq!(id >> (usize::BITS - 1), 0, "{id:#x} has its top bit set");
        }
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), THREADS + 1);
    }
}
