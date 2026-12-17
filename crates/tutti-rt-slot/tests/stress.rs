//! The sender and the receiver on two threads, for many rounds of random
//! operations from a fixed seed. The protocol rests on `ArrayQueue` and has no
//! loom model (see the crate's implementation notes); these runs check it on the
//! shipped code instead: no push back ever finds `to_sender` full (it would panic),
//! and every value created is destroyed exactly once, by the end of the run.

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
            match rng.below(6) {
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
/// several seeds of random sends, recalls, take-backs, receives and takes.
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
