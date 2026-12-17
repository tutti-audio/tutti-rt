//! The receiver of a slot inside an `RealtimeScope`: under the scope's `rtsan`
//! feature, RealtimeSanitizer aborts if any of these calls allocates, frees,
//! locks or waits.

use tutti_rt_scope::RealtimeScope;
use tutti_rt_slot::{Returned, slot_with_reason};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Why {
    Restart,
}

/// The receiver takes a sent value, renders with it, replaces it, reads a
/// recall's reason and returns the value, every call inside a scope; the sender
/// sends, recalls and takes back outside it.
#[test]
fn the_receiver_of_a_slot_runs_inside_a_scope() {
    let (mut sender, mut receiver) = slot_with_reason::<Box<u32>, Why>();
    sender.send(Box::new(1)).expect("nothing is in flight");
    {
        let _block = RealtimeScope::enter();
        **receiver
            .receive(|_| {}, |_, _| {})
            .expect("the value is taken") += 1;
        assert_eq!(receiver.recall_reason(), None);
    }
    sender.send(Box::new(10)).expect("the first was received");
    {
        let _block = RealtimeScope::enter();
        let current = receiver
            .receive(|_| {}, |old, new| **new += **old)
            .expect("the replacement is taken");
        assert_eq!(**current, 12);
        assert_eq!(receiver.get_mut().map(|value| **value), Some(12));
    }
    let Some(Returned::Replaced(old)) = sender.take_back() else {
        panic!("the old value is back")
    };
    assert_eq!(*old, 2);
    assert!(
        sender.recall(Why::Restart).is_none(),
        "the receiver has the value"
    );
    let mut stopped = 0;
    {
        let _block = RealtimeScope::enter();
        assert!(
            receiver
                .receive(|value| stopped = **value, |_, _| {})
                .is_none()
        );
        assert_eq!(
            receiver.recall_reason(),
            Some(Why::Restart),
            "the reason, once the value is back"
        );
    }
    assert_eq!(stopped, 12);
    let Some(Returned::Recalled(value)) = sender.take_back() else {
        panic!("the recalled value is back")
    };
    assert_eq!(*value, 12);
}
