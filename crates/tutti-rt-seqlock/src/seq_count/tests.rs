use super::*;

/// Nothing published reads as unwritten, a begun write as busy, and a publish
/// names its sequence.
#[test]
fn read_begin_follows_write_begin_and_write_end() {
    let seq = SeqCount::new();
    assert_eq!(seq.read_begin(), SeqState::Unwritten);
    seq.write_begin();
    assert_eq!(seq.read_begin(), SeqState::Busy);
    seq.write_end(1);
    assert_eq!(seq.read_begin(), SeqState::Published(1));
    seq.write_begin();
    assert_eq!(seq.read_begin(), SeqState::Busy, "a rewrite is busy again");
    seq.write_end(2);
    assert_eq!(seq.read_begin(), SeqState::Published(2));
}

/// A busy block names no sequence: `sequence` reads 0 for it, so a peer asking
/// for `u64::MAX` never matches mid-write, and `write_end` after it names its block.
#[test]
fn a_busy_slot_names_no_block() {
    let seq = SeqCount::new();
    assert_eq!(seq.sequence(), 0, "unwritten");
    seq.write_begin();
    assert_eq!(seq.sequence(), 0, "busy reads as 0, not u64::MAX");
    seq.write_end(7);
    assert_eq!(seq.sequence(), 7);
}

/// `read_retry` is false for the sequence the word holds and true for any other.
#[test]
fn read_retry_is_false_for_the_published_sequence_only() {
    let seq = SeqCount::new();
    seq.write_begin();
    seq.write_end(3);
    assert!(!seq.read_retry(3));
    assert!(seq.read_retry(2));
    seq.write_begin();
    assert!(seq.read_retry(3), "a rewrite in flight");
}

/// The unwritten and busy words are never a sequence: `write_end` refuses them and
/// `read_retry` always asks to retry, in any state of the word.
#[test]
fn zero_and_the_busy_mark_are_never_a_sequence() {
    let seq = SeqCount::new();
    assert!(seq.read_retry(0), "unwritten is no published block");
    seq.write_begin();
    assert!(seq.read_retry(u64::MAX), "busy is no published block");
    for bad in [0, u64::MAX] {
        let refused = std::panic::catch_unwind(|| SeqCount::new().write_end(bad));
        assert!(refused.is_err(), "write_end({bad}) was accepted");
    }
}
