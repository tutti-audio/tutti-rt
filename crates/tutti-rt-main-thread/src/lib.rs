#![doc = include_str!("../README.md")]
//!
//! # Making one
//!
//! [`MainThreadMarker::new`] asks the OS whether the calling thread is the process's
//! main thread and is `Some` only then:
//!
//! - macOS and the BSDs that have it (FreeBSD, DragonFly, OpenBSD): `pthread_main_np`.
//! - Linux and Android: the thread id equals the process id (the main thread is
//!   the thread group leader).
//! - Windows: a CRT initializer, which the loader runs on the primary thread
//!   before `main`, records that thread's id, and the query compares it with the
//!   caller's.
//! - Any other target: no thread is known to be the main one, so `new` is
//!   always `None`.
//!
//! Create the token once in `main` and pass it down. Test code, which runs on
//! threads the test harness started, can use the one `unsafe` constructor,
//! [`MainThreadMarker::new_unchecked`]; a crate that forbids `unsafe` cannot
//! make a token anywhere else.
//!
//! # Keeping a value on the main thread
//!
//! A [`MainThreadCell`] holds a value that only one thread may touch, inside a
//! structure that other threads share or drop: it lets that thread alone put the
//! value in and take it out.
//!
//! # Naming threads
//!
//! On Unix and Windows, `current_thread_id` gives a number for the calling thread
//! without allocating, which fits an atomic and leaves its top bit for a flag.
//!
//! # Platform support
//!
//! `new` returns `None` on every thread on a target with no main-thread query,
//! the web included. `current_thread_id` exists on Unix and Windows only.
//!
//! # Implementation notes
//!
//! The `unsafe` is the OS queries, one module per OS, each behind a safe function;
//! `new_unchecked`, whose `# Safety` section names the caller's duty; and the
//! `Send` and `Sync` implementations of `MainThreadCell`, which its thread check
//! makes sound.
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
/// No two threads that are running at once get the same number, and a thread gets
/// the same one every time. The OS may give the number of a thread that has ended
/// to a new one. The number is never zero and its top bit is clear, so `0` in an
/// atomic can mean "no thread" and a caller can shift the number left by one to
/// keep a flag beside it.
///
/// It allocates nothing, takes no lock and makes no system call, so a real-time
/// thread may call it; `std::thread::current` allocates on some first calls.
///
/// ```
/// use tutti_rt_main_thread::current_thread_id;
///
/// let here = current_thread_id();
/// assert_eq!(here, current_thread_id());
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
/// Because it is neither `Send` nor `Sync`, a copy cannot move to another
/// thread, so `Copy` and `Clone` are safe. Made by [`MainThreadMarker::new`].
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
/// It cannot be sent to another thread, so a spawned thread cannot use a
/// main-thread entry:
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
/// Nor shared by reference (`!Sync`):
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
/// The unchecked constructor is `unsafe`, so a crate that forbids `unsafe`
/// cannot make a token off the main thread:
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
    /// Returns the proof if the OS says the calling thread is the process's main
    /// thread, and `None` on any other thread.
    ///
    /// On Windows, inside a DLL loaded off the primary thread, the main thread
    /// is the thread that loaded it; an embedder in that case makes its token
    /// with [`new_unchecked`](Self::new_unchecked).
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_main_thread::MainThreadMarker;
    ///
    /// // A doctest's `main` runs on the process's main thread.
    /// let Some(main) = MainThreadMarker::new() else {
    ///     return; // not the main thread: do not call main-thread-only code
    /// };
    /// let _ = main;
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

    /// Returns the proof without asking the OS.
    ///
    /// For a test harness, whose tests run on threads the harness spawned, and
    /// for an embedder whose UI thread is not the OS's main thread (a plugin
    /// running inside a host application).
    ///
    /// # Safety
    ///
    /// The caller must ensure that this thread acts as the program's main thread
    /// for as long as the token exists: code that takes the token is only sound
    /// on one thread (for example a UI toolkit call), so no other thread may
    /// hold a token or call such code at the same time. If a [`MainThreadCell`]
    /// is made for this thread, the thread must also run for as long as the cell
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
    /// The identity of the thread this marker is on, which can cross threads: a
    /// callback that runs on whatever thread a C library picks asks
    /// [`MainThreadId::is_current`] whether it is on that thread.
    ///
    /// For a marker made with [`new_unchecked`](Self::new_unchecked), this is the
    /// thread the embedder named as its main thread, not the OS's.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_main_thread::MainThreadMarker;
    ///
    /// let main = MainThreadMarker::new().expect("on the main thread");
    /// let id = main.thread();
    /// assert!(id.is_current());
    /// assert!(!std::thread::spawn(move || id.is_current()).join().unwrap());
    /// ```
    #[must_use]
    pub fn thread(self) -> MainThreadId {
        MainThreadId { id: this_thread() }
    }
}

/// The identity of the thread a [`MainThreadMarker`] was on, made by
/// [`MainThreadMarker::thread`].
///
/// Unlike the marker it is `Send` and `Sync`: it proves nothing by being held,
/// it only answers [`is_current`](Self::is_current). It names that thread while
/// the thread runs; the OS may give its identity to a thread started after it
/// ends.
#[derive(Debug, Clone, Copy)]
pub struct MainThreadId {
    /// The whole identity the OS gave, and `None` where the target cannot tell
    /// threads apart.
    id: Option<usize>,
}

impl MainThreadId {
    /// Whether the calling thread is the one this id names.
    ///
    /// It allocates nothing, takes no lock and makes no system call, so an audio
    /// thread may ask it.
    ///
    /// On a target that is neither Unix nor Windows, it is `true` on a web target
    /// without the `atomics` feature (which has one thread) and `false` elsewhere.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_main_thread::MainThreadMarker;
    ///
    /// let id = MainThreadMarker::new().expect("on the main thread").thread();
    /// // A C library calls back on a thread of its own.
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
/// The cell is `Send` and `Sync` whatever `T` is, so it can sit inside a
/// structure that other threads share and drop, while the value in it (an `Rc`, a
/// UI handle, a pointer a C library ties to one thread) stays on the thread a
/// [`MainThreadId`] names. Every call from another thread is refused.
///
/// The cell never drops its value. A value still in it when the cell is dropped
/// is leaked: the cell may be dropped on any thread, and no thread but the main
/// one may run the value's destructor. Take the value out first to drop it.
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
/// // Another thread can hold the cell, but cannot reach the value.
/// let shared = Arc::clone(&cell);
/// std::thread::spawn(move || assert!(shared.take().is_none()))
///     .join()
///     .unwrap();
///
/// assert_eq!(cell.take().as_deref(), Some(&7));
/// ```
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
    /// Returns `value` back, and leaves the cell as it was, when the calling
    /// thread is not the cell's or the cell already holds a value.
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
    /// Returns `None` when the cell is empty, and on any thread but the cell's,
    /// where the value stays in.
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
