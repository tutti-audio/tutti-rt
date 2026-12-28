//! The slot's behaviour on one thread, where the order of the two ends is the
//! test's: sends, recalls, replacements, every refusal, and the receiver going
//! away.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tutti_rt_slot::{Returned, slot, slot_with_reason};

/// Counts its drops, to show a value is destroyed once and only where it should be.
struct Counted(Arc<AtomicUsize>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why {
    Rate,
    Restart,
}

/// A value sent reaches the receiver at its receive, and a recall brings it back
/// through `take_back` after the next one, with `on_recall` run on it once.
#[test]
fn a_sent_value_comes_back_after_a_recall() {
    let (mut sender, mut receiver) = slot::<u32>();
    assert!(!sender.is_pending());
    sender.send(1).unwrap();
    assert!(sender.is_pending());
    assert_eq!(receiver.receive(|_| {}, |_, _| {}), Some(&mut 1));
    assert!(!sender.is_pending());
    assert_eq!(sender.recall(()), None, "the receiver has it");
    let mut runs = 0;
    assert_eq!(
        receiver.receive(
            |value| {
                runs += 1;
                *value += 10;
            },
            |_, _| panic!("nothing replaced")
        ),
        None
    );
    assert_eq!(runs, 1);
    assert_eq!(sender.take_back(), Some(Returned::Recalled(11)));
    assert_eq!(sender.take_back(), None);
    assert_eq!(receiver.get_mut(), None);
}

/// Between receives the value stays: `get_mut` reaches it, and `receive` with
/// nothing sent and no recall runs neither closure.
#[test]
fn the_receiver_keeps_its_value_between_sends() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    *receiver.get_mut().unwrap() = 2;
    let value = receiver.receive(|_| panic!("no recall"), |_, _| panic!("no send"));
    assert_eq!(value, Some(&mut 2));
    assert_eq!(sender.take_back(), None);
}

/// A recall before the receiver received withdraws the send at once, and the
/// receiver then finds nothing and clears the recall.
#[test]
fn a_recall_withdraws_a_send_not_yet_received() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    assert_eq!(sender.recall(()), Some(1));
    assert!(!sender.is_pending());
    assert_eq!(receiver.receive(|_| {}, |_, _| {}), None);
    assert_eq!(
        sender.take_back(),
        None,
        "the value came back through the recall"
    );
    assert!(sender.send(2).is_ok(), "the receiver cleared the recall");
    assert_eq!(receiver.receive(|_| {}, |_, _| {}), Some(&mut 2));
}

/// A recall that withdraws a replacement still asks for the old value, which
/// comes back at the next receive.
#[test]
fn a_recall_that_withdraws_a_replacement_still_asks_for_the_old_value() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    sender.send(2).unwrap();
    assert_eq!(sender.recall(()), Some(2), "the replacement is withdrawn");
    assert_eq!(receiver.receive(|_| {}, |_, _| panic!("withdrawn")), None);
    assert_eq!(sender.take_back(), Some(Returned::Recalled(1)));
    assert_eq!(sender.take_back(), None);
}

/// A send while the receiver has a value replaces it: `keep` runs with the old
/// and the new value, the receiver has the new one, and the old comes back as
/// `Replaced`.
#[test]
fn a_replacement_runs_keep_and_returns_the_old_value() {
    let (mut sender, mut receiver) = slot::<Vec<u32>>();
    sender.send(vec![1, 2]).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    sender.send(vec![9]).unwrap();
    let mut kept = None;
    let value = receiver.receive(
        |_| panic!("no recall"),
        |old, new| {
            kept = Some((old.clone(), new.clone()));
            new.push(old.len() as u32);
        },
    );
    assert_eq!(value, Some(&mut vec![9, 2]));
    assert_eq!(kept, Some((vec![1, 2], vec![9])));
    assert_eq!(sender.take_back(), Some(Returned::Replaced(vec![1, 2])));
    assert_eq!(receiver.get_mut(), Some(&mut vec![9, 2]));
}

/// A send into an empty receiver does not run `keep`.
#[test]
fn keep_does_not_run_when_the_receiver_has_nothing() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    assert_eq!(
        receiver.receive(|_| panic!("no recall"), |_, _| panic!("nothing to keep")),
        Some(&mut 1)
    );
}

