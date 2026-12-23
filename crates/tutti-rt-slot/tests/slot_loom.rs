//! `loom` models of the slot: the shipped code, whose atomics are loom's under the
//! flag (see `src/sync.rs`). `ArrayQueue` is not modelled: each of its calls is one
//! step of a model.
//!
//! ```text
//! cargo test -p tutti-rt-slot --release --test slot_loom   # with the loom cfg flag set
//! ```

#![cfg(loom)]

use loom::thread;
use tutti_rt_slot::{Returned, slot};

/// **A send racing the receiver's drop never strands its value.** The send is
/// refused and gives the value back, or the value comes back as dropped. The model
/// fails if the send stores `SENT` over a closed slot.
#[test]
fn a_send_racing_the_drop_gets_its_value_back() {
    loom::model(|| {
        let (mut sender, receiver) = slot::<u32>();
        let dropping = thread::spawn(move || drop(receiver));
        let sent = sender.send(1);
        dropping.join().unwrap();

        assert!(sender.is_receiver_dropped());
        assert!(!sender.is_pending());
        let back = sender.take_back();
        match sent {
            Ok(()) => assert_eq!(back, Some(Returned::Dropped(1))),
            Err(value) => assert_eq!((value, back), (1, None)),
        }
        assert_eq!(sender.take_back(), None);
    });
}

/// **A recall racing the receiver's drop gets the value once**: at once from the
/// recall, or as dropped.
#[test]
fn a_recall_racing_the_drop_gets_the_value_once() {
    loom::model(|| {
        let (mut sender, receiver) = slot::<u32>();
        sender.send(1).unwrap();
        let dropping = thread::spawn(move || drop(receiver));
        let withdrawn = sender.recall(());
        dropping.join().unwrap();

        assert!(sender.is_receiver_dropped());
        match withdrawn {
            Some(value) => assert_eq!((value, sender.take_back()), (1, None)),
            None => assert_eq!(sender.take_back(), Some(Returned::Dropped(1))),
        }
        assert_eq!(sender.take_back(), None);
    });
}

/// **A recall racing a receive gives the value to exactly one**: the recall
/// withdraws it, or the receiver takes it and gives it back as recalled.
#[test]
fn a_recall_racing_a_receive_gets_the_value_once() {
    loom::model(|| {
        let (mut sender, mut receiver) = slot::<u32>();
        sender.send(1).unwrap();
        let audio = thread::spawn(move || {
            receiver.receive(|_| {}, |_, _| {});
            receiver
        });
        let withdrawn = sender.recall(());
        let mut receiver = audio.join().unwrap();

        // Answers a recall the first block did not see.
        assert!(receiver.receive(|_| {}, |_, _| {}).is_none());
        assert!(
            !sender.is_pending(),
            "a value taken by either end is not on its way"
        );
        match withdrawn {
            Some(value) => assert_eq!((value, sender.take_back()), (1, None)),
            None => assert_eq!(sender.take_back(), Some(Returned::Recalled(1))),
        }
        assert_eq!(sender.take_back(), None);
    });
}
