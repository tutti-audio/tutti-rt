use super::*;

/// The push past the cap is refused, keeps the run unchanged and counts it;
/// `clear` empties the run and resets the count with the cap intact.
#[test]
fn a_push_past_the_cap_is_refused_and_counted_until_clear() {
    let mut v = CappedVec::with_capacity(3);
    assert_eq!(
        v.extend_within_capacity(&mut (1..=5)),
        Err(4),
        "the cap stops the extend"
    );
    assert_eq!(v.as_slice(), &[1, 2, 3]);
    assert!(v.is_full() && v.refused() == 1);
    assert_eq!(v.remaining(), 0);
    v.clear();
    assert!(v.is_empty() && v.refused() == 0);
    assert_eq!((v.capacity(), v.remaining()), (3, 3));
}

/// Filling to the cap and clearing, block after block, keeps the one
/// allocation made at construction: the storage never moves.
#[test]
fn filling_and_clearing_never_reallocate() {
    let mut v = CappedVec::with_capacity(64);
    let storage = v.as_slice().as_ptr();
    for block in 0..10u32 {
        let refused = v.extend_within_capacity(&mut (0..100).map(|i| block * 100 + i));
        assert_eq!(refused, Err(block * 100 + 64));
        assert_eq!(v.len(), 64);
        assert_eq!(v.as_slice().as_ptr(), storage, "block {block}");
        v.clear();
    }
}

/// A cap of zero refuses the first push.
#[test]
fn a_zero_cap_refuses_every_push() {
    let mut v = CappedVec::with_capacity(0);
    assert!(v.push_within_capacity(1u8).is_err());
    assert!(v.refused() > 0 && v.is_empty() && v.is_full());
}

/// `count_refused` adds one to the count without changing the run.
#[test]
fn count_refused_latches_without_pushing() {
    let mut v = CappedVec::with_capacity(4);
    assert!(v.push_within_capacity('a').is_ok());
    v.count_refused();
    assert_eq!(v.refused(), 1);
    assert_eq!(v.as_slice(), &['a']);
}

/// `pop` takes the last item and leaves the refusal count.
#[test]
fn pop_takes_the_last_item_and_keeps_the_count() {
    let mut v = CappedVec::with_capacity(2);
    assert_eq!(v.pop(), None);
    assert_eq!(
        v.extend_from_slice_within_capacity(&[1, 2, 3]),
        Err(&[3][..])
    );
    assert_eq!(v.pop(), Some(2));
    assert_eq!(v.as_slice(), &[1]);
    assert_eq!(v.refused(), 1, "the count stays");
    assert_eq!(v.pop(), Some(1));
    assert!(
        v.is_empty(),
        "empty once every item is popped, with no clear"
    );
}

/// A refused `push_within_capacity` returns the very item, undropped, counts
/// it, and leaves the run as it was; an accepted one is `Ok`.
#[test]
fn push_within_capacity_hands_a_refused_item_back() {
    use std::rc::Rc;
    let item = Rc::new(());
    let mut v = CappedVec::with_capacity(1);
    assert_eq!(v.push_within_capacity(Rc::clone(&item)), Ok(()));
    assert!(v.refused() == 0);
    let back = v.push_within_capacity(Rc::clone(&item)).unwrap_err();
    assert!(v.refused() > 0);
    assert_eq!(v.len(), 1);
    assert_eq!(Rc::strong_count(&item), 3, "original, stored, handed back");
    drop(back);
    assert_eq!(Rc::strong_count(&item), 2);
}

/// `drain` yields the range in order, shifts the rest down and keeps the
/// storage and the cap, so the room it frees is pushable again.
#[test]
fn drain_yields_in_order_and_keeps_the_storage() {
    let mut v = CappedVec::with_capacity(4);
    v.extend_from_slice_within_capacity(&[1, 2, 3, 4]).unwrap();
    let storage = v.as_slice().as_ptr();
    assert_eq!(v.drain(1..3).collect::<Vec<_>>(), [2, 3]);
    assert_eq!(v.as_slice(), &[1, 4]);
    assert_eq!(v.drain(..).collect::<Vec<_>>(), [1, 4]);
    assert!(v.is_empty());
    assert!(
        v.push_within_capacity(9).is_ok()
            && v.push_within_capacity(8).is_ok()
            && v.push_within_capacity(7).is_ok()
            && v.push_within_capacity(6).is_ok()
            && v.push_within_capacity(5).is_err()
    );
    assert_eq!(v.as_slice().as_ptr(), storage);
}

