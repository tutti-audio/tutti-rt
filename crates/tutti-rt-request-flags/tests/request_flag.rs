//! `RequestFlag`'s range: every index below 32 is a flag and every other is
//! refused at every door.

#![cfg(not(loom))]

use std::panic::catch_unwind;
use tutti_rt_request_flags::{
    AtomicRequestFlags, RequestFlag, RequestFlagOutOfRange, RequestFlags,
};

#[test]
fn the_range_is_held_at_every_door() {
    for raw in 0..32u8 {
        let flag = RequestFlag::new(raw).unwrap_or_else(|| panic!("new refused valid {raw}"));
        assert_eq!(flag.get(), raw, "get(new({raw}))");
        assert_eq!(RequestFlag::try_from(raw), Ok(flag), "try_from({raw})");
        assert_eq!(u8::from(flag), raw, "into({raw})");
        assert_eq!(RequestFlag::of(raw), flag, "of({raw})");
    }
    for raw in [32u8, 33, u8::MAX] {
        assert!(RequestFlag::new(raw).is_none(), "new accepted {raw}");
        let err = RequestFlag::try_from(raw).expect_err("try_from accepted");
        assert!(
            format!("{err:?}").contains(&raw.to_string()),
            "the error for {raw} does not carry it: {err:?}"
        );
        assert!(
            catch_unwind(|| RequestFlag::of(raw)).is_err(),
            "of accepted {raw}"
        );
    }
}

#[test]
fn the_refusal_carries_the_raw() {
    assert_eq!(RequestFlag::try_from(40), Err(RequestFlagOutOfRange(40)));
    assert_eq!(
        RequestFlagOutOfRange(40).to_string(),
        "40 is not a request flag below 32"
    );
}

/// A set holds every one of its 32 flags apart: raising each in turn and
/// taking returns exactly that flag, and all of them when all are raised.
#[test]
fn every_bit_is_taken_alone_and_together() {
    let flags = AtomicRequestFlags::new();
    for index in 0..32 {
        let flag = RequestFlag::of(index);
        flags.raise(flag);
        let taken = flags.take();
        for other in 0..32 {
            assert_eq!(taken.contains(RequestFlag::of(other)), other == index);
        }
    }
    for index in 0..32 {
        flags.raise(RequestFlag::of(index));
    }
    let all = flags.take();
    assert!((0..32).all(|index| all.contains(RequestFlag::of(index))));
    assert_eq!(flags.take(), RequestFlags::NONE);
}
