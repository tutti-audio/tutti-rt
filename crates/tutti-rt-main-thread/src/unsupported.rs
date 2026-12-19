//! A target with no OS main-thread query wired: no thread is known to be the
//! main one, so `MainThreadMarker::new` is always `None`. The crate still compiles.

pub(super) fn is_main_thread() -> bool {
    false
}

/// No thread identity is wired on this target.
#[derive(Debug, Clone, Copy)]
pub(super) struct RawThread;

pub(super) fn current_thread() -> RawThread {
    RawThread
}

/// A web target without the `atomics` feature has one thread, so every thread is
/// that one; anywhere else the answer is unknown, so it is no.
pub(super) fn same_thread(_: RawThread, _: RawThread) -> bool {
    cfg!(all(target_family = "wasm", not(target_feature = "atomics")))
}
