//! A `loom` model of [`SeqSlotsWriter`] and [`SeqSlotsReader`]: the shipped code, whose atomics
//! and fences are loom's under the flag (see `src/seq_slots.rs`'s `sync` module, and
//! `src/seq_lock.rs`'s for the cells).
//!
//! ```text
//! cargo test -p tutti-rt-seqlock --release --test seq_slots_loom   # with the loom cfg flag set
//! ```
//!
//! The writer writes slot 0 (`1`), ends the epoch, does the work a caller
//! does after `new_epoch` (a relaxed store to `loaded`, standing for a
//! plugin's `set_state`), then writes slot 0 again (`2`). The reader drains
//! once, then again after the writer is done. Over every interleaving it
//! asserts:
//!
//! - **no stale value after an observed epoch**: a reader that sees `loaded`
//!   (so the work after `new_epoch`) never yields `1`. Nothing but the fence
//!   that ends `new_epoch` orders the epoch store before that relaxed store,
//!   so the model fails with it removed. The reader's fence is the other half
//!   of the pair; loom does not reorder loads, so the model cannot fail on its
//!   removal;
//! - **no dropped post-epoch write**: the values yielded end with `2`, once;
//! - **an unchanged generation skips the sweep**: a drain after that yields
//!   nothing.

#![cfg(loom)]

use loom::sync::Arc;
use loom::sync::atomic::{AtomicBool, Ordering};
use loom::thread;
use tutti_rt_metrics::gauge;
use tutti_rt_seqlock::{Generation, WriteGuards, seq_slots};

#[test]
fn a_value_before_an_observed_epoch_is_never_yielded_and_a_later_write_never_dropped() {
    loom::model(|| {
        let (mut writer, mut reader) = seq_slots::<u32>(1);
        let loaded = Arc::new(AtomicBool::new(false));
        let writer_loaded = Arc::clone(&loaded);
        let handle = thread::spawn(move || {
            writer.write(0, 1);
            writer.new_epoch();
            writer_loaded.store(true, Ordering::Relaxed);
            writer.write(0, 2);
        });

        let mut yielded = Vec::new();
        let observed = loaded.load(Ordering::Relaxed);
        reader.drain(|_, value, _| yielded.push(value));
        if observed {
            assert!(
                !yielded.contains(&1),
                "a stale value after the epoch: {yielded:?}"
            );
        }
        // The writer makes two writes: a sweep that claims the second has
        // yielded it.
        if reader.swept().has_reached(Generation::new(2)) {
            assert!(
                yielded.contains(&2),
                "swept past a write it did not yield: {yielded:?}"
            );
        }
        handle.join().unwrap();

        reader.drain(|_, value, _| yielded.push(value));
        assert_eq!(reader.swept(), Generation::new(2), "a quiet drain");
        assert_eq!(
            yielded.last(),
            Some(&2),
            "the post-epoch write: {yielded:?}"
        );
        assert_eq!(yielded.iter().filter(|&&v| v == 2).count(), 1);

        let mut after = 0;
        reader.drain(|_, _, _| after += 1);
        assert_eq!(after, 0, "nothing was written since");
    });
}

/// **A published generation never shows a sweep whose values were not applied.** The reader
/// applies a drained value into `applied` (a plugin's `process`, relaxed), then
/// publishes its sweep; an observer that sees the published generation reach the write sees
/// the value applied.
#[test]
fn a_published_generation_that_reached_a_write_shows_it_applied() {
    loom::model(|| {
        let (mut writer, mut reader) = seq_slots::<u32>(1);
        let (mut publisher, published) = gauge(Generation::new(0));
        let applied = Arc::new(loom::sync::atomic::AtomicU32::new(0));
        writer.write(0, 7);
        let reader_applied = Arc::clone(&applied);
        let drainer = thread::spawn(move || {
            reader.drain(|_, value, _| reader_applied.store(value, Ordering::Relaxed));
            publisher.set(reader.swept());
        });
        if published.get().has_reached(Generation::new(1)) {
            assert_eq!(applied.load(Ordering::Relaxed), 7, "swept, not applied");
        }
        drainer.join().unwrap();
    });
}

