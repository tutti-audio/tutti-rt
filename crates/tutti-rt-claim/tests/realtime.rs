//! The audio side of the claims inside an `RtScope`: under the scope's `rtsan`
//! feature, RealtimeSanitizer aborts if any of these calls allocates, frees,
//! locks or waits.

#![cfg(not(loom))]

use tutti_rt_claim::{AudioThreadCell, Claim, ClaimTable, SplitMut};
use tutti_rt_scope::RtScope;

/// Borrows a cell, takes a claim without waiting, and claims slice elements,
/// every call inside a scope.
#[test]
fn the_audio_side_of_the_claims_runs_inside_a_scope() {
    let cell = AudioThreadCell::new(0u32);
    let claim = Claim::new(0u32);
    let mut items = [0u32; 4];
    let mut table = ClaimTable::new(items.len());
    {
        let split = SplitMut::new(&mut items, &mut table);
        let _block = RtScope::enter();
        *cell.borrow_mut() += 1;
        assert!(cell.try_borrow().is_some());
        *claim.try_claim().expect("the claim is free") += 1;
        *split.claim(0) += 1;
        assert!(split.try_claim(1).is_ok());
    }
    assert_eq!(items[0], 1);
    assert_eq!(claim.take(), Some(1));
}