/// The most returns one send can cause: a replacement and then a recall give back
/// the old value and the new one, in that order, with room for both.
#[test]
fn a_replacement_then_a_recall_returns_both_in_order() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    sender.send(2).unwrap();
    assert_eq!(receiver.receive(|_| {}, |_, _| {}), Some(&mut 2));
    assert_eq!(sender.recall(()), None);
    assert_eq!(receiver.receive(|_| {}, |_, _| {}), None);
    assert_eq!(sender.take_back(), Some(Returned::Replaced(1)));
    assert_eq!(sender.take_back(), Some(Returned::Recalled(2)));
    assert_eq!(sender.take_back(), None);
}

/// A recall raised with a replacement on its way, both seen by one receive: the
/// old value comes back replaced, the new one recalled, both with room.
#[test]
fn a_recall_raised_beside_a_received_replacement_returns_both() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    sender.send(2).unwrap();
    // The receiver pops the replacement before the recall's own pop could.
    let value = receiver.receive(|_| {}, |_, _| {});
    assert_eq!(value, Some(&mut 2));
    sender.recall(());
    assert_eq!(receiver.receive(|_| {}, |_, _| {}), None);
    assert_eq!(sender.take_back().map(Returned::into_inner), Some(1));
    assert_eq!(sender.take_back().map(Returned::into_inner), Some(2));
}

/// **A send is refused with its value while an earlier send is not received.**
#[test]
fn a_send_is_refused_while_an_earlier_send_is_not_received() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    assert_eq!(sender.send(2), Err(2));
    assert_eq!(
        receiver.receive(|_| {}, |_, _| {}),
        Some(&mut 1),
        "the first one"
    );
}

/// **A send is refused while a returned value is not taken back.**
#[test]
fn a_send_is_refused_while_a_returned_value_is_not_taken_back() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    sender.send(2).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    assert!(!sender.is_pending());
    assert_eq!(sender.send(3), Err(3), "the replaced value waits");
    assert_eq!(sender.take_back(), Some(Returned::Replaced(1)));
    assert!(sender.send(3).is_ok());
}

/// **A send is refused while a recall is pending**, whether the receiver still
/// has the value the recall asks for or the recall withdrew a send; the receiver's
/// next receive answers it.
#[test]
fn a_send_is_refused_while_a_recall_is_pending() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    assert_eq!(sender.recall(()), None);
    assert_eq!(sender.send(2), Err(2), "the receiver still has the value");
    receiver.receive(|_| {}, |_, _| {});
    assert_eq!(sender.send(2), Err(2), "the answer is not taken back yet");
    assert_eq!(sender.take_back(), Some(Returned::Recalled(1)));
    assert!(sender.send(2).is_ok());

    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    assert_eq!(sender.recall(()), Some(1));
    assert_eq!(
        sender.send(2),
        Err(2),
        "a recall with nothing to answer waits too"
    );
    receiver.receive(|_| {}, |_, _| {});
    assert!(sender.send(2).is_ok());
}

/// **A send is refused once the receiver is dropped**, and the value in flight
/// is not lost.
#[test]
fn a_send_is_refused_once_the_receiver_is_dropped() {
    let (mut sender, receiver) = slot::<u32>();
    assert!(!sender.is_receiver_dropped());
    drop(receiver);
    assert!(sender.is_receiver_dropped());
    assert_eq!(sender.send(1), Err(1));
    assert!(!sender.is_pending());
    assert_eq!(sender.take_back(), None, "it had nothing");
}

/// A value the receiver has when it is dropped comes back as `Dropped`, as it
/// was, and is destroyed only when the sender drops it.
#[test]
fn a_dropped_receiver_returns_what_it_has() {
    let drops = Arc::new(AtomicUsize::new(0));
    let (mut sender, mut receiver) = slot::<Counted>();
    sender.send(Counted(Arc::clone(&drops))).ok().unwrap();
    receiver.receive(|_| panic!("no recall"), |_, _| {});
    drop(receiver);
    assert_eq!(
        drops.load(Ordering::Relaxed),
        0,
        "not destroyed by the drop"
    );
    let Some(Returned::Dropped(value)) = sender.take_back() else {
        panic!("comes back dropped")
    };
    drop(value);
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

/// A send still on its way when the receiver is dropped is withdrawn and comes
/// back too, after the value the receiver had.
#[test]
fn a_dropped_receiver_returns_a_send_on_its_way() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    sender.send(2).unwrap();
    drop(receiver);
    assert!(!sender.is_pending());
    assert_eq!(sender.take_back(), Some(Returned::Dropped(1)));
    assert_eq!(sender.take_back(), Some(Returned::Dropped(2)));
    assert_eq!(sender.take_back(), None);
}