/// **A drain that yields a write made after a guard began sees the guard.** The
/// plugin bridge keeps the host's writes back while a fork's save is in flight:
/// the control side begins a guard and then writes; the audio lane drains and
/// only then reads whether a guard is in force ([`SeqSlotsReader::drain_guarded`]).
/// Whatever the drain yields of the write, the guard it reports includes the
/// begin, so the write is kept and never sent past the save. A count read before
/// the drain would miss it: the model fails with the load moved ahead of the
/// drain, or the begin's release weakened.
#[test]
fn a_drained_write_made_after_a_hold_is_seen_under_the_hold() {
    loom::model(|| {
        let (mut writer, mut reader) = seq_slots::<u32>(1);
        let guards = WriteGuards::default();
        let control_guards = guards.clone();
        let control = thread::spawn(move || {
            let guard = control_guards.begin();
            writer.write(0, 7);
            guard
        });

        let mut yielded = Vec::new();
        let kept = reader.drain_guarded(&guards, |_, value, _| yielded.push(value));
        if yielded.contains(&7) {
            assert!(kept, "a write after the guard was sent past it");
        }
        // The guard ends only once the drain is done.
        drop(control.join().unwrap());
    });
}

/// **A write that overlaps a drain loses no value to the sweep.** The writer
/// writes slot 0 twice; the first drain runs against them, so it can find the
/// cell torn by the second write after loading the first's generation. A sweep
/// a write overlapped does not record its generation, so the drain after the
/// writer is done reads the cell again: the values yielded end with `2`, once,
/// and a sweep that claims a generation has yielded the write it names. The
/// model fails with the generation recorded after a contended sweep, with the bit
/// of a torn copy dropped, or with the bit set before the cell is written.
#[test]
fn a_torn_sweep_does_not_record_its_generation_and_loses_no_write() {
    loom::model(|| {
        let (mut writer, mut reader) = seq_slots::<u32>(1);
        let handle = thread::spawn(move || {
            writer.write(0, 1);
            writer.write(0, 2);
        });

        let mut yielded = Vec::new();
        reader.drain(|_, value, _| yielded.push(value));
        for (generation, value) in [(1, 1), (2, 2)] {
            if reader.swept().has_reached(Generation::new(generation)) {
                assert!(
                    yielded.last().is_some_and(|&last| last >= value),
                    "swept past a write it did not yield: {yielded:?}"
                );
            }
        }
        handle.join().unwrap();

        reader.drain(|_, value, _| yielded.push(value));
        assert_eq!(reader.swept(), Generation::new(2), "a quiet drain");
        assert_eq!(yielded.last(), Some(&2), "the last write: {yielded:?}");
        assert_eq!(yielded.iter().filter(|&&v| v == 2).count(), 1);
    });
}

/// **A write to one slot while another is drained is not lost with its bit.** Two
/// slots share a word of the changed set, and the reader takes the whole word
/// while the writer adds a bit to it: over both drains each slot yields its value
/// once, and a sweep that claims a write has yielded it. The model fails if the
/// bit is set after the generation is stored.
#[test]
fn a_write_beside_a_drained_slot_is_yielded_once() {
    loom::model(|| {
        let (mut writer, mut reader) = seq_slots::<u32>(2);
        let handle = thread::spawn(move || {
            writer.write(0, 1);
            writer.write(1, 2);
        });

        let mut yielded = Vec::new();
        reader.drain(|slot, value, _| yielded.push((slot, value)));
        for (generation, written) in [(1, (0, 1)), (2, (1, 2))] {
            if reader.swept().has_reached(Generation::new(generation)) {
                assert!(
                    yielded.contains(&written),
                    "swept past a write it did not yield: {yielded:?}"
                );
            }
        }
        handle.join().unwrap();

        reader.drain(|slot, value, _| yielded.push((slot, value)));
        assert_eq!(reader.swept(), Generation::new(2), "a quiet drain");
        yielded.sort_unstable();
        assert_eq!(yielded, [(0, 1), (1, 2)]);
    });
}
