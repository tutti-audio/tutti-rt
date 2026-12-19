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
//! # Platform support
//!
//! `new` returns `None` on every thread on a target with no main-thread query,
//! the web included.
//!
//! # Implementation notes
//!
//! The `unsafe` is the OS queries, one module per OS, each behind a safe function,
//! and `new_unchecked`, whose `# Safety` section names the caller's duty.
#![cfg_attr(not(test), no_std)]

use core::marker::PhantomData;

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
    /// hold a token or call such code at the same time.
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
        MainThreadId {
            raw: os::current_thread(),
        }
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
    raw: os::RawThread,
}

// SAFETY: the raw identity is a value the OS hands out (a `pthread_t`, a thread
// id) that this type only compares; it is never dereferenced, so any thread may
// hold or share it.
unsafe impl Send for MainThreadId {}
// SAFETY: as above; `is_current` only reads the value.
unsafe impl Sync for MainThreadId {}

impl MainThreadId {
    /// Whether the calling thread is the one this id names.
    ///
    /// It allocates nothing, takes no lock and makes no system call, so an audio
    /// thread may ask it.
    ///
    /// On a target with no thread query wired, it is `true` on a web target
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
        os::same_thread(self.raw, os::current_thread())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// The id crosses threads.
    const _: () = {
        const fn send_sync<T: Send + Sync>() {}
        send_sync::<MainThreadId>();
    };
}
