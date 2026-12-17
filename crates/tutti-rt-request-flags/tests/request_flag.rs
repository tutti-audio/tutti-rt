//! `RequestFlag`'s range: every index below 32 is a flag and every other is
//! refused by `new`.

#![cfg(not(loom))]

use tutti_rt_request_flags::{AtomicRequestFlags, RequestFlag, RequestFlags};

#[test]
fn the_range_is_enforced_by_new() {
    for raw in 0..32u8 {
        let flag = RequestFlag::new(raw).unwrap_or_else(|| panic!("new refused valid {raw}"));
        assert_eq!(flag.get(), raw, "get(new({raw}))");
    }
    for raw in [32u8, 33, u8::MAX] {
        assert!(RequestFlag::new(raw).is_none(), "new accepted {raw}");
    }
}

/// A set holds every one of its 32 flags apart: raising each in turn and
/// taking returns exactly that flag, and all of them when all are raised.
#[test]
fn every_bit_is_taken_alone_and_together() {
    let flags = AtomicRequestFlags::new();
    for index in 0..32 {
        let flag = RequestFlag::new(index).unwrap();
        flags.raise(flag);
        let taken = flags.take();
        for other in 0..32 {
            assert_eq!(
                taken.contains(RequestFlag::new(other).unwrap()),
                other == index
            );
        }
    }
    for index in 0..32 {
        flags.raise(RequestFlag::new(index).unwrap());
    }
    let all = flags.take();
    assert!((0..32).all(|index| all.contains(RequestFlag::new(index).unwrap())));
    assert_eq!(flags.take(), RequestFlags::NONE);
}
