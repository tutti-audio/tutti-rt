//! Property 7: `emit` sends a record as one `tracing` event.

#![cfg(not(loom))]

use std::sync::{Arc, Mutex};
use tracing::field::{Field, Visit};
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::layer::{Context, Layer, SubscriberExt};
use tutti_rt_log::{EMIT_TARGET, Record, Value, emit};

/// What one event carried: its level, target and every field as text.
#[derive(Debug, Default)]
struct Seen {
    level: Option<Level>,
    target: String,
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
}

#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<Seen>>>);

impl<S: Subscriber> Layer<S> for Recorder {
    fn on_event(&self, event: &Event<'_>, _: Context<'_, S>) {
        let mut seen = Seen {
            level: Some(*event.metadata().level()),
            target: event.metadata().target().to_owned(),
            ..Seen::default()
        };
        event.record(&mut seen);
        self.0.lock().unwrap().push(seen);
    }
}

fn field<'a>(seen: &'a Seen, name: &str) -> &'a str {
    &seen.fields.iter().find(|(n, _)| n == name).unwrap().1
}

#[test]
fn a_record_is_one_event_at_its_level_with_its_parts_as_fields() {
    let recorder = Recorder::default();
    let subscriber = tracing_subscriber::registry().with(recorder.clone());
    let records = [
        Level::ERROR,
        Level::WARN,
        Level::INFO,
        Level::DEBUG,
        Level::TRACE,
    ]
    .map(|level| {
        Record::new(level, "tests::emit", "a sample was not finite")
            .with_fields([("channel", Value::from(3u8))])
            .with_source(7)
            .with_stamp(480)
    });
    tracing::subscriber::with_default(subscriber, || records.iter().for_each(emit));
    let seen = recorder.0.lock().unwrap();
    let levels: Vec<_> = seen.iter().map(|event| event.level.unwrap()).collect();
    assert_eq!(levels, records.map(|record| record.level()));
    let first = &seen[0];
    assert_eq!(first.target, EMIT_TARGET);
    assert_eq!(field(first, "target"), "tests::emit");
    assert_eq!(field(first, "source"), "7");
    assert_eq!(field(first, "stamp"), "480");
    let location = records[0].location();
    assert_eq!(location.file(), file!());
    assert_eq!(
        field(first, "location"),
        format!("{}:{}:{}", file!(), location.line(), location.column())
    );
    assert_eq!(field(first, "message"), "a sample was not finite channel=3");
}
