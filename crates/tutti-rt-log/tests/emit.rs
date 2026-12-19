//! Property 7: `emit` sends a record as one `tracing` event of the record's own call site.

#![cfg(not(loom))]

use std::sync::{Arc, Mutex};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Metadata, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tutti_rt_log::{Record, Value, emit};

/// What one event carried: its level, target, file, line, metadata and every field as text.
#[derive(Debug, Default)]
struct Seen {
    level: Option<Level>,
    target: String,
    file: Option<String>,
    line: Option<u32>,
    metadata: usize,
    fields: Vec<(String, String)>,
}

impl Visit for Seen {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        self.fields
            .push((field.name().to_owned(), format!("{value:?}")));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        self.fields
            .push((field.name().to_owned(), value.to_owned()));
    }

    fn record_u64(&mut self, field: &Field, value: u64) {
        self.fields
            .push((field.name().to_owned(), value.to_string()));
    }

    fn record_i64(&mut self, field: &Field, value: i64) {
        self.fields
            .push((field.name().to_owned(), value.to_string()));
    }

    fn record_f64(&mut self, field: &Field, value: f64) {
        self.fields
            .push((field.name().to_owned(), value.to_string()));
    }

    fn record_bool(&mut self, field: &Field, value: bool) {
        self.fields
            .push((field.name().to_owned(), value.to_string()));
    }
}

/// Records every event whose target is not `refused`.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<Seen>>>);

impl<S: Subscriber> Layer<S> for Recorder {
    fn enabled(&self, metadata: &Metadata<'_>, _: Context<'_, S>) -> bool {
        metadata.target() != "refused"
    }

    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let metadata = event.metadata();
        let mut seen = Seen {
            level: Some(*metadata.level()),
            target: metadata.target().to_owned(),
            file: metadata.file().map(str::to_owned),
            line: metadata.line(),
            metadata: std::ptr::from_ref(metadata) as usize,
            ..Seen::default()
        };
        event.record(&mut seen);
        self.0.lock().unwrap().push(seen);
    }
}

/// The events `records` make, emitted under a [`Recorder`].
fn emitted(records: &[Record]) -> Vec<Seen> {
    let recorder = Recorder::default();
    let subscriber = tracing_subscriber::registry().with(recorder.clone());
    tracing::subscriber::with_default(subscriber, || records.iter().for_each(emit));
    std::mem::take(&mut *recorder.0.lock().unwrap())
}

fn field<'a>(seen: &'a Seen, name: &str) -> Option<&'a str> {
    seen.fields
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, value)| value.as_str())
}

#[test]
fn a_record_is_one_event_of_its_own_target_level_and_place_with_its_values_as_fields() {
    let records = [
        Level::ERROR,
        Level::WARN,
        Level::INFO,
        Level::DEBUG,
        Level::TRACE,
    ]
    .map(|level| {
        Record::new(level, "my_synth::filter", "a sample was not finite")
            .with_fields([
                ("channel", Value::from(3u8)),
                ("gain", Value::from(-2i32)),
                ("open", Value::from(true)),
            ])
            .with_source(7)
            .with_time(480)
    });
    let seen = emitted(&records);
    let levels: Vec<_> = seen.iter().map(|event| event.level.unwrap()).collect();
    assert_eq!(levels, records.map(|record| record.level()));
    let first = &seen[0];
    let location = records[0].location();
    assert_eq!(first.target, "my_synth::filter");
    assert_eq!(first.file.as_deref(), Some(file!()));
    assert_eq!(first.line, Some(location.line()));
    assert_eq!(field(first, "message"), Some("a sample was not finite"));
    assert_eq!(field(first, "channel"), Some("3"));
    assert_eq!(field(first, "gain"), Some("-2"));
    assert_eq!(field(first, "open"), Some("true"));
    assert_eq!(field(first, "source"), Some("7"));
    assert_eq!(field(first, "time"), Some("480"));
    assert_eq!(field(first, "text"), None);
    assert_eq!(field(first, "repeats"), None);
}

#[test]
fn text_and_repeats_are_fields_only_when_the_record_has_them() {
    let record = Record::new(Level::WARN, "my_synth", "a preset failed").with_text("bright.fxp");
    let seen = emitted(&[record]);
    assert_eq!(field(&seen[0], "text"), Some("bright.fxp"));
    assert_eq!(field(&seen[0], "repeats"), None);
}

#[test]
fn a_subscriber_filters_a_record_by_its_own_target() {
    let kept = Record::new(Level::WARN, "kept", "a warning");
    let refused = Record::new(Level::WARN, "refused", "a warning");
    let seen = emitted(&[kept, refused, kept]);
    let targets: Vec<&str> = seen.iter().map(|event| event.target.as_str()).collect();
    assert_eq!(targets, ["kept", "kept"]);
}

#[test]
fn records_of_one_call_site_share_its_metadata_and_another_site_has_its_own() {
    let make = || Record::new(Level::INFO, "my_synth", "a block");
    let records: Vec<Record> = (0..3).map(|_| make()).collect();
    let other = Record::new(Level::INFO, "my_synth", "a block");
    let mut all = records.clone();
    all.push(other);
    let seen = emitted(&all);
    assert_eq!(seen[0].metadata, seen[1].metadata);
    assert_eq!(seen[1].metadata, seen[2].metadata);
    assert_ne!(seen[2].metadata, seen[3].metadata);
}

#[test]
fn a_record_logged_again_carries_its_repeats_and_its_floats_as_fields() {
    let (mut sender, mut receiver) = tutti_rt_log::channel(4);
    tutti_rt_log::set_max_level(tutti_rt_log::LevelFilter::WARN);
    for _ in 0..3 {
        tutti_rt_log::warn!(gain = 0.5f32, "clipped");
    }
    sender.flush(1, 0);
    let record = receiver.try_recv().unwrap();
    let seen = emitted(&[record]);
    assert_eq!(field(&seen[0], "repeats"), Some("2"));
    assert_eq!(field(&seen[0], "gain"), Some("0.5"));
    assert_eq!(seen[0].target, module_path!());
}
