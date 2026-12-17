//! The audio side of the sequence locks inside an `RealtimeScope`: under the scope's
//! `rtsan` feature, RealtimeSanitizer aborts if any of these calls allocates,
//! frees, locks or waits.

#![cfg(not(loom))]

use tutti_rt_scope::RealtimeScope;
use tutti_rt_seqlock::{SeqCount, SeqLockWriter, SeqState, seq_slots};

/// Writes and reads a cell, writes and drains slots, and runs a block's
/// sequence word, every call inside a scope.
#[test]
fn the_audio_side_of_the_sequence_locks_runs_inside_a_scope() {
    let mut writer = SeqLockWriter::<u64>::new();
    let reader = writer.reader();
    let (mut slots, mut drain) = seq_slots::<u32>(4);
    let block = SeqCount::new();
    let mut drained = 0;
    {
        let _block = RealtimeScope::enter();
        writer.write(7);
        assert_eq!(reader.read(), Some(7));
        assert_eq!(writer.last(), Some(7));

        slots.write(1, 5);
        slots.write(3, 6);
        drain.drain(|_, value, _| drained += value);

        block.write_begin();
        block.write_end(1);
        assert_eq!(block.read_begin(), SeqState::Published(1));
        assert!(!block.read_retry(1));
    }
    assert_eq!(drained, 11);
}
