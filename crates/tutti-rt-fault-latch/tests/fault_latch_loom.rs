//! A `loom` model of [`FaultLatch`]: the shipped code, whose flag is loom's
//! under `--cfg loom` (see `src/sync.rs`). The ring the items travel through
//! is a single-producer single-consumer ring written here over loom atomics (a
//! `Release` publish of the tail, an `Acquire` read of it); what is under test
//! is the flag-before-ring order.
//!
//! ```text
//! RUSTFLAGS="--cfg loom" cargo test -p tutti-rt-fault-latch --release --test fault_latch_loom
//! ```
//!
//! The producer (a capture callback) pushes 1, 2 and then raises the latch.
//! The consumer (a recorder's pump) runs [`FaultLatch::drain`] over the ring
//! for three passes, stopping at [`Drained::Failed`], and after the producer
//! joins drains what is left. Over every interleaving:
//!
//! - **a failure never hides a frame**: the pass that answers `Failed` happened
//!   after every pushed item was taken, so the items taken before it are all of
//!   them, in order;
//! - **nothing is lost or repeated**: the items taken are `[1, 2]`, in order;
//! - **a raised latch is seen**: after the producer joined, the drain ends in
//!   `Failed`, never `Empty`;
//! - **an unraised latch is never a failure** (the second test);
//! - **the first cause stays** (the third test): two producers raise different
//!   causes; every read that sees the latch raised sees the one that won the
//!   exchange, and it never changes after.

#![cfg(loom)]

use loom::sync::Arc;
use loom::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use loom::thread;
use tutti_rt_fault_latch::{Cause, Drained, FaultLatch};

/// A ring of `N` slots with one writer and one reader: the writer fills a slot
/// and publishes the tail with `Release`; the reader reads the tail with
/// `Acquire` and then the slot.
struct Ring<const N: usize> {
    slots: [AtomicU32; N],
    head: AtomicUsize,
    tail: AtomicUsize,
}

struct Writer<const N: usize>(Arc<Ring<N>>);
struct Reader<const N: usize>(Arc<Ring<N>>);

fn ring<const N: usize>() -> (Writer<N>, Reader<N>) {
    let shared = Arc::new(Ring {
        slots: std::array::from_fn(|_| AtomicU32::new(0)),
        head: AtomicUsize::new(0),
        tail: AtomicUsize::new(0),
    });
    (Writer(Arc::clone(&shared)), Reader(shared))
}

impl<const N: usize> Writer<N> {
    fn push(&mut self, item: u32) -> Result<(), u32> {
        let ring = &self.0;
        let tail = ring.tail.load(Ordering::Relaxed);
        if tail - ring.head.load(Ordering::Acquire) == N {
            return Err(item);
        }
        ring.slots[tail % N].store(item, Ordering::Relaxed);
        ring.tail.store(tail + 1, Ordering::Release);
        Ok(())
    }
}

impl<const N: usize> Reader<N> {
    fn pop(&mut self) -> Option<u32> {
        let ring = &self.0;
        let head = ring.head.load(Ordering::Relaxed);
        if head == ring.tail.load(Ordering::Acquire) {
            return None;
        }
        let item = ring.slots[head % N].load(Ordering::Relaxed);
        ring.head.store(head + 1, Ordering::Release);
        Some(item)
    }
}

/// Executions loom ran, to report.
static RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[test]
fn a_failure_is_never_read_before_the_frames_pushed_ahead_of_it() {
    loom::model(|| {
        RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let latch = Arc::new(FaultLatch::new());
        let (mut writer, mut reader) = ring::<4>();

        let producer = {
            let latch = Arc::clone(&latch);
            thread::spawn(move || {
                writer.push(1).expect("room");
                writer.push(2).expect("room");
                latch.raise(());
            })
        };

        let mut taken = Vec::new();
        for _ in 0..3 {
            match latch.drain(|| reader.pop()) {
                Drained::Item(n) => taken.push(n),
                Drained::Empty => {}
                Drained::Failed(()) => {
                    assert_eq!(taken, [1, 2], "a failure hid a frame");
                    break;
                }
            }
        }

        producer.join().unwrap();
        // The producer is done: whatever is left is drained, and the raise is
        // seen.
        loop {
            match latch.drain(|| reader.pop()) {
                Drained::Item(n) => taken.push(n),
                Drained::Empty => panic!("the latch is raised, so an empty pop is a failure"),
                Drained::Failed(()) => break,
            }
        }
        assert_eq!(taken, [1, 2], "nothing lost, nothing repeated, in order");
    });
    eprintln!(
        "fault_latch model: {} executions",
        RUNS.load(std::sync::atomic::Ordering::Relaxed)
    );
}

/// An empty ring under a latch nobody raised is `Empty`, never `Failed`.
#[test]
fn an_unraised_latch_never_reads_as_failed() {
    loom::model(|| {
        let latch = Arc::new(FaultLatch::new());
        let (mut writer, mut reader) = ring::<2>();
        let producer = thread::spawn(move || {
            writer.push(7).expect("room");
        });
        for _ in 0..2 {
            let verdict = latch.drain(|| reader.pop());
            assert_ne!(
                verdict,
                Drained::Failed(()),
                "an empty pop is not a failure"
            );
        }
        producer.join().unwrap();
    });
}

/// Two producers raise different causes: the latch keeps the first, a reader
/// never sees it change once raised, and after both joined it reads the winner.
#[test]
fn the_first_cause_raised_is_the_one_every_reader_sees() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Code(u32);
    impl Cause for Code {
        fn code(self) -> core::num::NonZeroU32 {
            core::num::NonZeroU32::new(self.0).expect("non-zero")
        }
        fn from_code(code: core::num::NonZeroU32) -> Option<Self> {
            Some(Code(code.get()))
        }
    }
    loom::model(|| {
        let latch = Arc::new(FaultLatch::<Code>::new());
        let raisers: Vec<_> = [1, 2]
            .into_iter()
            .map(|n| {
                let latch = Arc::clone(&latch);
                thread::spawn(move || latch.raise(Code(n)))
            })
            .collect();
        let seen = latch.cause();
        for r in raisers {
            r.join().unwrap();
        }
        let last = latch.cause().expect("raised by both");
        assert!(last == Code(1) || last == Code(2));
        if let Some(early) = seen {
            assert_eq!(early, last, "the first cause never changes");
        }
    });
}
