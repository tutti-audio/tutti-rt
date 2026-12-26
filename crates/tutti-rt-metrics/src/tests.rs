use alloc::vec::Vec;

use super::{Count, Counter, CounterWriter, Gauge, GaugeWriter, counter, gauge, shared_counter};
use crate::NoUninit;

/// A count of dropped events, as an owner would name one.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Dropped(u64);

impl Count for Dropped {
    type Words = [u64; 1];
    fn to_words(self) -> [u64; 1] {
        [self.0]
    }
    fn from_words([count]: [u64; 1]) -> Self {
        Self(count)
    }
}

/// An owner's two-total count.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Two {
    lost: u64,
    late: u64,
}

impl Count for Two {
    type Words = [u64; 2];
    fn to_words(self) -> [u64; 2] {
        [self.lost, self.late]
    }
    fn from_words([lost, late]: [u64; 2]) -> Self {
        Self { lost, late }
    }
}

/// An owner's own reading: two halves of one word.
#[derive(Clone, Copy, Debug, PartialEq, NoUninit)]
#[repr(C, align(8))]
struct Pair([u32; 2]);

/// A reading of an owner's own, three levels.
#[derive(Clone, Copy, Debug, PartialEq, NoUninit)]
#[repr(u8)]
enum Level {
    Quiet,
    Loud,
    Clipping,
}

#[test]
fn an_owners_own_reading_round_trips() {
    let (mut writer, state) = gauge(Pair([0, 0]));
    writer.set(Pair([u32::MAX, 1]));
    assert_eq!(state.get(), Pair([u32::MAX, 1]));
}

#[test]
fn a_counter_counts_frames() {
    let (mut writer, lost) = counter::<u64>();
    writer.add(512);
    writer.add(64);
    assert_eq!(lost.get(), 576);
}

#[test]
fn a_gauge_reads_the_latest_value_written() {
    let (mut writer, reading) = gauge(Level::Loud);
    assert_eq!(
        reading.get(),
        Level::Loud,
        "before any write: the initial value"
    );
    writer.set(Level::Quiet);
    writer.set(Level::Clipping);
    assert_eq!(reading.get(), Level::Clipping);
    assert_eq!(
        reading.clone().get(),
        Level::Clipping,
        "a clone reads the same cell"
    );
}

#[test]
fn a_gauge_moves_both_ways() {
    let (mut writer, reading) = gauge(Level::Quiet);
    for level in [Level::Clipping, Level::Quiet, Level::Loud, Level::Quiet] {
        writer.set(level);
        assert_eq!(reading.get(), level);
    }
}

#[test]
fn a_gauge_holds_its_last_value_when_the_writer_drops() {
    let (mut writer, reading) = gauge(Pair([7, 9]));
    assert!(!reading.is_closed());
    writer.set(Pair([1, 2]));
    drop(writer);
    assert!(reading.is_closed());
    assert_eq!(reading.get(), Pair([1, 2]));
}

#[test]
fn a_counter_never_decreases() {
    let (mut writer, lost) = counter::<Dropped>();
    let mut last = lost.get().0;
    for by in [0, 1, 0, 7, 2] {
        writer.add(Dropped(by));
        let now = lost.get().0;
        assert!(now >= last, "{now} fell below {last}");
        assert_eq!(now, last + by);
        last = now;
    }
    assert_eq!(last, 10);
}

#[test]
fn a_counter_read_takes_nothing() {
    let (mut writer, lost) = counter::<u64>();
    writer.add(4);
    assert_eq!((lost.get(), lost.get()), (4, 4));
}

/// **A reader's take is what was counted since its own baseline, per total,
/// and leaves the total and every other reader's baseline alone.**
#[test]
fn take_since_answers_each_totals_growth_and_leaves_the_total() {
    let (mut writer, a) = counter::<Two>();
    let b = a.clone();
    let (mut seen_a, mut seen_b) = (Two { lost: 0, late: 0 }, Two { lost: 0, late: 0 });
    writer.add(Two { lost: 3, late: 1 });
    assert_eq!(a.take_since(&mut seen_a), Two { lost: 3, late: 1 });
    writer.add(Two { lost: 2, late: 0 });
    assert_eq!(a.take_since(&mut seen_a), Two { lost: 2, late: 0 });
    assert_eq!(a.take_since(&mut seen_a), Two { lost: 0, late: 0 });
    // `b` took nothing yet: it sees everything, and `a`'s takes moved no total.
    assert_eq!(b.take_since(&mut seen_b), Two { lost: 5, late: 1 });
    assert_eq!(a.get(), Two { lost: 5, late: 1 });
    // A baseline ahead of the total (one from another counter) takes 0, never wraps.
    let mut ahead = Two { lost: 9, late: 0 };
    assert_eq!(a.take_since(&mut ahead), Two { lost: 0, late: 1 });
    assert_eq!(ahead, Two { lost: 5, late: 1 });
}

