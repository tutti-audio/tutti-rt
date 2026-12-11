//! A `CappedVec` built outside the scope, filled and edited inside an
//! `RtScope`: under the scope's `rtsan` feature, RealtimeSanitizer aborts if
//! any of these calls allocates, frees, locks or waits.

#![cfg(not(loom))]

use tutti_rt_capped_vec::CappedVec;
use tutti_rt_scope::RtScope;

/// Pushes past the cap, pops, retains, drains and clears, block after block,
/// inside a scope: the storage `with_capacity` made is the only allocation.
#[test]
fn filling_and_editing_a_capped_vec_runs_inside_a_scope() {
    let mut v: CappedVec<(u32, u32)> = CappedVec::with_capacity(8);
    {
        let _block = RtScope::enter();
        for _ in 0..3 {
            for i in 0..12u32 {
                let _ = v.push_within_capacity((12 - i, i));
            }
            assert!(v.is_full() && v.refused() > 0);
            assert_eq!(v.refused(), 4);
            assert_eq!(v.pop(), Some((5, 7)));
            v.retain_mut(|item| {
                item.1 += 1;
                item.1 % 2 == 0
            });
            assert_eq!(v.len(), 3);
            v.as_mut_slice().sort_by_key(|&(k, _)| k);
            assert_eq!(v.drain(..2).map(|(_, x)| x).sum::<u32>(), 6 + 4);
            assert_eq!(v.as_slice(), &[(11, 2)]);
            v.clear();
            assert!(v.is_empty() && v.refused() == 0);
        }
    }
    assert_eq!(v.capacity(), 8);
}

/// `push_within_capacity` hands a refused value back inside a scope; the
/// values are built and dropped outside it.
#[test]
fn a_refused_value_is_handed_back_inside_a_scope() {
    let mut v: CappedVec<Box<u32>> = CappedVec::with_capacity(1);
    let (first, second) = (Box::new(1), Box::new(2));
    let refused = {
        let _block = RtScope::enter();
        assert!(v.push_within_capacity(first).is_ok());
        v.push_within_capacity(second)
    };
    assert_eq!(refused, Err(Box::new(2)));
    assert!(v.refused() > 0);
    let kept = {
        let _block = RtScope::enter();
        v.pop()
    };
    assert_eq!(kept.as_deref(), Some(&1));
}
