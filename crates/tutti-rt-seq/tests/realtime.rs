//! The audio side of the sequence locks inside an `RtScope`: under the scope's
//! `rtsan` feature, RealtimeSanitizer aborts if any of these calls allocates,
//! frees, locks or waits.

#![cfg(not(loom))]

use tutti_rt_scope::RtScope;
use tutti_rt_seq::{BlockSeq, SeqState, SeqWriter, seq_slots};

/// Writes and reads a cell, writes and drains slots, and runs a block's
/// sequence word, every call inside a scope.
#[test]
fn the_audio_side_of_the_sequence_locks_runs_inside_a_scope() {
    let mut writer = SeqWriter::<u64>::new();
    let reader = writer.reader();
    let (mut slots, mut drain) = seq_slots::<u32>(4);
    let block = BlockSeq::new();
    let mut drained = 0;
    {
        let _block = RtScope::enter();
        writer.write(7);
        assert_eq!(reader.read(4), Ok(Some(7)));
        assert_eq!(writer.last(), Some(7));

        slots.write(1, 5);
        slots.write(3, 6);
        drain.drain_in_epoch(|_, value, _| drained += value);

        block.begin();
        block.publish(1);
        assert_eq!(block.state(), SeqState::Published(1));
        assert!(block.recheck(1));
    }
    assert_eq!(drained, 11);
}
