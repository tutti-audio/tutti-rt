//! Apple platforms, FreeBSD, DragonFly and OpenBSD: `pthread_main_np` answers whether the calling thread is the
//! process's main thread.

pub(super) fn is_main_thread() -> bool {
    // SAFETY: `pthread_main_np` takes no arguments, touches no memory and
    // cannot fail.
    unsafe { libc::pthread_main_np() != 0 }
}

/// A thread's identity: `pthread_self`, a read of the calling thread's own data,
/// with no system call.
pub(super) type RawThread = libc::pthread_t;

pub(super) fn current_thread() -> RawThread {
    // SAFETY: `pthread_self` takes no arguments, touches no memory and cannot fail.
    unsafe { libc::pthread_self() }
}

pub(super) fn same_thread(a: RawThread, b: RawThread) -> bool {
    // `pthread_t` is an integer on Linux and Android and a pointer on Apple platforms and the BSDs, and their
    // `pthread_equal` is this comparison.
    a == b
}
