//! The sender and the receiver on two threads, for many rounds of random
//! operations from a fixed seed. The loom models (`slot_loom.rs`) put a
//! model in the place of the `ArrayQueue` of each cell; these runs check the
//! shipped code on real threads: no push back ever finds `to_sender` full (it would panic),
//! and every value created is destroyed exactly once, by the end of the run.

// Loom's atomics and cells work only inside a model.
#![cfg(not(loom))]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use tutti_rt_slot::{Returned, SlotReceiver, SlotSender, slot, slot_with_reason};

/// Operations per run.
const ROUNDS: usize = 150_000;

/// What the run knows of each value: how many times it was destroyed.
struct Ledger {
    destroyed: Vec<AtomicU32>,
    created: AtomicUsize,
}

/// One value, destroyed once; the ledger shows any other count.
struct Tracked {
    id: usize,
    ledger: Arc<Ledger>,
}

impl Tracked {
    fn new(ledger: &Arc<Ledger>) -> Self {
        let id = ledger.created.fetch_add(1, Ordering::Relaxed);
        Self {
            id,
            ledger: Arc::clone(ledger),
        }
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        self.ledger.destroyed[self.id].fetch_add(1, Ordering::Relaxed);
    }
}

/// xorshift64: a fixed seed gives the same choices on every run.
struct Prng(u64);

impl Prng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[derive(Clone, Copy)]
enum Why {
    Any,
}

fn run(seed: u64) {
    let ledger = Arc::new(Ledger {
        destroyed: (0..=ROUNDS).map(|_| AtomicU32::new(0)).collect(),
        created: AtomicUsize::new(0),
    });
    let (mut sender, mut receiver) = slot_with_reason::<Tracked, Why>();
    let done = AtomicBool::new(false);

    let receiver = std::thread::scope(|scope| {
        let audio = scope.spawn(|| {
            let mut rng = Prng(seed ^ 0x9e37_79b9_7f4a_7c15);
            let mut blocks = 0_u64;
            while !done.load(Ordering::Acquire) {
                match rng.below(8) {
                    0 => {
                        // The audio thread gives up the value; the test destroys it
                        // here, which stands for the control side.
                        drop(receiver.take());
                    }
                    1 => {
                        let _ = receiver.get_mut();
                        let _ = receiver.recall_reason();
                    }
                    _ => {
                        if let Some(value) = receiver.receive(|_| {}, |_, _| {}) {
                            assert_eq!(value.ledger.destroyed[value.id].load(Ordering::Relaxed), 0);
                        }
                    }
                }
                blocks += 1;
                if blocks.is_multiple_of(64) {
                    std::thread::yield_now();
                }
            }
            receiver
        });

        let mut rng = Prng(seed);
        for _ in 0..ROUNDS {
            match rng.below(8) {
                6..=7 => {
                    if ledger.created.load(Ordering::Relaxed) < ROUNDS {
                        let value = Tracked::new(&ledger);
                        // The value taken out, or the refused one; either is dropped here.
                        drop(sender.replace_pending(value));
                    }
                }
                0..=2 => {
                    if ledger.created.load(Ordering::Relaxed) < ROUNDS {
                        let value = Tracked::new(&ledger);
                        // A refused send gives the value back, which is dropped here.
                        drop(sender.send(value).err());
                    }
                }
                3 => {
                    drop(sender.recall(Why::Any));
                }
                _ => {
                    drop(sender.take_back());
                }
            }
        }
        done.store(true, Ordering::Release);
        audio.join().expect("the audio thread did not panic")
    });

    // Both ends are control-side again: dropping the receiver sends back what it has.
    drop::<SlotReceiver<Tracked, Why>>(receiver);
    assert!(sender.is_receiver_dropped());
    while let Some(returned) = sender.take_back() {
        assert!(matches!(
            returned,
            Returned::Recalled(_) | Returned::Replaced(_) | Returned::Dropped(_)
        ));
    }
    drop::<SlotSender<Tracked, Why>>(sender);

    let created = ledger.created.load(Ordering::Relaxed);
    assert!(created > 0, "the run created values");
    for (id, destroyed) in ledger.destroyed.iter().enumerate().take(created) {
        assert_eq!(
            destroyed.load(Ordering::Relaxed),
            1,
            "value {id} of {created} is destroyed exactly once"
        );
    }
}

