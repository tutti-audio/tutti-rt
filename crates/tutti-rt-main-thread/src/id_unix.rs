//! Unix: a thread's identity is `pthread_self`, a read of the calling thread's own
//! data, with no system call.

pub(super) const KNOWN: bool = true;

pub(super) fn raw() -> usize {
    // SAFETY: `pthread_self` takes no arguments, touches no memory and cannot fail.
    let thread = unsafe { libc::pthread_self() };
    // `pthread_t` is an integer on some targets and a pointer on others, never
    // wider than a pointer, and equal values name the same thread.
    thread as usize
}