/// A replacement, then a drop: the old value comes back replaced and the new one
/// dropped, with room for both.
#[test]
fn a_replacement_then_a_drop_returns_both() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    sender.send(2).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    drop(receiver);
    assert_eq!(sender.take_back(), Some(Returned::Replaced(1)));
    assert_eq!(sender.take_back(), Some(Returned::Dropped(2)));
}

/// A value taken out of the receiver does not go back: the caller destroys it.
#[test]
fn a_value_taken_out_of_the_receiver_does_not_go_back() {
    let drops = Arc::new(AtomicUsize::new(0));
    let (mut sender, mut receiver) = slot::<Counted>();
    sender.send(Counted(Arc::clone(&drops))).ok().unwrap();
    receiver.receive(|_| {}, |_, _| {});
    let value = receiver.take().expect("the receiver has it");
    assert!(receiver.get_mut().is_none());
    drop(receiver);
    assert_eq!(
        sender.take_back().map(Returned::into_inner).map(|_| ()),
        None
    );
    assert_eq!(drops.load(Ordering::Relaxed), 0);
    drop(value);
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

/// A recall left pending when the value is taken out is cleared at the next
/// receive, and a send is then accepted.
#[test]
fn a_recall_for_a_taken_value_is_cleared_at_the_next_receive() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    sender.recall(());
    assert_eq!(receiver.take(), Some(1));
    assert_eq!(sender.send(2), Err(2));
    assert_eq!(
        receiver.receive(|_| panic!("nothing to recall"), |_, _| {}),
        None
    );
    assert!(sender.send(2).is_ok());
}

/// A value sent and never received is destroyed exactly once: the receiver's drop
/// returns it, and it is destroyed with the last end.
#[test]
fn a_value_in_flight_is_destroyed_once_with_the_last_end() {
    let drops = Arc::new(AtomicUsize::new(0));
    let (mut sender, receiver) = slot::<Counted>();
    sender.send(Counted(Arc::clone(&drops))).ok().unwrap();
    drop(sender);
    assert_eq!(
        drops.load(Ordering::Relaxed),
        0,
        "the receiver can still receive it"
    );
    drop(receiver);
    assert_eq!(drops.load(Ordering::Relaxed), 1);
}

/// **A recall's reason is read while the receiver has nothing, from the recall
/// until the next send.** None before any recall; the reason of a recall of a
/// value (once it is back) and of one that withdraws a send; a send clears it; a
/// later recall replaces it.
#[test]
fn the_reason_is_the_last_recalls_until_the_next_send() {
    let (mut sender, mut receiver) = slot_with_reason::<u32, Why>();
    assert_eq!(receiver.recall_reason(), None, "no recall yet");

    sender.send(1).unwrap();
    assert_eq!(receiver.recall_reason(), None, "a send says nothing");
    assert_eq!(sender.recall(Why::Restart), Some(1), "withdrawn");
    assert_eq!(receiver.recall_reason(), Some(Why::Restart));
    receiver.receive(|_| {}, |_, _| {});

    sender.send(2).unwrap();
    assert_eq!(receiver.recall_reason(), None, "the send cleared it");
    receiver.receive(|_| {}, |_, _| {});
    assert_eq!(sender.recall(Why::Rate), None);
    assert_eq!(
        receiver.recall_reason(),
        None,
        "the receiver still has the value"
    );
    assert_eq!(receiver.receive(|_| {}, |_, _| {}), None);
    assert_eq!(receiver.recall_reason(), Some(Why::Rate));
    assert_eq!(sender.take_back(), Some(Returned::Recalled(2)));
    assert_eq!(
        receiver.recall_reason(),
        Some(Why::Rate),
        "until the next send"
    );
    sender.recall(Why::Restart);
    assert_eq!(
        receiver.recall_reason(),
        Some(Why::Restart),
        "the latest recall's"
    );
}