/// The default has a cap of zero and refuses every push.
#[test]
fn the_default_has_a_zero_cap() {
    let mut v: CappedVec<u8> = CappedVec::default();
    assert_eq!(v.capacity(), 0);
    assert!(v.push_within_capacity(1).is_err());
}

/// `refused` counts one per item a `push_within_capacity` or an
/// `extend_within_capacity` hands back; a push that fits adds nothing; `clear`
/// resets it.
#[test]
fn refused_counts_every_item_each_way_it_is_turned_away() {
    let mut v = CappedVec::with_capacity(2);
    assert_eq!(v.refused(), 0);
    assert!(v.push_within_capacity(1).is_ok() && v.push_within_capacity(2).is_ok());
    assert_eq!(v.refused(), 0, "pushes that fit are not refused");
    assert!(v.push_within_capacity(3).is_err());
    assert_eq!(v.refused(), 1);
    assert_eq!(v.push_within_capacity(4), Err(4));
    assert_eq!(v.refused(), 2);
    assert_eq!(v.extend_within_capacity(&mut [5, 6, 7].into_iter()), Err(5));
    assert_eq!(v.refused(), 3, "the handed-back item is one refusal");
    assert_eq!(v.as_slice(), &[1, 2]);
    v.clear();
    assert_eq!(v.refused(), 0);
    assert!(v.refused() == 0);
}

/// An extend from an endless iterator stops at the cap and returns.
#[test]
fn extending_from_an_endless_iterator_stops_at_the_cap() {
    let mut v = CappedVec::with_capacity(3);
    assert_eq!(v.extend_within_capacity(&mut std::iter::repeat(1)), Err(1));
    assert_eq!((v.len(), v.refused()), (3, 1));
}

/// An extend that does not fit hands back the item that did not fit, and the
/// items after it stay in the caller's iterator, untaken.
#[test]
fn a_refused_extend_hands_back_the_item_and_leaves_the_rest() {
    let mut v = CappedVec::with_capacity(3);
    let mut items = 0..5;
    assert_eq!(v.extend_within_capacity(&mut items), Err(3));
    assert_eq!(v.as_slice(), &[0, 1, 2]);
    assert_eq!(
        items.next(),
        Some(4),
        "the item after the refused one is not taken"
    );
    assert_eq!(v.refused(), 1);
}

/// An owned item an extend refuses is handed back, never dropped.
#[test]
fn an_extend_hands_back_an_owned_item_it_refuses() {
    let mut v = CappedVec::with_capacity(1);
    let mut names = ["kept".to_owned(), "handed back".to_owned()].into_iter();
    assert_eq!(
        v.extend_within_capacity(&mut names),
        Err("handed back".to_owned())
    );
    assert_eq!(v.as_slice(), ["kept".to_owned()]);
}

/// An insert shifts the later items up one, a full collection hands the item
/// back and counts it, and the storage never moves.
#[test]
fn insert_within_capacity_shifts_and_refuses_at_the_cap() {
    let mut v = CappedVec::with_capacity(4);
    v.extend_from_slice_within_capacity(&[10, 30, 40]).unwrap();
    let storage = v.as_slice().as_ptr();
    assert_eq!(v.insert_within_capacity(1, 20), Ok(()));
    assert_eq!(v.as_slice(), &[10, 20, 30, 40]);
    assert!(v.refused() == 0);
    assert_eq!(v.insert_within_capacity(0, 5), Err(5));
    assert_eq!(v.as_slice(), &[10, 20, 30, 40]);
    assert!(v.refused() > 0);
    assert_eq!(v.as_slice().as_ptr(), storage);
}

/// `retain_mut` keeps the accepted items in order, lets the closure edit
/// them, and keeps the storage and the cap.
#[test]
fn retain_mut_keeps_accepted_items_in_order_and_edits_them() {
    let mut v = CappedVec::with_capacity(5);
    v.extend_from_slice_within_capacity(&[1, 2, 3, 4, 5])
        .unwrap();
    v.retain_mut(|x| {
        *x *= 10;
        *x != 20 && *x != 40
    });
    assert_eq!(v.as_slice(), &[10, 30, 50]);
    v[0] = 7;
    assert_eq!(
        v.as_slice(),
        &[7, 30, 50],
        "an indexed edit goes through the slice"
    );
    assert_eq!(v.capacity(), 5);
    assert_eq!(v.remaining(), 2);
}