/// **No value is duplicated or lost, and no return finds the queue full**, over
/// several seeds of random sends, replacements, recalls, take-backs, receives and takes.
#[test]
fn random_operations_on_two_threads_never_duplicate_or_lose_a_value() {
    for seed in [1, 2, 3, 0xdead_beef, 0x1234_5678_9abc_def0] {
        run(seed);
    }
}

/// **A recall and a receive race for one sent value, and exactly one gets it.**
/// Either the recall withdraws it (the receiver finds nothing) or the receiver
/// takes it (the recall returns `None` and the value comes back recalled). Each
/// round is released by a barrier so the recall and the receive overlap, and a
/// second receive answers a recall the first did not see; the count of values is
/// exact.
#[test]
fn a_recall_and_a_receive_race_for_the_sent_value() {
    const RACES: u64 = 20_000;
    let (mut sender, mut receiver) = slot::<u64>();
    let barrier = std::sync::Barrier::new(2);
    let (mut withdrawn, mut received) = (0_u64, 0_u64);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..RACES {
                barrier.wait();
                receiver.receive(|_| {}, |_, _| {}); // races the recall
                barrier.wait();
                receiver.receive(|_| {}, |_, _| {}); // answers what is left
                barrier.wait();
            }
        });
        for value in 0..RACES {
            sender
                .send(value)
                .expect("the last round left nothing in flight");
            barrier.wait();
            let withdrew = sender.recall(());
            barrier.wait();
            barrier.wait();
            match withdrew {
                Some(back) => {
                    assert_eq!(back, value);
                    assert!(
                        sender.take_back().is_none(),
                        "the value is not also returned"
                    );
                    withdrawn += 1;
                }
                None => {
                    assert_eq!(sender.take_back(), Some(Returned::Recalled(value)));
                    assert!(sender.take_back().is_none());
                    received += 1;
                }
            }
        }
    });
    assert_eq!(withdrawn + received, RACES);
}

/// **A send racing the receiver's drop never strands its value.** Either the send
/// is refused and gives the value back, or the value comes back as dropped. Each
/// round releases both threads at once and delays the drop by a varying spin, so
/// that the drop lands at different points of the send.
#[test]
fn a_send_racing_the_receivers_drop_never_strands_the_value() {
    const RACES: u32 = 100_000;
    let barrier = std::sync::Barrier::new(2);
    let (receivers, dropping) = std::sync::mpsc::channel::<SlotReceiver<u32>>();
    std::thread::scope(|scope| {
        let barrier = &barrier;
        scope.spawn(move || {
            for (round, receiver) in (0..RACES).zip(dropping) {
                barrier.wait();
                for _ in 0..round % 200 {
                    std::hint::spin_loop();
                }
                drop(receiver);
                barrier.wait();
            }
        });
        // Owned here, so that a failed assertion closes the channel and ends the
        // other thread.
        let receivers = receivers;
        for round in 0..RACES {
            let (mut sender, receiver) = slot::<u32>();
            receivers.send(receiver).expect("the other thread runs");
            barrier.wait();
            let sent = sender.send(round);
            barrier.wait();
            assert!(sender.is_receiver_dropped());
            assert!(!sender.is_pending(), "round {round}");
            let back = sender.take_back();
            match sent {
                Ok(()) => assert_eq!(back, Some(Returned::Dropped(round)), "round {round}"),
                Err(value) => assert_eq!((value, back), (round, None), "round {round}"),
            }
        }
    });
}