/// Runs `receive` with closures of which one panics, and takes the panic.
fn receive_panicking(
    receiver: &mut tutti_rt_slot::SlotReceiver<Counted>,
    on_recall: impl FnOnce(&mut Counted),
    keep: impl FnOnce(&mut Counted, &mut Counted),
) {
    let call = AssertUnwindSafe(|| {
        receiver.receive(on_recall, keep);
    });
    assert!(catch_unwind(call).is_err(), "the panic goes on");
}

/// A `keep` that panics leaves the new value in place and sends the old one back, so the slot
/// takes the next send, and neither value is destroyed on the receiving side.
#[test]
fn a_panic_in_keep_leaves_the_new_value_and_returns_the_old_one() {
    let (old, new) = (Arc::default(), Arc::default());
    let (mut sender, mut receiver) = slot::<Counted>();
    sender.send(Counted(Arc::clone(&old))).ok().unwrap();
    receiver.receive(|_| {}, |_, _| {});
    sender.send(Counted(Arc::clone(&new))).ok().unwrap();

    receive_panicking(&mut receiver, |_| {}, |_, _| panic!("keep"));

    assert!(!sender.is_pending());
    assert!(Arc::ptr_eq(&receiver.get_mut().unwrap().0, &new));
    let Some(Returned::Replaced(back)) = sender.take_back() else {
        panic!("the old value comes back");
    };
    assert!(Arc::ptr_eq(&back.0, &old));
    assert_eq!(old.load(Ordering::Relaxed) + new.load(Ordering::Relaxed), 0);
    assert!(sender.send(Counted(Arc::default())).is_ok());
}

/// An `on_recall` that panics still sends the value back and clears the recall.
#[test]
fn a_panic_in_on_recall_still_returns_the_value() {
    let drops = Arc::default();
    let (mut sender, mut receiver) = slot::<Counted>();
    sender.send(Counted(Arc::clone(&drops))).ok().unwrap();
    receiver.receive(|_| {}, |_, _| {});
    assert!(sender.recall(()).is_none());

    receive_panicking(&mut receiver, |_| panic!("on_recall"), |_, _| {});

    assert!(receiver.get_mut().is_none());
    let Some(Returned::Recalled(back)) = sender.take_back() else {
        panic!("the value comes back");
    };
    assert_eq!(drops.load(Ordering::Relaxed), 0);
    drop(back);
    assert!(sender.send(Counted(Arc::default())).is_ok());
}

/// **A send is admitted while the receiver takes the last one**, and that value is the next.
/// `keep` runs in the middle of the take, so it can do what a control thread does there.
#[test]
fn a_send_during_a_take_is_admitted_and_arrives_next() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    sender.send(2).unwrap();
    let taken = receiver.receive(
        |_| panic!("no recall"),
        |_, _| {
            assert!(sender.is_pending(), "the take is under way");
            assert_eq!(
                sender.replace_pending(3),
                Err(3),
                "2 is taken, so nothing waits"
            );
            assert_eq!(sender.send(3), Ok(()));
            assert_eq!(sender.send(4), Err(4), "3 waits");
        },
    );
    assert_eq!(taken, Some(&mut 2));
    assert!(sender.is_pending(), "3 waits");
    assert_eq!(receiver.receive(|_| {}, |_, _| {}), Some(&mut 3));
    assert_eq!(sender.take_back(), Some(Returned::Replaced(1)));
    assert_eq!(sender.take_back(), Some(Returned::Replaced(2)));
    assert_eq!(sender.take_back(), None);
}

/// **The most returns that can wait at once is four**, and all four find room: two sends, each
/// admitted during a take, with nothing taken back, then a recall.
#[test]
fn four_returns_can_wait_and_a_fifth_cannot() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    sender.send(2).unwrap();
    receiver.receive(|_| {}, |_, _| assert_eq!(sender.send(3), Ok(())));
    // `Replaced(1)` waits. During the take of 3 it does not stop another send.
    receiver.receive(|_| {}, |_, _| assert_eq!(sender.send(4), Ok(())));
    // `Replaced(1)` and `Replaced(2)` wait: during the take of 4, no further send.
    receiver.receive(|_| {}, |_, _| assert_eq!(sender.send(5), Err(5)));
    assert_eq!(sender.recall(()), None);
    receiver.receive(|_| {}, |_, _| {});
    for expected in [
        Returned::Replaced(1),
        Returned::Replaced(2),
        Returned::Replaced(3),
        Returned::Recalled(4),
    ] {
        assert_eq!(sender.take_back(), Some(expected));
    }
    assert_eq!(sender.take_back(), None);
}