/// An index past `len` panics whether or not there is room: the index is
/// checked before the cap.
#[test]
#[should_panic(expected = "past len")]
fn an_insert_past_len_panics_even_when_full() {
    let mut v = CappedVec::with_capacity(2);
    v.extend_from_slice_within_capacity(&[1, 2]).unwrap();
    let _ = v.insert_within_capacity(3, 9);
}

/// `truncate`, `swap_remove` and `remove` take items out without touching the
/// storage, the cap or a counted refusal: `swap_remove` fills the hole with the
/// last item, `remove` shifts the rest down, and a `truncate` past `len` keeps
/// everything.
#[test]
fn removing_items_keeps_the_storage_the_cap_and_the_count() {
    let mut v = CappedVec::with_capacity(5);
    assert_eq!(
        v.extend_from_slice_within_capacity(&[1, 2, 3, 4, 5, 6]),
        Err(&[6][..])
    );
    assert_eq!(v.refused(), 1);
    let storage = v.as_slice().as_ptr();
    assert_eq!(v.swap_remove(1), 2);
    assert_eq!(v.as_slice(), &[1, 5, 3, 4]);
    assert_eq!(v.remove(1), 5);
    assert_eq!(v.as_slice(), &[1, 3, 4]);
    v.truncate(9);
    assert_eq!(v.as_slice(), &[1, 3, 4]);
    v.truncate(1);
    assert_eq!(v.as_slice(), &[1]);
    assert_eq!((v.capacity(), v.remaining()), (5, 4));
    assert!(v.refused() > 0, "a removal does not undo a refusal");
    assert_eq!(v.as_slice().as_ptr(), storage);
}

/// An index at `len` panics, as a `Vec`'s does.
#[test]
#[should_panic(expected = "index")]
fn a_swap_remove_at_len_panics() {
    let mut v = CappedVec::with_capacity(2);
    v.extend_from_slice_within_capacity(&[1, 2]).unwrap();
    let _ = v.swap_remove(2);
}

/// A slice that fits is copied whole, after what is there.
#[test]
fn a_slice_that_fits_is_copied_whole() {
    let mut v = CappedVec::with_capacity(5);
    assert!(v.push_within_capacity(9).is_ok());
    assert_eq!(v.extend_from_slice_within_capacity(&[1, 2, 3, 4]), Ok(()));
    assert_eq!(v.as_slice(), &[9, 1, 2, 3, 4]);
    assert_eq!(v.refused(), 0);
    assert!(v.refused() == 0);
}

/// A slice that fits in part is copied up to the cap, and the rest handed back
/// and counted.
#[test]
fn a_slice_that_fits_in_part_is_cut_and_counted() {
    let mut v = CappedVec::with_capacity(3);
    assert_eq!(
        v.extend_from_slice_within_capacity(&[1, 2, 3, 4, 5]),
        Err(&[4, 5][..])
    );
    assert_eq!(v.as_slice(), &[1, 2, 3]);
    assert_eq!(v.refused(), 2);
    assert_eq!(v.extend_from_slice_within_capacity(&[6]), Err(&[6][..]));
    assert_eq!(v.refused(), 3);
}

/// An empty slice changes nothing.
#[test]
fn an_empty_slice_changes_nothing() {
    let mut v: CappedVec<u32> = CappedVec::with_capacity(2);
    assert_eq!(v.extend_from_slice_within_capacity(&[]), Ok(()));
    assert!(v.is_empty() && v.refused() == 0);
}

/// Copying slices block after block keeps the one allocation made at
/// construction.
#[test]
fn copying_slices_never_reallocates() {
    let mut v = CappedVec::with_capacity(64);
    let storage = v.as_slice().as_ptr();
    let src: Vec<u32> = (0..100).collect();
    for block in 0..10 {
        assert_eq!(v.extend_from_slice_within_capacity(&src), Err(&src[64..]));
        assert_eq!(v.as_slice().as_ptr(), storage, "block {block}");
        assert_eq!(v.capacity(), 64);
        v.clear();
    }
}
