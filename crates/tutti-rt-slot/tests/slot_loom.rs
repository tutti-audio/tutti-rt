//! `loom` models of the slot: the shipped code, whose atomics are loom's under the
//! flag (see `src/sync.rs`). The cells a value is sent in are models of `ArrayQueue` there, which
//! fail a model if a push and a pop of one cell meet; the queue of returns is the real one, and
//! each of its calls is one step of a model.
//!
//! ```text
//! cargo test -p tutti-rt-slot --release --test slot_loom   # with the loom cfg flag set
//! ```

#![cfg(loom)]

use loom::thread;
use tutti_rt_slot::{Returned, SlotSender, slot};

/// **A send racing the receiver's drop never strands its value.** The send is
/// refused and gives the value back, or the value comes back as dropped. The model
/// fails if the send names a value in a slot whose receiver is being dropped.
#[test]
fn a_send_racing_the_drop_gets_its_value_back() {
    loom::model(|| {
        let (mut sender, receiver) = slot::<u32>();
        let dropping = thread::spawn(move || drop(receiver));
        let_other_thread_go_first();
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
        let_other_thread_go_first();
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
        let_other_thread_go_first();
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

/// Lets the thread just spawned go first in some schedules. Without it loom misses them where
/// the receiver reads the state before it changes it: that read hides this thread's from loom's
/// search, and the model runs one schedule only.
fn let_other_thread_go_first() {
    thread::yield_now();
}

/// Every value taken back, as numbers.
fn take_all(sender: &mut SlotSender<u32>) -> Vec<u32> {
    std::iter::from_fn(|| sender.take_back())
        .map(Returned::into_inner)
        .collect()
}

/// **A replace racing a receive never leaves a block without a value, and gives each value to
/// exactly one end.**
#[test]
fn a_replace_racing_a_receive_loses_nothing_and_opens_no_gap() {
    loom::model(|| {
        let (mut sender, mut receiver) = slot::<u32>();
        sender.send(1).unwrap();
        let audio = thread::spawn(move || {
            let first = receiver.receive(|_| {}, |_, _| {}).copied();
            (receiver, first)
        });
        let_other_thread_go_first();
        let replaced = sender.replace_pending(2);
        let (mut receiver, first) = audio.join().unwrap();
        let expected = match replaced {
            Ok(old) => {
                assert_eq!((old, first), (1, Some(2)));
                2
            }
            Err(value) => {
                assert_eq!((value, first), (2, Some(1)));
                1
            }
        };
        assert_eq!(receiver.receive(|_| {}, |_, _| {}).copied(), Some(expected));
        assert_eq!(take_all(&mut sender), []);
    });
}

/// **A block that starts after a send finds that value or a later one**, however often it is
/// replaced meanwhile.
#[test]
fn a_receive_after_a_send_always_has_a_value_while_replaces_run() {
    loom::model(|| {
        let (mut sender, mut receiver) = slot::<u32>();
        sender.send(1).unwrap();
        let audio = thread::spawn(move || receiver.receive(|_| {}, |_, _| {}).copied());
        let_other_thread_go_first();
        let _ = sender.replace_pending(2);
        let _ = sender.replace_pending(3);
        assert!(audio.join().unwrap().is_some());
    });
}

/// **A replace and then a recall, racing a receive, give each value back exactly once.** The
/// two are the sender's and run one after the other; the receive runs against both.
#[test]
fn a_recall_after_a_replace_racing_a_receive_gets_each_value_once() {
    loom::model(|| {
        let (mut sender, mut receiver) = slot::<u32>();
        sender.send(1).unwrap();
        let audio = thread::spawn(move || {
            receiver.receive(|_| {}, |_, _| {});
            receiver
        });
        let_other_thread_go_first();
        let replaced = sender.replace_pending(2);
        let withdrawn = sender.recall(());
        let mut receiver = audio.join().unwrap();
        // Answers a recall the first block did not see.
        assert!(receiver.receive(|_| {}, |_, _| {}).is_none());
        assert!(!sender.is_pending());

        let mut values = take_all(&mut sender);
        values.push(replaced.unwrap_or_else(|value| value));
        values.extend(withdrawn);
        values.sort_unstable();
        assert_eq!(values, [1, 2]);
    });
}

/// **A send racing a take is admitted only if the take has begun, and then arrives next.**
#[test]
fn a_send_racing_a_take_is_the_next_value() {
    loom::model(|| {
        let (mut sender, mut receiver) = slot::<u32>();
        sender.send(1).unwrap();
        receiver.receive(|_| {}, |_, _| {});
        sender.send(2).unwrap();
        let audio = thread::spawn(move || {
            receiver.receive(|_| {}, |_, _| {});
            receiver
        });
        let_other_thread_go_first();
        let sent = sender.send(3);
        let mut receiver = audio.join().unwrap();
        let expected = if sent.is_ok() { 3 } else { 2 };
        assert_eq!(receiver.receive(|_| {}, |_, _| {}).copied(), Some(expected));
        let mut values = take_all(&mut sender);
        values.extend(sent.err());
        values.push(expected);
        values.sort_unstable();
        assert_eq!(values, [1, 2, 3]);
    });
}

/// **A replace or a recall that meets the end of a take still gets the value that waits.** Once
/// a send is admitted during the only block, its value waits until the next one.
#[test]
fn a_replace_and_a_recall_meeting_the_end_of_a_take_get_the_waiting_value() {
    for recall in [false, true] {
        loom::model(move || {
            let (mut sender, mut receiver) = slot::<u32>();
            sender.send(1).unwrap();
            let audio = thread::spawn(move || {
                receiver.receive(|_| {}, |_, _| {});
                receiver
            });
            let_other_thread_go_first();
            if sender.send(2).is_ok() {
                if recall {
                    assert_eq!(sender.recall(()), Some(2));
                } else {
                    assert_eq!(sender.replace_pending(3), Ok(2));
                }
            }
            audio.join().unwrap();
        });
    }
}

/// **A replace racing a receive whose `keep` panics gives each value back exactly once.** The
/// panic unwinds without a message.
#[test]
fn a_replace_racing_a_panicking_keep_gets_each_value_once() {
    loom::model(|| {
        let (mut sender, mut receiver) = slot::<u32>();
        sender.send(1).unwrap();
        receiver.receive(|_| {}, |_, _| {});
        sender.send(2).unwrap();
        let audio = thread::spawn(move || {
            let block = std::panic::AssertUnwindSafe(|| {
                receiver.receive(|_| {}, |_, _| std::panic::resume_unwind(Box::new(())));
            });
            assert!(std::panic::catch_unwind(block).is_err());
            receiver
        });
        let_other_thread_go_first();
        let replaced = sender.replace_pending(3);
        let mut receiver = audio.join().unwrap();

        let mut values = vec![*receiver.get_mut().unwrap()];
        values.push(replaced.unwrap_or_else(|value| value));
        values.extend(take_all(&mut sender));
        values.sort_unstable();
        assert_eq!(values, [1, 2, 3]);
    });
}

/// **The receiver's drop racing a replace gets every value back.**
#[test]
fn a_drop_racing_a_replace_gets_every_value_back() {
    loom::model(|| {
        let (mut sender, receiver) = slot::<u32>();
        sender.send(1).unwrap();
        let dropping = thread::spawn(move || drop(receiver));
        let_other_thread_go_first();
        let replaced = sender.replace_pending(2);
        dropping.join().unwrap();
        let mut values = take_all(&mut sender);
        values.push(replaced.unwrap_or_else(|value| value));
        values.sort_unstable();
        assert_eq!(values, [1, 2]);
    });
}

/// **A block and the receiver's drop racing a send that meets the take get every value back.**
#[test]
fn a_drop_racing_a_send_during_a_take_gets_every_value_back() {
    loom::model(|| {
        let (mut sender, mut receiver) = slot::<u32>();
        sender.send(1).unwrap();
        receiver.receive(|_| {}, |_, _| {});
        sender.send(2).unwrap();
        let audio = thread::spawn(move || {
            receiver.receive(|_| {}, |_, _| {});
            drop(receiver);
        });
        let_other_thread_go_first();
        let sent = sender.send(3);
        audio.join().unwrap();
        assert!(sender.is_receiver_dropped());
        assert!(!sender.is_pending());
        let mut values = take_all(&mut sender);
        values.extend(sent.err());
        values.sort_unstable();
        assert_eq!(values, [1, 2, 3]);
    });
}

/// **No push meets a pop of the same cell.** A send and a replacement made while the receiver
/// takes a value go to other cells than the one it pops.
#[test]
fn no_push_meets_a_pop_while_a_value_is_taken() {
    loom::model(|| {
        let (mut sender, mut receiver) = slot::<u32>();
        sender.send(1).unwrap();
        let audio = thread::spawn(move || {
            receiver.receive(|_| {}, |_, _| {});
            receiver
        });
        let_other_thread_go_first();
        if sender.send(2).is_ok() {
            let _ = sender.replace_pending(3);
        }
        audio.join().unwrap();
    });
}
