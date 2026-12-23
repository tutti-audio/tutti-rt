//! The properties the crate documentation states, through the public API.

#![cfg(not(loom))]

use std::sync::mpsc::{TryRecvError, TrySendError};
use tutti_rt_log::{
    BATCH_CAPACITY, Level, LevelFilter, Lost, MaxLevel, Record, TEXT_CAPACITY, Value, channel,
    enabled, log, max_level, set_max_level,
};
use tutti_rt_log::{Sender, TrySendTextError};

const TARGET: &str = "tests::log";
static NOT_FINITE: &str = "a sample was not finite";

/// A record of `level` with one field, made at one location for every call.
fn at(level: Level, channel: u32) -> Record {
    Record::new(level, TARGET, NOT_FINITE).with_fields([("channel", Value::from(channel))])
}

fn warning(channel: u32) -> Record {
    at(Level::WARN, channel)
}

/// Lets every level through on this thread.
fn open() {
    set_max_level(LevelFilter::TRACE);
}

/// What this thread holds, flushed into a ring of its own, and how many records it lost.
fn drained() -> (Vec<Record>, u64) {
    let (sender, receiver) = channel(BATCH_CAPACITY);
    sender.flush(0, 0);
    let lost = receiver.lost();
    assert_eq!(lost.ring_full, 0);
    (receiver.try_iter().collect(), lost.batch_full)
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
    assert_eq!(record.severity(), Level::INFO);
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
    open();
    for _ in 0..3 {
        log(warning(2));
    }
    let (records, _) = drained();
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

// Property 3: each thread holds its own records.

#[test]
fn a_repeated_record_adds_to_the_count_of_the_first() {
    open();
    for _ in 0..5 {
        log(warning(1));
    }
    let (records, lost) = drained();
    assert_eq!((records.len(), lost), (1, 0));
    assert_eq!(records[0].repeats(), 4);
}

#[test]
fn a_record_that_differs_in_any_part_is_distinct() {
    open();
    log(warning(1));
    log(warning(1)); // the same: a repeat
    log(warning(2)); // a field value
    log(at(Level::ERROR, 1)); // the level
    log(warning(1).with_text("")); // text
    let (records, lost) = drained();
    assert_eq!((records.len(), lost), (4, 0));
    assert_eq!(records[0].repeats(), 1);
}

#[test]
fn the_same_message_from_another_location_is_distinct() {
    open();
    log(Record::new(Level::WARN, TARGET, NOT_FINITE));
    log(Record::new(Level::WARN, TARGET, NOT_FINITE));
    assert_eq!(drained().0.len(), 2);
}

#[test]
fn a_record_with_text_never_repeats_another() {
    open();
    let record = warning(1).with_text("same");
    log(record);
    log(record);
    assert_eq!(drained().0.len(), 2);
}

#[test]
fn a_distinct_record_past_the_capacity_is_counted_lost_and_a_repeat_is_not() {
    open();
    for channel in 0..=BATCH_CAPACITY as u32 {
        log(warning(channel));
    }
    log(warning(0));
    let (records, lost) = drained();
    assert_eq!((records.len(), lost), (BATCH_CAPACITY, 1));
    let channels: Vec<_> = records.iter().map(|record| record.fields()[0].1).collect();
    assert_eq!(
        channels,
        (0..BATCH_CAPACITY as u32)
            .map(Value::from)
            .collect::<Vec<_>>()
    );
    assert_eq!(records[0].repeats(), 1);
    // Flushed, the thread starts again.
    assert_eq!(drained(), (Vec::new(), 0));
}

#[test]
fn a_record_above_the_threads_level_is_dropped_and_not_counted() {
    assert_eq!(
        max_level(),
        LevelFilter::OFF,
        "a thread starts logging nothing"
    );
    assert!(!enabled(Level::ERROR));
    log(warning(1));
    set_max_level(LevelFilter::WARN);
    assert!(enabled(Level::WARN) && enabled(Level::ERROR));
    assert!(!enabled(Level::INFO));
    log(Record::new(Level::INFO, TARGET, "quiet"));
    log(warning(2));
    let (records, lost) = drained();
    assert_eq!((records.len(), lost), (1, 0));
    assert_eq!(records[0].fields()[0].1, Value::from(2u32));
}

// Property 5: a ring per logging thread.

#[test]
fn flush_gives_each_record_the_source_and_the_base_time() {
    let (sender, receiver) = channel(8);
    open();
    log(warning(1).with_time(5));
    log(warning(2).with_time(9).with_source(77));
    sender.flush(4, 1000);
    let got: Vec<_> = receiver
        .try_iter()
        .map(|r| (r.source(), r.time()))
        .collect();
    assert_eq!(got, [(4, 1005), (4, 1009)]);
    assert_eq!(
        drained(),
        (Vec::new(), 0),
        "the flush took the thread's records"
    );
}

#[test]
fn a_base_time_near_the_end_saturates() {
    let (sender, receiver) = channel(1);
    open();
    log(warning(1).with_time(5));
    sender.flush(0, u64::MAX - 1);
    assert_eq!(receiver.try_recv().unwrap().time(), u64::MAX);
}

#[test]
fn a_full_ring_refuses_the_newest_and_counts_it() {
    let (sender, receiver) = channel(2);
    sender.try_send(warning(1)).unwrap();
    sender.try_send(warning(2)).unwrap();
    assert_eq!(
        sender.try_send(warning(3)),
        Err(TrySendError::Full(warning(3)))
    );
    open();
    log(warning(4));
    log(warning(5));
    sender.flush(0, 0);
    assert_eq!(
        receiver.lost(),
        Lost {
            ring_full: 3,
            ..Lost::default()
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
fn a_loss_past_the_capacity_is_counted_at_the_flush() {
    let (sender, receiver) = channel(8);
    open();
    for channel in 0..BATCH_CAPACITY as u32 + 2 {
        log(warning(channel));
    }
    assert_eq!(receiver.lost(), Lost::default());
    sender.flush(0, 0);
    assert_eq!(
        receiver.lost(),
        Lost {
            batch_full: 2,
            ..Lost::default()
        }
    );
    // Reading does not reset it.
    assert_eq!(receiver.lost().batch_full, 2);
}

#[test]
fn the_receiver_sees_the_sender_go_only_after_its_last_record() {
    let (sender, receiver) = channel(4);
    assert_eq!(receiver.try_recv(), Err(TryRecvError::Empty));
    sender.try_send(warning(1)).unwrap();
    drop(sender);
    assert!(receiver.try_recv().is_ok());
    assert_eq!(receiver.try_recv(), Err(TryRecvError::Disconnected));
}

#[test]
fn the_sender_gives_a_record_back_once_the_receiver_is_gone() {
    let (sender, receiver) = channel(4);
    drop(receiver);
    assert!(sender.is_disconnected());
    assert_eq!(
        sender.try_send(warning(1)),
        Err(TrySendError::Disconnected(warning(1)))
    );
}

#[test]
fn records_cross_to_another_thread_in_order() {
    let (sender, receiver) = channel(1024);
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

// Property 4: the shared maximum level.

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
        let (sender, receiver) = channel(1);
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
fn a_flush_after_the_receiver_is_gone_takes_the_threads_records() {
    let (sender, receiver) = channel(1);
    drop(receiver);
    open();
    log(warning(1));
    log(warning(2));
    sender.flush(0, 0);
    // A later flush does not send what the dead ring's flush took.
    assert_eq!(drained(), (Vec::new(), 0));
    assert_eq!(
        sender.try_send(warning(3)),
        Err(TrySendError::Disconnected(warning(3)))
    );
}

#[test]
fn a_refused_record_counts_once_whatever_its_repeats() {
    let (sender, receiver) = channel(1);
    sender.try_send(warning(0)).unwrap();
    open();
    for _ in 0..5 {
        log(warning(1));
    }
    sender.flush(0, 0);
    assert_eq!(
        receiver.lost(),
        Lost {
            ring_full: 1,
            ..Lost::default()
        }
    );
    assert_eq!(
        receiver.lost().to_string(),
        "0 lost to a full batch, 1 to a full ring, 0 as too long"
    );
    assert_eq!(receiver.try_iter().count(), 1);
}

#[test]
fn the_ends_and_the_max_level_cross_threads() {
    fn send<T: Send>() {}
    fn sync<T: Sync>() {}
    send::<tutti_rt_log::Sender>();
    sync::<tutti_rt_log::Sender>();
    send::<tutti_rt_log::Receiver>();
    send::<MaxLevel>();
    sync::<MaxLevel>();
    send::<Record>();
    sync::<Record>();
}

// Property 1: the macros.

#[test]
fn a_macro_logs_at_its_level_with_the_modules_target_and_its_call_site() {
    open();
    let line = line!() + 1;
    tutti_rt_log::warn!(channel = 2u32, gain = 0.5f32, "a sample was not finite");
    let (records, _) = drained();
    let [record] = records.as_slice() else {
        panic!("one record, got {records:?}");
    };
    assert_eq!(record.severity(), Level::WARN);
    assert_eq!(record.target(), module_path!());
    assert_eq!(record.message(), "a sample was not finite");
    assert_eq!(
        record.fields(),
        [("channel", Value::U64(2)), ("gain", Value::F32(0.5))]
    );
    assert_eq!(
        (record.location().file(), record.location().line()),
        (file!(), line)
    );
}

#[test]
fn each_level_macro_logs_at_its_level_and_a_target_overrides_the_module() {
    open();
    tutti_rt_log::error!(target: "my_synth", "e");
    tutti_rt_log::warn!(target: "my_synth", "w");
    tutti_rt_log::info!("i");
    tutti_rt_log::debug!("d",);
    tutti_rt_log::event!(Level::TRACE, "t");
    let (records, lost) = drained();
    assert_eq!(lost, 1, "five distinct records, one past the capacity");
    let seen: Vec<_> = records
        .iter()
        .map(|r| (r.severity(), r.target(), r.message()))
        .collect();
    assert_eq!(
        seen,
        [
            (Level::ERROR, "my_synth", "e"),
            (Level::WARN, "my_synth", "w"),
            (Level::INFO, module_path!(), "i"),
            (Level::DEBUG, module_path!(), "d"),
        ]
    );
}

#[test]
fn a_macro_in_a_loop_is_one_record_repeated() {
    open();
    for _ in 0..10 {
        tutti_rt_log::warn!("again");
    }
    let (records, _) = drained();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].repeats(), 9);
}

#[test]
fn a_macro_above_the_threads_level_evaluates_no_value() {
    set_max_level(LevelFilter::WARN);
    let made = std::cell::Cell::new(0);
    let costly = || {
        made.set(made.get() + 1);
        1u32
    };
    tutti_rt_log::debug!(value = costly(), "not made");
    assert_eq!(made.get(), 0, "a record above the level is never made");
    tutti_rt_log::warn!(value = costly(), "made");
    assert_eq!(made.get(), 1);
}

#[test]
fn each_thread_holds_its_own_records_and_level() {
    open();
    tutti_rt_log::info!("on the test thread");
    std::thread::spawn(|| {
        assert_eq!(max_level(), LevelFilter::OFF, "a new thread logs nothing");
        tutti_rt_log::error!("dropped");
        set_max_level(LevelFilter::TRACE);
        tutti_rt_log::info!("on the spawned thread");
        let (records, _) = drained();
        let messages: Vec<_> = records.iter().map(Record::message).collect();
        assert_eq!(messages, ["on the spawned thread"]);
    })
    .join()
    .unwrap();
    let (records, _) = drained();
    let messages: Vec<_> = records.iter().map(Record::message).collect();
    assert_eq!(messages, ["on the test thread"]);
}

/// The macros name every path they use, so a caller without the prelude can call them.
#[test]
fn the_macros_build_in_a_module_without_the_prelude() {
    open();
    no_prelude::log_every_level();
    let (records, lost) = drained();
    assert_eq!((records.len(), lost), (4, 2));
}

mod no_prelude {
    #![no_implicit_prelude]

    pub(super) fn log_every_level() {
        ::tutti_rt_log::error!("e");
        ::tutti_rt_log::warn!(a = 1u32, "w");
        ::tutti_rt_log::info!(target: "no_prelude", a = 1u32, b = 2.5f64, "i");
        ::tutti_rt_log::debug!("d");
        ::tutti_rt_log::trace!(a = true, "t");
        ::tutti_rt_log::event!(::tutti_rt_log::Level::WARN, "event");
    }
}

#[test]
fn the_level_expression_is_evaluated_once() {
    open();
    let calls = std::cell::Cell::new(0);
    let level = || {
        calls.set(calls.get() + 1);
        Level::WARN
    };
    tutti_rt_log::event!(level(), "once");
    assert_eq!(calls.get(), 1);
    assert_eq!(drained().0.len(), 1);
}

#[test]
fn a_repeat_is_found_by_content() {
    open();
    // Two equal strings at two addresses, made into records at one location.
    let first: &'static str = String::leak(String::from("built at run time"));
    let second: &'static str = String::leak(String::from("built at run time"));
    assert!(!std::ptr::eq(first, second));
    let made = |message: &'static str| Record::new(Level::INFO, TARGET, message);
    log(made(first));
    log(made(second));
    let (records, _) = drained();
    assert_eq!(
        records.len(),
        1,
        "equal text at another address is a repeat"
    );
    assert_eq!(records[0].repeats(), 1);
}

// Property 2 and 5: a source's own severities and text, sent from any thread.

/// The severities of a plug-in format, which say more than a `Level` can.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Severity {
    Debug,
    Info,
    Warning,
    Error,
    Fatal,
    HostMisbehaving,
    PluginMisbehaving,
    Other(i32),
}

fn foreign<const TEXT: usize>(severity: Severity) -> Record<Severity, TEXT> {
    Record::new_sized(severity, TARGET, "plugin log")
}

#[test]
fn a_producers_own_severity_arrives_as_it_was_sent() {
    let all = [
        Severity::Debug,
        Severity::Info,
        Severity::Warning,
        Severity::Error,
        Severity::Fatal,
        Severity::HostMisbehaving,
        Severity::PluginMisbehaving,
        Severity::Other(-4),
    ];
    let (sender, receiver) = channel::<Severity, 8>(all.len());
    for severity in all {
        sender.try_send(foreign(severity)).unwrap();
    }
    let got: Vec<_> = receiver
        .try_iter()
        .map(|record| record.severity())
        .collect();
    assert_eq!(got, all);
}

#[test]
fn a_text_that_fits_arrives_whole_and_a_longer_one_is_refused_and_counted() {
    let (sender, receiver) = channel::<Severity, 1024>(2);
    let longest = format!("{}é", "a".repeat(1022));
    assert_eq!(longest.len(), 1024);
    let record = foreign(Severity::Fatal);
    sender.try_send_text(record, &longest).unwrap();
    let longer = "b".repeat(1025);
    assert_eq!(
        sender.try_send_text(record, &longer),
        Err(TrySendTextError::TooLong(record)),
        "nothing is cut"
    );
    let got = receiver.try_recv().unwrap();
    assert_eq!(got.text(), Some(longest.as_str()));
    assert_eq!(receiver.try_recv(), Err(TryRecvError::Empty));
    assert_eq!(
        receiver.lost(),
        Lost {
            too_long: 1,
            ..Lost::default()
        }
    );
}

#[test]
fn a_text_the_caller_measured_as_too_long_counts_with_the_refused_ones() {
    let (sender, receiver) = channel::<Severity, 16>(1);
    sender.count_too_long();
    sender.clone().count_too_long();
    assert_eq!(
        receiver.lost(),
        Lost {
            too_long: 2,
            ..Lost::default()
        }
    );
    assert_eq!(receiver.try_recv(), Err(TryRecvError::Empty));
}

#[test]
fn a_full_ring_gives_a_sent_text_back_in_its_record_and_counts_it() {
    let (sender, receiver) = channel::<Severity, 16>(1);
    sender
        .try_send_text(foreign(Severity::Info), "kept")
        .unwrap();
    let record = foreign(Severity::Error);
    assert_eq!(
        sender.try_send_text(record, "refused"),
        Err(TrySendTextError::Send(TrySendError::Full(
            record.with_text("refused")
        )))
    );
    assert_eq!(receiver.lost().ring_full, 1);
    assert_eq!(receiver.try_recv().unwrap().text(), Some("kept"));
    sender.try_send_text(record, "room again").unwrap();
}

#[test]
fn a_ring_of_no_records_refuses_each_and_counts_it() {
    let (sender, receiver) = channel(0);
    assert_eq!(
        sender.try_send(warning(1)),
        Err(TrySendError::Full(warning(1)))
    );
    open();
    log(warning(2));
    sender.flush(0, 0);
    assert_eq!(receiver.lost().ring_full, 2);
    assert_eq!(receiver.try_recv(), Err(TryRecvError::Empty));
    drop(sender);
    assert_eq!(receiver.try_recv(), Err(TryRecvError::Disconnected));
}

#[test]
fn every_record_of_many_threads_is_received_in_its_threads_order_or_counted() {
    const THREADS: u64 = 4;
    const EACH: u64 = 2000;
    let (sender, receiver) = channel(16);
    let mut refused = 0;
    let mut next = [0; THREADS as usize];
    let mut received = 0;
    let mut take = |record: Record| {
        let (source, time) = (record.source() as usize, record.time());
        assert!(time >= next[source], "one thread's records keep its order");
        next[source] = time + 1;
        received += 1;
    };
    std::thread::scope(|scope| {
        // Half share the sender by reference, half send through clones of their own.
        let threads: Vec<_> = (0..THREADS)
            .map(|source| {
                let clone = (source % 2 == 0).then(|| sender.clone());
                let shared: &Sender = &sender;
                scope.spawn(move || {
                    let sender = clone.as_ref().unwrap_or(shared);
                    (0..EACH)
                        .filter(|&time| {
                            let record = warning(0).with_source(source).with_time(time);
                            sender.try_send(record).is_err()
                        })
                        .count() as u64
                })
            })
            .collect();
        while !threads.iter().all(|thread| thread.is_finished()) {
            receiver.try_iter().for_each(&mut take);
        }
        for thread in threads {
            refused += thread.join().unwrap();
        }
    });
    receiver.try_iter().for_each(&mut take);
    assert_eq!(received + refused, THREADS * EACH);
    assert_eq!(receiver.lost().ring_full, refused);
}

#[test]
fn the_receiver_is_disconnected_only_once_every_clone_is_gone() {
    let (sender, receiver) = channel(4);
    let clone = sender.clone();
    drop(sender);
    assert_eq!(receiver.try_recv(), Err(TryRecvError::Empty));
    clone.try_send(warning(1)).unwrap();
    drop(clone);
    assert!(receiver.try_recv().is_ok());
    assert_eq!(receiver.try_recv(), Err(TryRecvError::Disconnected));
}

#[test]
fn losses_add_field_by_field() {
    let one = Lost {
        batch_full: 1,
        ring_full: 20,
        too_long: 300,
    };
    let other = Lost {
        batch_full: 4,
        ring_full: 50,
        too_long: 600,
    };
    let both = Lost {
        batch_full: 5,
        ring_full: 70,
        too_long: 900,
    };
    assert_eq!(one + other, both);
    let mut total = one;
    total += other;
    assert_eq!(total, both);
    assert_eq!([one, other].into_iter().sum::<Lost>(), both);
    assert_eq!([one, other].iter().sum::<Lost>(), both);
    assert_eq!(std::iter::empty::<Lost>().sum::<Lost>(), Lost::default());
}

#[test]
fn a_sum_of_losses_saturates_each_field_alone() {
    let most = Lost {
        batch_full: u64::MAX,
        ring_full: u64::MAX - 1,
        too_long: 7,
    };
    let more = Lost {
        batch_full: 1,
        ring_full: 2,
        too_long: 1,
    };
    let full = Lost {
        batch_full: u64::MAX,
        ring_full: u64::MAX,
        too_long: 8,
    };
    assert_eq!(most + more, full);
    let mut total = most;
    total += more;
    assert_eq!(total, full);
    assert_eq!([most, more].iter().sum::<Lost>(), full);
}
