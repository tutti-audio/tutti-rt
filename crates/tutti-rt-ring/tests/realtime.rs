//! The audio side of a ring inside an `RtScope`: under the scope's `rtsan`
//! feature, RealtimeSanitizer aborts if any of these calls allocates, frees,
//! locks or waits.

use tutti_rt_ring::{Overflow, ring};
use tutti_rt_scope::RtScope;

/// Pushes, a full push, pops, peeks, iterates and drains a ring of `u32`s,
/// every call inside a scope.
#[test]
fn the_audio_side_of_a_ring_runs_inside_a_scope() {
    let (mut writer, mut reader) = ring::<u32>(4, Overflow::DropNewest);
    let losses = writer.losses();
    let mut out = [0u32; 2];
    {
        let _block = RtScope::enter();
        assert_eq!(writer.push_slice(&[1, 2]), 2);
        assert_eq!(
            writer.push_iter([3, 4, 5]),
            2,
            "stops at the first value that does not fit"
        );
        assert!(writer.push(6).is_err());
        assert_eq!(reader.peek(), Some(&1));
        assert_eq!(reader.iter().copied().sum::<u32>(), 10);
        assert_eq!(reader.pop(), Some(1));
        assert_eq!(reader.pop_slice(&mut out), 2);
        let mut taken = 0;
        assert_eq!(reader.pop_each(1, |v| taken = v), 1);
        assert_eq!(taken, 4);
        writer.push(7).unwrap();
        let mut drained = 0;
        for value in reader.drain() {
            drained += value;
        }
        assert_eq!(drained, 7);
    }
    assert_eq!(out, [2, 3]);
    assert_eq!(losses.get(), 1, "only the refused push is counted");
}