#[test]
fn a_counter_saturates_instead_of_wrapping() {
    let (mut writer, lost) = counter::<u64>();
    writer.add(u64::MAX - 1);
    writer.add(5);
    assert_eq!(lost.get(), u64::MAX);
}

#[test]
fn a_counter_is_final_when_the_writer_drops() {
    let (mut writer, lost) = counter::<u64>();
    writer.add(3);
    assert!(!lost.is_closed());
    drop(writer);
    assert!(lost.is_closed());
    assert_eq!(lost.get(), 3);
}

/// The writers move to the audio thread and the readers are shared.
const _: () = {
    const fn send<T: Send>() {}
    const fn send_sync<T: Send + Sync>() {}
    send::<GaugeWriter<Level>>();
    send::<CounterWriter<u64>>();
    send_sync::<Gauge<Level>>();
    send_sync::<Counter<u64>>();
};

#[test]
fn a_reader_on_another_thread_sees_a_final_count() {
    let (mut writer, lost) = counter::<u64>();
    let reader = std::thread::spawn(move || {
        while !lost.is_closed() {
            std::thread::yield_now();
        }
        lost.get()
    });
    for _ in 0..1_000 {
        writer.add(1);
    }
    drop(writer);
    assert_eq!(reader.join().unwrap(), 1_000);
}

#[test]
fn a_cell_reopens_only_once_its_writer_has_dropped() {
    let (writer, total) = counter::<u64>();
    assert!(total.reopen().is_none(), "a live writer is the only one");
    drop(writer);
    assert!(total.is_closed());
    let again = total.reopen().expect("the writer dropped");
    assert!(!total.is_closed());
    assert!(total.reopen().is_none(), "one writer at a time");
    drop(again);
    assert!(total.is_closed());
    assert!(total.reopen().is_some(), "and again after that one drops");
}

#[test]
fn a_counter_stays_cumulative_across_writers() {
    let (mut first, total) = counter::<u64>();
    first.add(5);
    drop(first);
    let mut second = total.reopen().unwrap();
    second.add(7);
    assert_eq!(total.get(), 12);
}

#[test]
fn a_gauge_holds_its_last_reading_across_writers() {
    let (mut first, level) = gauge(Level::Quiet);
    first.set(Level::Clipping);
    drop(first);
    let mut second = level.reopen().unwrap();
    assert_eq!(level.get(), Level::Clipping);
    second.set(Level::Loud);
    assert_eq!(level.get(), Level::Loud);
}

#[test]
fn a_two_total_counter_adds_each_total_on_its_own() {
    let (mut writer, total) = counter::<Two>();
    writer.add(Two { lost: 1, late: 10 });
    writer.add(Two { lost: 2, late: 0 });
    assert_eq!(total.get(), Two { lost: 3, late: 10 });
}

#[test]
fn a_total_saturates_without_carrying_into_the_next() {
    let (mut writer, total) = counter::<Two>();
    writer.add(Two {
        lost: u64::MAX - 1,
        late: 4,
    });
    writer.add(Two { lost: 5, late: 1 });
    assert_eq!(
        total.get(),
        Two {
            lost: u64::MAX,
            late: 5
        },
        "the full total stops at the top and the other goes on"
    );
}

#[test]
fn a_two_total_counter_stays_cumulative_across_writers() {
    let (mut first, total) = counter::<Two>();
    first.add(Two { lost: 2, late: 3 });
    drop(first);
    assert!(total.is_closed());
    let mut second = total.reopen().unwrap();
    second.add(Two { lost: 1, late: 1 });
    assert_eq!(total.get(), Two { lost: 3, late: 4 });
}

#[test]
fn a_reader_of_a_two_total_counter_never_sees_a_total_go_back() {
    let (mut writer, total) = counter::<Two>();
    let reader = std::thread::spawn(move || {
        let mut last = Two { lost: 0, late: 0 };
        while !total.is_closed() {
            let now = total.get();
            assert!(now.lost >= last.lost && now.late >= last.late);
            last = now;
        }
        total.get()
    });
    for _ in 0..10_000 {
        writer.add(Two { lost: 1, late: 2 });
    }
    drop(writer);
    assert_eq!(
        reader.join().unwrap(),
        Two {
            lost: 10_000,
            late: 20_000
        }
    );
}