/// **One return waiting stops a send once no take is under way.**
#[test]
fn a_return_waiting_after_the_take_stops_a_send() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    sender.send(2).unwrap();
    receiver.receive(|_| {}, |_, _| {});
    assert!(!sender.is_pending());
    assert_eq!(sender.send(3), Err(3));
}

/// **A replace takes out the value that waits**, which no closure saw and which does not come
/// back; the receiver gets the new one.
#[test]
fn a_replace_swaps_the_value_that_waits() {
    let (mut sender, mut receiver) = slot::<u32>();
    assert_eq!(sender.replace_pending(1), Err(1), "nothing waits");
    sender.send(1).unwrap();
    assert_eq!(sender.replace_pending(2), Ok(1));
    assert_eq!(
        sender.send(9),
        Err(9),
        "2 waits, in another cell than 1 did"
    );
    assert_eq!(sender.replace_pending(3), Ok(2));
    assert!(sender.is_pending());
    let taken = receiver.receive(|_| panic!("no recall"), |_, _| panic!("nothing to keep"));
    assert_eq!(taken, Some(&mut 3));
    assert_eq!(sender.replace_pending(4), Err(4), "3 was taken");
    assert_eq!(sender.take_back(), None);
}

/// **A recall after a replace withdraws the newer value**, and then nothing waits to replace.
#[test]
fn a_replace_after_a_recall_is_refused() {
    let (mut sender, mut receiver) = slot::<u32>();
    sender.send(1).unwrap();
    assert_eq!(sender.replace_pending(2), Ok(1));
    assert_eq!(sender.recall(()), Some(2));
    assert_eq!(sender.replace_pending(3), Err(3));
    assert_eq!(receiver.receive(|_| {}, |_, _| {}), None);
}

/// **A replace after the receiver is dropped is refused**, and the value that waited comes back.
#[test]
fn a_replace_after_the_drop_is_refused() {
    let (mut sender, receiver) = slot::<u32>();
    sender.send(1).unwrap();
    drop(receiver);
    assert_eq!(sender.replace_pending(2), Err(2));
    assert_eq!(sender.take_back(), Some(Returned::Dropped(1)));
}

/// **A `keep` that panics after the sender sent and replaced during its take** leaves every
/// value in one place: the take ends, and the newest value arrives next.
#[test]
fn a_replace_during_a_panicking_keep_gives_each_value_back_once() {
    let (mut sender, mut receiver) = slot::<Counted>();
    let drops: [Arc<AtomicUsize>; 4] = Default::default();
    let value = |index: usize| Counted(Arc::clone(&drops[index]));
    sender.send(value(0)).ok().unwrap();
    receiver.receive(|_| {}, |_, _| {});
    sender.send(value(1)).ok().unwrap();

    receive_panicking(
        &mut receiver,
        |_| {},
        |_, _| {
            sender
                .send(value(2))
                .ok()
                .expect("admitted during the take");
            let third = sender.replace_pending(value(3)).ok().expect("2 waits");
            assert!(Arc::ptr_eq(&third.0, &drops[2]));
            panic!("keep");
        },
    );

    let Some(Returned::Replaced(first)) = sender.take_back() else {
        panic!("the old value comes back");
    };
    assert!(Arc::ptr_eq(&first.0, &drops[0]));
    let next = receiver.receive(|_| {}, |_, _| {}).expect("the newest");
    assert!(Arc::ptr_eq(&next.0, &drops[3]));
    let Some(Returned::Replaced(second)) = sender.take_back() else {
        panic!("the second comes back");
    };
    assert!(Arc::ptr_eq(&second.0, &drops[1]));
    assert!(sender.take_back().is_none());
}

/// The receiver is control-side state: a debug build panics when it drops inside
/// an audio block.
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "SlotReceiver<u32> dropped on the audio thread")]
fn the_receiver_dropped_in_a_block_panics() {
    let (_sender, receiver) = slot::<u32>();
    let _inside = tutti_rt_scope::RealtimeScope::enter();
    drop(receiver);
}
