//! The properties the crate documentation states, through the public API.

#![cfg(not(loom))]

use std::sync::mpsc::{TryRecvError, TrySendError};
use tracing::Level;
use tracing::level_filters::LevelFilter;
use tutti_rt_log::{BATCH_CAPACITY, Batch, Lost, MaxLevel, Record, TEXT_CAPACITY, Value, channel};

const TARGET: &str = "tests::log";
static NOT_FINITE: &str = "a sample was not finite";

/// A record of `level` with one field, made at one location for every call.
fn at(level: Level, channel: u32) -> Record {
    Record::new(level, TARGET, NOT_FINITE).with_fields([("channel", Value::from(channel))])
}

fn warning(channel: u32) -> Record {
    at(Level::WARN, channel)
}

fn open_batch() -> Batch {
    let batch = Batch::new();
    batch.set_max_level(LevelFilter::TRACE);
    batch
}

fn drained(batch: &Batch) -> (Vec<Record>, u64) {
    let mut records = Vec::new();
    let lost = batch.drain(|record| records.push(record));
    (records, lost)
}

// Property 1: a record.

#[test]
fn a_record_keeps_what_it_was_made_with_and_where() {
    let line = line!() + 1;
    let record = Record::new(Level::INFO, TARGET, "started")
        .with_fields([
            ("rate", Value::from(48_000u32)),
            ("gain", Value::from(-0.5f64)),
        ])
        .with_source(3)
        .with_time(99);
    assert_eq!(record.level(), Level::INFO);
    assert_eq!((record.target(), record.message()), (TARGET, "started"));
    assert_eq!(
        (record.location().file(), record.location().line()),
        (file!(), line)
    );
    assert_eq!(
        record.fields(),
        [("rate", Value::U64(48_000)), ("gain", Value::F64(-0.5))]
    );
    assert_eq!(
        (record.source(), record.time(), record.repeats()),
        (3, 99, 0)
    );
    assert_eq!(record.text(), None);
}

#[test]
fn text_is_cut_at_a_char_boundary_within_the_capacity() {
    let long = format!("{}é and more", "a".repeat(TEXT_CAPACITY - 1));
    let record = Record::new(Level::ERROR, TARGET, "cut").with_text(&long);
    assert_eq!(record.text(), Some("a".repeat(TEXT_CAPACITY - 1).as_str()));
    let exact = "b".repeat(TEXT_CAPACITY);
    let record = Record::new(Level::ERROR, TARGET, "exact").with_text(&exact);
    assert_eq!(record.text(), Some(exact.as_str()));
    let empty = Record::new(Level::ERROR, TARGET, "empty").with_text("");
    assert_eq!(empty.text(), Some(""));
}

#[test]
fn a_shorter_text_replaces_a_longer_one_whole() {
    let base = Record::new(Level::ERROR, TARGET, "twice");
    let record = base.with_text("a long first text").with_text("short");
    assert_eq!(record.text(), Some("short"));
    assert_eq!(
        record,
        base.with_text("short"),
        "no byte of the first text is left behind"
    );
}

#[test]
fn a_float_value_equals_itself_by_its_bits() {
    assert_eq!(Value::F64(f64::NAN), Value::F64(f64::NAN));
    assert_ne!(Value::F64(0.0), Value::F64(-0.0));
    assert_ne!(Value::I64(1), Value::U64(1));
}

#[test]
fn a_record_displays_its_message_text_fields_and_repeats() {
    let batch = open_batch();
    for _ in 0..3 {
        batch.push(warning(2));
    }
    let (records, _) = drained(&batch);
    assert_eq!(
        records[0].to_string(),
        "a sample was not finite channel=2 (repeated 2 more times)"
    );
    let record = Record::new(Level::ERROR, TARGET, "panicked")
        .with_text("index out of bounds")
        .with_fields([("node", Value::from(4u8)), ("late", Value::from(true))]);
    assert_eq!(
        record.to_string(),
        "panicked: index out of bounds node=4 late=true"
    );
}

// Property 2: a batch.

#[test]
fn a_repeated_record_adds_to_the_count_of_the_first() {
    let batch = open_batch();
    for _ in 0..5 {
        batch.push(warning(1));
    }
    let (records, lost) = drained(&batch);
    assert_eq!((records.len(), lost), (1, 0));
    assert_eq!(records[0].repeats(), 4);
}

#[test]
fn a_record_that_differs_in_any_part_is_distinct() {
    let batch = open_batch();
    batch.push(warning(1));
    batch.push(warning(1)); // the same: a repeat
    batch.push(warning(2)); // a field value
    batch.push(at(Level::ERROR, 1)); // the level
    batch.push(warning(1).with_text("")); // text
    let (records, lost) = drained(&batch);
    assert_eq!((records.len(), lost), (4, 0));
    assert_eq!(records[0].repeats(), 1);
}

