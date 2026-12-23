//! Windows: a thread's identity is its thread id, which no other running thread
//! shares, read from the calling thread's own data with no system call.

use windows_sys::Win32::System::Threading::GetCurrentThreadId;

pub(super) const KNOWN: bool = true;

pub(super) fn raw() -> usize {
    // SAFETY: `GetCurrentThreadId` takes no arguments and cannot fail.
    unsafe { GetCurrentThreadId() as usize }
}