/// **A replace racing a receive whose `keep` panics gives each value back exactly once.** Each
/// round releases both threads at once; the receiver's `keep` unwinds without a message.
#[test]
fn a_replace_racing_a_panicking_keep_gives_each_value_back_once() {
    const RACES: u32 = 20_000;
    let barrier = std::sync::Barrier::new(2);
    let (receivers, running) = std::sync::mpsc::channel::<SlotReceiver<u32>>();
    let (done, finished) = std::sync::mpsc::channel::<SlotReceiver<u32>>();
    std::thread::scope(|scope| {
        let barrier = &barrier;
        scope.spawn(move || {
            for (round, mut receiver) in (0..RACES).zip(running) {
                barrier.wait();
                for _ in 0..round % 100 {
                    std::hint::spin_loop();
                }
                let block = std::panic::AssertUnwindSafe(|| {
                    receiver.receive(|_| {}, |_, _| std::panic::resume_unwind(Box::new(())));
                });
                assert!(std::panic::catch_unwind(block).is_err(), "keep ran");
                done.send(receiver).expect("the control thread runs");
            }
        });
        // Owned here, so that a failed assertion closes the channel and ends the other thread.
        let receivers = receivers;
        for _ in 0..RACES {
            let (mut sender, mut receiver) = slot::<u32>();
            sender.send(1).unwrap();
            receiver.receive(|_| {}, |_, _| {});
            sender.send(2).unwrap();
            receivers.send(receiver).expect("the other thread runs");
            barrier.wait();
            let replaced = sender.replace_pending(3);
            let mut receiver = finished.recv().expect("the audio thread runs");

            let mut values = vec![*receiver.get_mut().expect("a value is here")];
            values.push(match replaced {
                Ok(old) => old,
                Err(refused) => refused,
            });
            values.extend(std::iter::from_fn(|| sender.take_back()).map(Returned::into_inner));
            values.sort_unstable();
            assert_eq!(values, [1, 2, 3]);
            assert!(!sender.is_pending() || replaced.is_ok(), "the take ended");
        }
    });
}

/// **Whoever sees the receiver dropped finds everything it gives back.** The control thread
/// spins until it sees the drop and takes back at once.
#[test]
fn a_receiver_seen_dropped_has_given_everything_back() {
    const RACES: u32 = 100_000;
    let (receivers, dropping) = std::sync::mpsc::channel::<SlotReceiver<u32>>();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            for receiver in dropping {
                drop(receiver);
            }
        });
        let receivers = receivers;
        for round in 0..RACES {
            let (mut sender, mut receiver) = slot::<u32>();
            sender.send(1).unwrap();
            receiver.receive(|_| {}, |_, _| {});
            sender.send(2).unwrap();
            receivers.send(receiver).expect("the other thread runs");
            while !sender.is_receiver_dropped() {
                std::hint::spin_loop();
            }
            assert_eq!(
                sender.take_back(),
                Some(Returned::Dropped(1)),
                "round {round}"
            );
            assert_eq!(
                sender.take_back(),
                Some(Returned::Dropped(2)),
                "round {round}"
            );
        }
    });
}

/// **A value is pending until a dropping receiver has given it back.** The control thread sends,
/// the receiver is dropped on another thread, and as soon as the value is no longer pending it is
/// there to take back.
#[test]
fn a_value_is_pending_until_a_dropping_receiver_gave_it_back() {
    const RACES: u32 = 100_000;
    let barrier = std::sync::Barrier::new(2);
    let (receivers, dropping) = std::sync::mpsc::channel::<SlotReceiver<u32>>();
    std::thread::scope(|scope| {
        let barrier = &barrier;
        scope.spawn(move || {
            for receiver in dropping {
                barrier.wait();
                drop(receiver);
            }
        });
        let receivers = receivers;
        for round in 0..RACES {
            let (mut sender, receiver) = slot::<u32>();
            sender.send(round).unwrap();
            receivers.send(receiver).expect("the other thread runs");
            barrier.wait();
            while sender.is_pending() {
                std::hint::spin_loop();
            }
            assert_eq!(
                sender.take_back(),
                Some(Returned::Dropped(round)),
                "round {round}"
            );
        }
    });
}
