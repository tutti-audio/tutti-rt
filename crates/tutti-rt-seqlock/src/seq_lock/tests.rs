use super::*;

/// Nothing before the first write; afterwards, the last write's value.
#[test]
fn a_read_returns_the_last_write() {
    let mut writer = SeqLockWriter::<[u64; 3]>::new();
    let cell = writer.reader();
    assert_eq!(cell.read(), None);
    assert_eq!(writer.last(), None);
    writer.write([1, 2, 3]);
    assert_eq!(cell.read(), Some([1, 2, 3]));
    writer.write([4, 5, 6]);
    assert_eq!(cell.read(), Some([4, 5, 6]));
    assert_eq!(cell.read(), Some([4, 5, 6]), "a read takes nothing");
    assert_eq!(writer.last(), Some([4, 5, 6]));
}

/// A `T` whose size is not a whole number of words round-trips every
/// byte, through a last word it fills only partly, and a one-byte and a
/// zero-sized `T` work too.
#[test]
fn a_value_short_of_a_whole_word_round_trips() {
    let value: [u8; 13] = std::array::from_fn(|i| 0xA0 | i as u8);
    let mut writer = SeqLockWriter::<[u8; 13]>::new();
    let reader = writer.reader();
    assert_eq!(reader.cell.words.len(), 2, "two words");
    writer.write(value);
    assert_eq!(reader.read(), Some(value));
    // The padding is zero: the last word holds bytes 8..13 and nothing
    // else, so a stale tail never leaks between writes.
    let tail = reader.cell.words[1].load(Ordering::Relaxed).to_ne_bytes();
    assert_eq!(tail[..5], value[8..]);
    assert_eq!(tail[5..], [0; 3]);

    let mut byte = SeqLockWriter::<u8>::new();
    byte.write(0xFE);
    assert_eq!(byte.reader().read(), Some(0xFE));

    let mut unit = SeqLockWriter::<()>::new();
    assert_eq!(unit.reader().read(), None);
    unit.write(());
    assert_eq!(unit.reader().read(), Some(()));
}

/// A cell whose write never completes (a writer preempted mid-write) reads
/// `None` after the fixed attempts and `Torn` on one attempt, never `Unwritten`;
/// a cell never written reads `None` and is `Unwritten` on one attempt.
#[test]
fn a_read_tells_never_written_from_contended_by_its_attempt() {
    let mut writer = SeqLockWriter::<u64>::new();
    let reader = writer.reader();
    assert_eq!(reader.read(), None);
    assert_eq!(reader.read_once(), Attempt::Unwritten);
    writer.write(7);
    // What a write leaves between its busy mark and its closing store.
    reader.cell.seq.write_begin();
    assert_eq!(reader.read(), None, "every copy overlapped the write");
    assert_eq!(reader.read_once(), Attempt::Torn);
    reader.cell.seq.write_end(1);
    assert_eq!(reader.read(), Some(7), "stable again");
}

/// A concurrent reader never accepts a copy mixing two writes. Every
/// write stores one value in all elements, so a mix shows as unequal
/// elements. A stress run, not a proof: the proof is the loom model.
#[test]
#[cfg_attr(miri, ignore = "a threaded stress run; the loom model covers it")]
fn a_concurrent_reader_never_sees_a_mixed_copy() {
    use std::sync::atomic::AtomicBool;

    let mut writer = SeqLockWriter::<[u64; 8]>::new();
    let stop = Arc::new(AtomicBool::new(false));
    let reader = {
        let cell = writer.reader();
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            let mut mixed = 0usize;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                if let Some(w) = cell.read()
                    && w.iter().any(|&x| x != w[0])
                {
                    mixed += 1;
                }
            }
            mixed
        })
    };
    for i in 1..=200_000u64 {
        writer.write([i; 8]);
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(reader.join().unwrap(), 0, "a reader accepted a mixed copy");
}

/// `read_once` returns the sequence of the last write, the same until the
/// next write and greater after it; `Unwritten` before the first write; `Torn`
/// while a write is in progress, never a retry.
#[test]
fn a_read_once_returns_a_sequence_unique_per_write() {
    let mut writer = SeqLockWriter::<u64>::new();
    let reader = writer.reader();
    assert_eq!(reader.read_once(), Attempt::Unwritten, "never written");
    writer.write(7);
    let Attempt::Stable(first, value) = reader.read_once() else {
        panic!("a completed write");
    };
    assert_eq!(value, 7);
    assert_eq!(
        reader.read_once(),
        Attempt::Stable(first, 7),
        "the same until a write"
    );
    writer.write(7);
    let Attempt::Stable(second, _) = reader.read_once() else {
        panic!("a completed write");
    };
    assert!(
        second > first,
        "a rewrite of the same value is a new sequence"
    );
    // What a write leaves between its busy mark and its closing store.
    reader.cell.seq.write_begin();
    assert_eq!(reader.read_once(), Attempt::Torn, "a write in progress");
    reader.cell.seq.write_end(second);
    assert_eq!(
        reader.read_once(),
        Attempt::Stable(second, 7),
        "stable again"
    );
}
