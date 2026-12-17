//! A `loom` model of [`SeqLockWriter`] and [`SeqLockReader`]: the shipped code, whose atomics and fences
//! are loom's under the flag (see `src/seq_lock.rs`'s `sync` module).
//!
//! ```text
//! cargo test -p tutti-rt-seqlock --release --test seq_lock_loom   # with the loom cfg flag set
//! ```
//!
//! The value is a `[u32; 3]`: twelve bytes, so two words, the second only
//! half used, and the model covers the padding too. Each write stores one
//! number in every element, so a copy mixing two writes shows as unequal
//! elements. It asserts, over every interleaving of one writer and one
//! reader, with the writer on either thread:
//!
//! - **no mixed copy**: a `read` returns `None` (never written, or every
//!   copy overlapped a write) or the value of one write, never bytes of two;
//! - **no going back**: two `read_once`s in program order never return an older
//!   write after a newer one, nor "never written" after a write;
//! - **the last write is read**, on the first copy, once the writer is done;
//! - **a `read_once` is one whole write or not stable**, and its sequence is the
//!   write's own: write `i` is sequence `i`.

#![cfg(loom)]

use loom::thread;
use tutti_rt_seqlock::{Attempt, SeqLockReader, SeqLockWriter};

type Value = [u32; 3];

/// The writes, in order. Elements are the write's index, so 0 is "never
/// written".
const WRITES: [u32; 2] = [1, 2];

/// What one `read_once` saw.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Seen {
    Unwritten,
    Torn,
    Write(u32),
}

/// What an attempt returned, or a panic on a mixed copy.
fn which(attempt: Attempt<Value>) -> Seen {
    match attempt {
        Attempt::Unwritten => Seen::Unwritten,
        Attempt::Torn => Seen::Torn,
        Attempt::Stable(seq, [a, b, c]) if a == b && b == c && WRITES.contains(&a) => {
            assert_eq!(seq, u64::from(a), "the sequence is the write's own");
            Seen::Write(a)
        }
        // Unequal elements, or elements no write stored.
        Attempt::Stable(_, value) => panic!("a mixed copy: {value:?}"),
    }
}

/// Two attempts in program order: the second never older than the first, and
/// never "never written" after a write or a write in flight.
fn two_reads(reader: &SeqLockReader<Value>) {
    let first = which(reader.read_once());
    let second = which(reader.read_once());
    match (first, second) {
        (Seen::Write(a), Seen::Write(b)) => {
            assert!(b >= a, "a read went back from {a} to {b}");
        }
        (Seen::Write(_) | Seen::Torn, Seen::Unwritten) => {
            panic!("\"never written\" after {first:?}");
        }
        // A `Torn` is an attempt that lost to a write, not an older write.
        _ => {}
    }
}

/// `read` is `None` or the value of one whole write, never bytes of two.
fn read_is_none_or_one_write(reader: &SeqLockReader<Value>) {
    match reader.read() {
        None => {}
        Some([a, b, c]) => {
            assert!(
                a == b && b == c && WRITES.contains(&a),
                "a mixed copy: {:?}",
                [a, b, c]
            );
        }
    }
}

// Both placements of the writer are modelled. The first writer loaded the
// sequence before storing it, and loom 0.7 keeps one `last_access` per
// atomic: a thread that loads an atomic and then stores to it (or RMWs it)
// makes its own load the last access, so another thread's earlier load of
// that atomic drops out of the race check and loom never schedules the other
// order. A spawned thread doing `load` then `store`, against a main thread
// doing one `load`, runs one execution; with the roles swapped, six. With
// that writer spawned, this model ran once and every weakened ordering passed.
// The writer only stores (it keeps its own sequence), so either
// placement explores; both run, so a writer that loads again cannot hide
// behind one of them. (The same limit under-explores `job_gate`,
// `arc-lend`'s `two_publishers_and_a_reader` and several `pos_ring` models
// by 4 to 24%.)

/// The writer on the main thread, the reader spawned.
#[test]
fn a_spawned_reader_never_sees_a_mixed_or_older_copy() {
    loom::model(|| {
        let mut writer = SeqLockWriter::<Value>::new();
        let reader = writer.reader();
        let handle = {
            let reader = reader.clone();
            thread::spawn(move || two_reads(&reader))
        };
        for w in WRITES {
            writer.write([w, w, w]);
        }
        handle.join().unwrap();
        assert_eq!(reader.read(), Some([2; 3]), "the last write is read");
    });
}

/// The writer spawned, the reader on the main thread.
#[test]
fn a_reader_beside_a_spawned_writer_never_sees_a_mixed_or_older_copy() {
    loom::model(|| {
        let mut writer = SeqLockWriter::<Value>::new();
        let reader = writer.reader();
        let handle = thread::spawn(move || {
            for w in WRITES {
                writer.write([w, w, w]);
            }
        });
        two_reads(&reader);
        handle.join().unwrap();
        assert_eq!(reader.read(), Some([2; 3]), "the last write is read");
    });
}

/// `read` against two writes, the writer on the main thread: `None` or one
/// whole write.
#[test]
fn a_read_is_none_or_one_whole_write() {
    loom::model(|| {
        let mut writer = SeqLockWriter::<Value>::new();
        let reader = writer.reader();
        let handle = {
            let reader = reader.clone();
            thread::spawn(move || read_is_none_or_one_write(&reader))
        };
        for w in WRITES {
            writer.write([w, w, w]);
        }
        handle.join().unwrap();
        assert_eq!(reader.read(), Some([2; 3]), "the last write is read");
    });
}

/// One `read_once` against two writes: not stable, or exactly one whole write
/// whose sequence is its own.
#[test]
fn a_read_once_is_unstable_or_one_whole_write_with_its_own_sequence() {
    loom::model(|| {
        let mut writer = SeqLockWriter::<Value>::new();
        let reader = writer.reader();
        let handle = {
            let reader = reader.clone();
            thread::spawn(move || match reader.read_once() {
                Attempt::Unwritten | Attempt::Torn => {}
                Attempt::Stable(seq, [a, b, c]) => {
                    assert!(a == b && b == c, "a mixed copy: {:?}", [a, b, c]);
                    assert!(WRITES.contains(&a), "a value no write stored: {a}");
                    assert_eq!(seq, u64::from(a), "the sequence is the write's own");
                }
            })
        };
        for w in WRITES {
            writer.write([w, w, w]);
        }
        handle.join().unwrap();
        assert_eq!(
            reader.read_once(),
            Attempt::Stable(2, [2; 3]),
            "the last write is read"
        );
    });
}
