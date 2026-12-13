use super::*;

/// Exclusive claims exclude, and release on drop.
#[test]
fn claims_exclude_and_release() {
    let mut v = [1, 2, 3];
    let mut t = ClaimTable::new(3);
    let s = SplitMut::new(&mut v, &mut t);
    let mut a = s.claim(1);
    assert_eq!(s.try_claim(1).err().map(|e| e.index()), Some(1));
    *a += 10;
    let b = s.claim(2);
    assert_eq!(*b, 3);
    drop(a);
    assert_eq!(*s.claim(1), 12);
}

/// A run claims every element, and a conflict inside it releases the ones
/// already taken before panicking.
#[test]
fn a_refused_run_releases_what_it_took() {
    let mut v = [0; 4];
    let mut t = ClaimTable::new(4);
    let s = SplitMut::new(&mut v, &mut t);
    let held = s.claim(2);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _run = s.claim_run(0..4);
    }));
    assert!(r.is_err());
    drop(s.claim(0));
    drop(held);
    let mut run = s.claim_run(0..4);
    run[3] = 7;
    drop(run);
    assert_eq!(*s.claim(3), 7);
}

/// Views share reads, exclude writes, find their own claims, and upgrade
/// a sole read.
#[test]
fn views_share_reads_and_exclude_writes() {
    let mut v = [0u8; 8];
    let mut t = ClaimTable::new(4);
    let s = SplitRw::new(&mut v, 2, &mut t);
    let (h1, h2) = (ClaimBuffer::new(4), ClaimBuffer::new(4));
    let mut a = s.view(&h1);
    let b = s.view(&h2);
    assert_eq!(a.get(0).len(), 2);
    assert_eq!(b.get(1), &[0, 0]);
    // Both read 1: neither may write it.
    let _ = a.get(1);
    assert!(a.try_get_mut(1).is_err());
    // `a` alone reads 0: upgrade.
    a.get_mut(0)[0] = 5;
    assert!(b.try_get(0).is_err());
    drop(a);
    assert_eq!(b.get(0), &[5, 0]);
}

/// One `ClaimBuffer` backs one live view at a time.
#[test]
#[should_panic(expected = "already in use")]
fn a_held_list_backs_one_view_at_a_time() {
    let mut v = [0u8; 2];
    let mut t = ClaimTable::new(2);
    let s = SplitRw::new(&mut v, 1, &mut t);
    let h = ClaimBuffer::new(2);
    let mut a = s.view(&h);
    let _x = a.get_mut(0);
    let mut b = s.view(&h);
    let _y = b.get_mut(0);
}

/// `split` hands out disjoint chunks and refuses an aliasing request.
#[test]
#[should_panic(expected = "written and also borrowed")]
fn split_refuses_a_write_that_aliases() {
    let mut v = [0u8; 4];
    let mut t = ClaimTable::new(4);
    let s = SplitRw::new(&mut v, 1, &mut t);
    let h = ClaimBuffer::new(4);
    let mut view = s.view(&h);
    view.split(
        &[ChunkRequest::write(1, ()), ChunkRequest::read(1, ())],
        |(), _| {},
    );
}

/// Reads of one chunk share it; a write after a read of the same chunk is
/// refused before it makes a second reference.
#[test]
fn split_shares_reads_and_refuses_a_write_after_a_read() {
    let mut v = [0u8; 2];
    let mut t = ClaimTable::new(2);
    let s = SplitRw::new(&mut v, 1, &mut t);
    let h = ClaimBuffer::new(2);
    let mut view = s.view(&h);
    let mut reads = 0;
    view.split(
        &[ChunkRequest::read(0, ()), ChunkRequest::read(0, ())],
        |(), c| {
            assert!(matches!(c, Chunk::Read(_)));
            reads += 1;
        },
    );
    assert_eq!(reads, 2);
    let mut writes = 0;
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        view.split(
            &[ChunkRequest::read(0, ()), ChunkRequest::write(0, ())],
            |(), c| {
                if matches!(c, Chunk::Write(_)) {
                    writes += 1;
                }
            },
        );
    }));
    assert!(r.is_err());
    assert_eq!(writes, 0, "no chunk is handed out as `&mut` and `&`");
}

/// Requests out of chunk order are refused.
#[test]
#[should_panic(expected = "not sorted")]
fn split_refuses_unsorted_requests() {
    let mut v = [0u8; 2];
    let mut t = ClaimTable::new(2);
    let s = SplitRw::new(&mut v, 1, &mut t);
    let h = ClaimBuffer::new(2);
    let mut view = s.view(&h);
    view.split(
        &[ChunkRequest::read(1, ()), ChunkRequest::read(0, ())],
        |(), _| {},
    );
}

/// A full `ClaimBuffer` refuses a claim before taking it, so the panic leaves
/// no claim behind with no entry to release it.
#[test]
fn a_full_held_leaves_no_claim_behind() {
    let mut v = [0u8; 2];
    let mut t = ClaimTable::new(2);
    let s = SplitRw::new(&mut v, 1, &mut t);
    let h = ClaimBuffer::new(1);
    let mut view = s.view(&h);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        view.split(
            &[ChunkRequest::read(0, ()), ChunkRequest::read(1, ())],
            |(), _| {},
        );
    }));
    assert!(r.is_err(), "the second claim does not fit");
    drop(view);
    let mut view = s.view(&h);
    assert_eq!(view.try_get_mut(1).map(|c| c.len()), Ok(1));
}

/// The same for a write: a full `ClaimBuffer` refuses an exclusive claim before
/// taking it.
#[test]
fn a_full_held_leaves_no_write_claim_behind() {
    let mut v = [0u8; 2];
    let mut t = ClaimTable::new(2);
    let s = SplitRw::new(&mut v, 1, &mut t);
    let h = ClaimBuffer::new(1);
    let mut view = s.view(&h);
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        view.split(
            &[ChunkRequest::write(0, ()), ChunkRequest::write(1, ())],
            |(), _| {},
        );
    }));
    assert!(r.is_err(), "the second claim does not fit");
    drop(view);
    let mut view = s.view(&h);
    assert_eq!(view.try_get_mut(1).map(|c| c.len()), Ok(1));
}

/// `split`'s reads and writes land on the right chunks.
#[test]
fn split_hands_each_request_its_chunk() {
    let mut v = [0u8, 1, 2, 3];
    let mut t = ClaimTable::new(4);
    let s = SplitRw::new(&mut v, 1, &mut t);
    let h = ClaimBuffer::new(4);
    let mut view = s.view(&h);
    let mut seen = [0u8; 2];
    view.split(
        &[
            ChunkRequest::read(0, 0),
            ChunkRequest::write(2, 1),
            ChunkRequest::read(3, 1),
        ],
        |k, c| match c {
            Chunk::Read(c) => seen[k] = c[0],
            Chunk::Write(c) => c[0] = 9,
        },
    );
    assert_eq!(seen, [0, 3]);
    drop(view);
    assert_eq!(v, [0, 1, 9, 3]);
}