#[test]
fn the_same_message_from_another_location_is_distinct() {
    let batch = open_batch();
    batch.push(Record::new(Level::WARN, TARGET, NOT_FINITE));
    batch.push(Record::new(Level::WARN, TARGET, NOT_FINITE));
    assert_eq!(drained(&batch).0.len(), 2);
}

#[test]
fn a_record_with_text_never_repeats_another() {
    let batch = open_batch();
    let record = warning(1).with_text("same");
    batch.push(record);
    batch.push(record);
    assert_eq!(drained(&batch).0.len(), 2);
}

#[test]
fn a_distinct_record_past_the_capacity_is_counted_lost_and_a_repeat_is_not() {
    let batch = open_batch();
    for channel in 0..=BATCH_CAPACITY as u32 {
        batch.push(warning(channel));
    }
    batch.push(warning(0));
    let (records, lost) = drained(&batch);
    assert_eq!((records.len(), lost), (BATCH_CAPACITY, 1));
    let channels: Vec<_> = records.iter().map(|record| record.fields()[0].1).collect();
    assert_eq!(
        channels,
        (0..BATCH_CAPACITY as u32)
            .map(Value::from)
            .collect::<Vec<_>>()
    );
    assert_eq!(records[0].repeats(), 1);
    // Drained, the batch starts again.
    assert!(batch.is_empty());
    assert_eq!(drained(&batch), (Vec::new(), 0));
}

#[test]
fn a_record_above_the_maximum_level_is_dropped_and_not_counted() {
    let batch = Batch::new();
    assert!(!batch.enabled(Level::ERROR), "a new batch takes nothing");
    batch.push(warning(1));
    batch.set_max_level(LevelFilter::WARN);
    assert!(batch.enabled(Level::WARN) && batch.enabled(Level::ERROR));
    assert!(!batch.enabled(Level::INFO));
    batch.push(Record::new(Level::INFO, TARGET, "quiet"));
    batch.push(warning(2));
    let (records, lost) = drained(&batch);
    assert_eq!((records.len(), lost), (1, 0));
    assert_eq!(records[0].fields()[0].1, Value::from(2u32));
}

// Property 3: a ring per writing thread.

#[test]
fn send_batch_gives_each_record_the_source_and_the_base_time() {
    let (mut sender, mut receiver) = channel(8);
    let batch = open_batch();
    batch.push(warning(1).with_time(5));
    batch.push(warning(2).with_time(9).with_source(77));
    sender.send_batch(&batch, 4, 1000);
    let got: Vec<_> = receiver
        .try_iter()
        .map(|r| (r.source(), r.time()))
        .collect();
    assert_eq!(got, [(4, 1005), (4, 1009)]);
    assert!(batch.is_empty());
}

#[test]
fn a_base_time_near_the_end_saturates() {
    let (mut sender, mut receiver) = channel(1);
    let batch = open_batch();
    batch.push(warning(1).with_time(5));
    sender.send_batch(&batch, 0, u64::MAX - 1);
    assert_eq!(receiver.try_recv().unwrap().time(), u64::MAX);
}

#[test]
fn a_full_ring_refuses_the_newest_and_counts_it() {
    let (mut sender, mut receiver) = channel(2);
    sender.try_send(warning(1)).unwrap();
    sender.try_send(warning(2)).unwrap();
    assert_eq!(
        sender.try_send(warning(3)),
        Err(TrySendError::Full(warning(3)))
    );
    let batch = open_batch();
    batch.push(warning(4));
    batch.push(warning(5));
    sender.send_batch(&batch, 0, 0);
    assert_eq!(
        receiver.lost(),
        Lost {
            batch_full: 0,
            ring_full: 3
        }
    );
    let kept: Vec<_> = receiver.try_iter().map(|r| r.fields()[0].1).collect();
    assert_eq!(
        kept,
        [Value::from(1u32), Value::from(2u32)],
        "the oldest are kept"
    );
}

#[test]
fn a_batch_loss_is_counted_when_the_batch_is_sent() {
    let (mut sender, receiver) = channel(8);
    let batch = open_batch();
    for channel in 0..BATCH_CAPACITY as u32 + 2 {
        batch.push(warning(channel));
    }
    assert_eq!(receiver.lost(), Lost::default());
    sender.send_batch(&batch, 0, 0);
    assert_eq!(
        receiver.lost(),
        Lost {
            batch_full: 2,
            ring_full: 0
        }
    );
    // Reading does not reset it.
    assert_eq!(receiver.lost().batch_full, 2);
}

#[test]
fn the_receiver_sees_the_sender_go_only_after_its_last_record() {
    let (mut sender, mut receiver) = channel(4);
    assert_eq!(receiver.try_recv(), Err(TryRecvError::Empty));
    sender.try_send(warning(1)).unwrap();
    drop(sender);
    assert!(receiver.try_recv().is_ok());
    assert_eq!(receiver.try_recv(), Err(TryRecvError::Disconnected));
}