#[test]
fn two_shared_counter_writers_add_to_one_exact_total() {
    let (first, total) = shared_counter::<u64>();
    let handles: Vec<_> = (0..2)
        .map(|_| {
            let writer = first.clone();
            std::thread::spawn(move || {
                for _ in 0..50_000 {
                    writer.add(1);
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(total.get(), 100_000, "an add was lost to the other writer");
}

#[test]
fn a_shared_counter_adds_each_total_of_a_two_total_count() {
    let (a, total) = shared_counter::<Two>();
    let b = a.clone();
    a.add(Two { lost: 1, late: 10 });
    b.add(Two { lost: 2, late: 0 });
    assert_eq!(total.get(), Two { lost: 3, late: 10 });
}

#[test]
fn a_shared_counter_reader_never_sees_a_total_go_back() {
    let (writer, total) = shared_counter::<Two>();
    let writers = [writer.clone(), writer];
    let reader = std::thread::spawn({
        let total = total.clone();
        move || {
            let mut last = Two { lost: 0, late: 0 };
            for _ in 0..10_000 {
                let now = total.get();
                assert!(now.lost >= last.lost && now.late >= last.late);
                last = now;
            }
        }
    });
    for _ in 0..10_000 {
        for w in &writers {
            w.add(Two { lost: 1, late: 2 });
        }
    }
    reader.join().unwrap();
    assert_eq!(
        total.get(),
        Two {
            lost: 20_000,
            late: 40_000
        }
    );
}

#[test]
fn a_shared_counter_outlives_every_clone_but_one_and_keeps_its_total() {
    let (writer, total) = shared_counter::<u64>();
    let first = writer.clone();
    first.add(2);
    drop(first);
    writer.clone().add(3);
    assert_eq!(total.get(), 5);
}

#[test]
fn a_shared_counter_clone_reads_and_adds_to_the_same_cell() {
    let (writer, lost) = shared_counter::<u64>();
    writer.add(4);
    let report = lost.clone();
    writer.clone().add(3);
    assert_eq!(lost.get(), 7);
    assert_eq!(report.get(), 7, "a clone reads the same cell");
    assert_eq!(writer.reader().get(), 7, "the writer's reader reads it too");
}

#[test]
fn a_shared_counter_reader_keeps_what_writers_on_two_threads_added() {
    let (writer, total) = shared_counter::<u64>();
    let threads = [writer.clone(), writer]
        .into_iter()
        .zip([2, 3])
        .map(|(writer, by)| std::thread::spawn(move || writer.add(by)))
        .collect::<Vec<_>>();
    for thread in threads {
        thread.join().unwrap();
    }
    // Both writers are gone with their threads.
    assert_eq!(total.get(), 5);
}

#[test]
fn a_shared_counter_reader_takes_each_total_grown_since_its_own_last_call() {
    let (writer, total) = shared_counter::<Two>();
    let mut seen = Two { lost: 0, late: 0 };
    writer.add(Two { lost: 2, late: 7 });
    assert_eq!(total.take_since(&mut seen), Two { lost: 2, late: 7 });
    writer.add(Two { lost: 3, late: 0 });
    assert_eq!(total.take_since(&mut seen), Two { lost: 3, late: 0 });
    assert_eq!(total.take_since(&mut seen), Two { lost: 0, late: 0 });
    assert_eq!(total.get(), Two { lost: 5, late: 7 }, "the total is reset");

    // A `seen` ahead of the total, such as another counter's, gives 0 rather than wrapping.
    let mut ahead = Two { lost: 9, late: 1 };
    assert_eq!(total.take_since(&mut ahead), Two { lost: 0, late: 6 });
    assert_eq!(ahead, Two { lost: 5, late: 7 });
}

#[test]
fn a_shared_counter_saturates_each_word_without_carrying_into_the_next() {
    let (writer, total) = shared_counter::<Two>();
    writer.add(Two {
        lost: u64::MAX - 1,
        late: 4,
    });
    writer.add(Two { lost: 5, late: 1 });
    writer.add(Two { lost: 1, late: 1 });
    assert_eq!(
        total.get(),
        Two {
            lost: u64::MAX,
            late: 6
        },
        "the full word stops at the top and the other goes on"
    );
}

/// A four-total count, as an owner's per-port losses would be.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
struct Four {
    lost: u64,
    evicted: u64,
    refused: u64,
    late: u64,
}

impl Count for Four {
    type Words = [u64; 4];
    fn to_words(self) -> [u64; 4] {
        [self.lost, self.evicted, self.refused, self.late]
    }
    fn from_words([lost, evicted, refused, late]: [u64; 4]) -> Self {
        Self {
            lost,
            evicted,
            refused,
            late,
        }
    }
}

/// A four-total counter adds field by field, saturating each on its own,
/// and carries on across a reopened writer.
#[test]
fn a_four_total_counter_adds_each_field() {
    let (mut writer, total) = counter::<Four>();
    writer.add(Four {
        lost: 2,
        late: 1,
        ..Four::default()
    });
    writer.add(Four {
        refused: 4,
        lost: 1,
        ..Four::default()
    });
    assert_eq!(
        total.get(),
        Four {
            lost: 3,
            refused: 4,
            late: 1,
            ..Four::default()
        }
    );
    writer.add(Four {
        evicted: u64::MAX,
        ..Four::default()
    });
    writer.add(Four {
        evicted: 1,
        ..Four::default()
    });
    assert_eq!(total.get().evicted, u64::MAX);
    assert_eq!(total.get().lost, 3, "a full field does not carry");
    drop(writer);
    let mut again = total.reopen().expect("the writer dropped");
    again.add(Four {
        refused: 1,
        ..Four::default()
    });
    assert_eq!(total.get().refused, 5);
    assert_eq!(total.get().lost, 3);
}
