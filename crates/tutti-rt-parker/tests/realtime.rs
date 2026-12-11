//! The waking side of a parker inside an `RtScope`: under the scope's `rtsan`
//! feature, RealtimeSanitizer aborts if any of these calls allocates, frees,
//! locks or waits. The parked thread lives outside the scope.

#![cfg(not(loom))]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tutti_rt_parker::{Unparker, parker};
use tutti_rt_scope::RtScope;

/// A thread parks until a flag is set; the audio thread sets it and unparks,
/// with and without the caller's own fence, and one fence for several
/// parkers.
#[test]
fn unparking_a_parked_thread_runs_inside_a_scope() {
    let (unparker, mut parker) = parker();
    let (other, _other_parker) = tutti_rt_parker::parker();
    let work = Arc::new(AtomicBool::new(false));
    let parked = std::thread::spawn({
        let work = Arc::clone(&work);
        move || {
            while !work.load(Ordering::Acquire) {
                parker.park(|| work.load(Ordering::Acquire));
            }
        }
    });
    {
        let _block = RtScope::enter();
        work.store(true, Ordering::Release);
        // A parker that is awake, or not yet parked, is not a failure: the
        // calls only must not allocate, lock or wait.
        unparker.unpark();
        std::sync::atomic::fence(Ordering::SeqCst);
        unparker.unpark_after_fence();
        let woken = Unparker::unpark_first(&[unparker.clone(), other], 2);
        assert!(woken <= 2);
    }
    parked.join().expect("the parked thread saw the work");
}
