//! `Mint::mint` and a derived id's `mint` inside an `RtScope`: under the
//! scope's `rtsan` feature, RealtimeSanitizer aborts if either allocates,
//! frees, locks or waits.

#![cfg(not(loom))]

use std::num::NonZeroU64;

use tutti_rt_id::{Id, Mint};
use tutti_rt_scope::RtScope;

/// A test id the caller names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Id)]
#[id(named)]
struct VoiceId(NonZeroU64);

/// A counter built outside the scope mints inside it, raw and as an id.
#[test]
fn minting_runs_inside_a_scope() {
    let mint = Mint::new();
    let (raw, id) = {
        let _block = RtScope::enter();
        (mint.mint(), VoiceId::mint(&mint))
    };
    assert_eq!(raw.get(), 1);
    assert_eq!(id, VoiceId::of(2));
}