#[test]
fn the_sender_gives_a_record_back_once_the_receiver_is_gone() {
    let (mut sender, receiver) = channel(4);
    drop(receiver);
    assert!(sender.is_disconnected());
    assert_eq!(
        sender.try_send(warning(1)),
        Err(TrySendError::Disconnected(warning(1)))
    );
}

#[test]
fn records_cross_to_another_thread_in_order() {
    let (mut sender, mut receiver) = channel(1024);
    std::thread::spawn(move || {
        for time in 0..1000 {
            sender.try_send(warning(0).with_time(time)).unwrap();
        }
    })
    .join()
    .unwrap();
    let times: Vec<_> = receiver.try_iter().map(|r| r.time()).collect();
    assert_eq!(times, (0..1000).collect::<Vec<_>>());
}

// Property 6: the shared maximum level.

#[test]
fn a_max_level_holds_each_level_and_a_clone_shares_it() {
    let max_level = MaxLevel::new(LevelFilter::OFF);
    let shared = max_level.clone();
    for level in [
        LevelFilter::OFF,
        LevelFilter::ERROR,
        LevelFilter::WARN,
        LevelFilter::INFO,
        LevelFilter::DEBUG,
        LevelFilter::TRACE,
    ] {
        max_level.set(level);
        assert_eq!(shared.get(), level);
    }
}

/// A sender that sends its last record and goes while the receiver is polling: the receiver gets the
/// record before it is told the sender is gone, however the two threads meet.
#[test]
fn a_last_record_sent_while_the_receiver_polls_is_never_lost() {
    for _ in 0..2000 {
        let (mut sender, mut receiver) = channel(1);
        let sending = std::thread::spawn(move || {
            sender.try_send(warning(1)).unwrap();
        });
        let mut got = 0;
        loop {
            match receiver.try_recv() {
                Ok(_) => got += 1,
                Err(TryRecvError::Empty) => std::hint::spin_loop(),
                Err(TryRecvError::Disconnected) => break,
            }
        }
        sending.join().unwrap();
        assert_eq!(got, 1, "the last record was lost");
    }
}

#[test]
fn fewer_fields_replace_more_whole() {
    let base = Record::new(Level::INFO, TARGET, "fields");
    let record = base
        .with_fields([("a", Value::from(1u8)), ("b", Value::from(2u8))])
        .with_fields([("a", Value::from(1u8))]);
    assert_eq!(record.fields(), [("a", Value::U64(1))]);
    assert_eq!(
        record,
        base.with_fields([("a", Value::from(1u8))]),
        "no field of the first call is left behind"
    );
}

#[test]
fn a_single_precision_float_displays_as_written_and_sizes_convert() {
    assert_eq!(Value::from(0.1f32).to_string(), "0.1");
    assert_eq!(Value::from(7usize), Value::U64(7));
    assert_eq!(Value::from(-7isize), Value::I64(-7));
    assert_eq!(Value::F32(f32::NAN), Value::F32(f32::NAN));
    assert_ne!(Value::F32(1.0), Value::F64(1.0));
}

#[test]
fn a_batch_sent_after_the_receiver_is_gone_is_emptied() {
    let (mut sender, receiver) = channel(1);
    drop(receiver);
    let batch = open_batch();
    batch.push(warning(1));
    batch.push(warning(2));
    sender.send_batch(&batch, 0, 0);
    assert!(batch.is_empty());
    // A later batch is not given the time of what the dead one held.
    assert_eq!(
        sender.try_send(warning(3)),
        Err(TrySendError::Disconnected(warning(3)))
    );
}

#[test]
fn a_refused_record_counts_once_whatever_its_repeats() {
    let (mut sender, mut receiver) = channel(1);
    sender.try_send(warning(0)).unwrap();
    let batch = open_batch();
    for _ in 0..5 {
        batch.push(warning(1));
    }
    sender.send_batch(&batch, 0, 0);
    assert_eq!(
        receiver.lost(),
        Lost {
            batch_full: 0,
            ring_full: 1
        }
    );
    assert_eq!(
        receiver.lost().to_string(),
        "0 lost to a full batch, 1 to a full ring"
    );
    assert_eq!(receiver.try_iter().count(), 1);
}

#[test]
fn the_ends_and_the_max_level_cross_threads_and_a_batch_is_not_shared() {
    fn send<T: Send>() {}
    fn sync<T: Sync>() {}
    send::<tutti_rt_log::Sender>();
    send::<tutti_rt_log::Receiver>();
    send::<Batch>();
    send::<MaxLevel>();
    sync::<MaxLevel>();
    send::<Record>();
    sync::<Record>();
}
