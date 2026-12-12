//! The audio end of a handoff inside an `RtScope`: under the scope's `rtsan`
//! feature, RealtimeSanitizer aborts if any of these calls allocates, frees,
//! locks or waits.

#![cfg(not(loom))]

use tutti_rt_atomic_cell::AtomicWord;
use tutti_rt_handoff::{Handback, handoff_with_reason};
use tutti_rt_scope::RtScope;

#[derive(Clone, Copy, Debug, PartialEq, AtomicWord)]
enum Why {
    Stop,
    Restart,
}

/// The audio end takes a lent value, renders with it, reads the recall's reason
/// and returns the value, every call inside a scope; the control end lends,
/// recalls and takes outside it.
#[test]
fn the_audio_end_of_a_handoff_runs_inside_a_scope() {
    let (mut control, mut audio) = handoff_with_reason::<Box<u32>, Why>();
    control.lend(Box::new(1)).expect("nothing is lent yet");
    {
        let _block = RtScope::enter();
        **audio.poll(|_| {}).expect("the offer is taken") += 1;
        assert_eq!(audio.away(), None);
    }
    assert!(
        control.recall(Why::Restart).is_none(),
        "the audio end holds the value"
    );
    let mut stopped = 0;
    {
        let _block = RtScope::enter();
        assert!(audio.poll(|value| stopped = **value).is_none());
        assert_eq!(
            audio.away(),
            Some(Why::Restart),
            "the reason, once the value is back"
        );
    }
    assert_eq!(stopped, 2);
    let Some(Handback::Recalled(value)) = control.take() else {
        panic!("the recalled value is back")
    };
    assert_eq!(*value, 2);
}
