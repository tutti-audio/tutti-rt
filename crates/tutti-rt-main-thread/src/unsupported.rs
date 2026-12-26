//! A target with no main-thread query: no thread is known to be the main one, so
//! `MainThreadMarker::new` is always `None`. The crate still compiles.

pub(super) fn is_main_thread() -> bool {
    false
}
