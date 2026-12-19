//! [`emit`]: a record as a `tracing` event of its own call site.

use crate::record::{Location, MAX_FIELDS, Record, Value};
use std::collections::HashMap;
use std::sync::{Once, OnceLock};
use tracing::callsite::{Callsite, Identifier, register};
use tracing::field::{Field, FieldSet};
use tracing::level_filters::LevelFilter;
use tracing::metadata::Kind;
use tracing::subscriber::Interest;
use tracing::{Event, Level, Metadata, dispatcher};
use tutti_rt_lock::Mutex;

/// The fields every event [`emit`] sends has before the record's own named values: the message,
/// the copied text, the source, the time and the repeat count.
const FIXED: [&str; 5] = ["message", "text", "source", "time", "repeats"];

/// What sets one call site apart: what its records' metadata is made of.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    level: Level,
    target: &'static str,
    location: Location,
    names: [&'static str; MAX_FIELDS],
    len: usize,
}

impl Key {
    fn of(record: &Record) -> Self {
        let mut names = [""; MAX_FIELDS];
        for (name, (field, _)) in names.iter_mut().zip(record.fields()) {
            *name = field;
        }
        Self {
            level: record.level(),
            target: record.target(),
            location: record.location(),
            names,
            len: record.fields().len(),
        }
    }
}

/// The `tracing` call site of the records made at one place in the code: its metadata, made once
/// and kept for the life of the process, as the call site of a `tracing` macro is.
struct Site {
    metadata: OnceLock<Metadata<'static>>,
    /// The fields of the metadata: [`FIXED`]'s, then each distinct name of the record's values.
    fields: OnceLock<Box<[Field]>>,
    /// For each of the record's values, the field it is sent as: `None` for a value whose name a
    /// fixed field or an earlier value has.
    places: [Option<usize>; MAX_FIELDS],
    /// Registered once, outside the lock of the cache.
    registered: Once,
}

impl Callsite for Site {
    /// The interest is asked of the dispatcher at each event, so nothing is kept here.
    fn set_interest(&self, _: Interest) {}

    fn metadata(&self) -> &Metadata<'_> {
        // Set before the site is registered, and so before anything asks for it.
        self.metadata.get().unwrap_or(&PLACEHOLDER)
    }
}

/// The metadata of no site: never read, as every site's metadata is set before it is registered.
static PLACEHOLDER: Metadata<'static> = Metadata::new(
    "tutti-rt-log placeholder",
    "tutti_rt_log",
    Level::TRACE,
    None,
    None,
    None,
    FieldSet::new(&[], Identifier(&UNREGISTERED)),
    Kind::EVENT,
);

/// The call site [`PLACEHOLDER`] names.
static UNREGISTERED: Site = Site {
    metadata: OnceLock::new(),
    fields: OnceLock::new(),
    places: [None; MAX_FIELDS],
    registered: Once::new(),
};

/// Makes the site of `key`, leaked for the life of the process. It is not registered yet.
fn make(key: Key) -> &'static Site {
    let mut names: Vec<&'static str> = FIXED.to_vec();
    let mut places = [None; MAX_FIELDS];
    for (place, &name) in places.iter_mut().zip(&key.names[..key.len]) {
        if !names.contains(&name) {
            *place = Some(names.len());
            names.push(name);
        }
    }
    let site: &'static Site = Box::leak(Box::new(Site {
        metadata: OnceLock::new(),
        fields: OnceLock::new(),
        places,
        registered: Once::new(),
    }));
    let names: &'static [&'static str] = Box::leak(names.into_boxed_slice());
    let name: &'static str = Box::leak(
        format!("event {}:{}", key.location.file(), key.location.line()).into_boxed_str(),
    );
    let metadata = Metadata::new(
        name,
        key.target,
        key.level,
        Some(key.location.file()),
        Some(key.location.line()),
        None,
        FieldSet::new(names, Identifier(site)),
        Kind::EVENT,
    );
    let _ = site.metadata.set(metadata);
    let fields = site.metadata().fields().iter().collect();
    let _ = site.fields.set(fields);
    site
}

/// The site of `record`'s call site, made the first time one of its records is emitted, and
/// registered before it is used. The registration, which calls every subscriber, runs after the
/// lock of the cache is let go, so a subscriber that emits from its `register_callsite` finds the
/// cache free.
fn site(record: &Record) -> &'static Site {
    static SITES: OnceLock<Mutex<HashMap<Key, &'static Site>>> = OnceLock::new();
    let key = Key::of(record);
    let site = *SITES
        .get_or_init(Mutex::default)
        .lock()
        .entry(key)
        .or_insert_with(|| make(key));
    site.registered.call_once(|| register(site));
    site
}

/// A record's value as `tracing` takes it: an `f32` widened to the `f64` that displays as the
/// `f32` does, as `tracing` has no `f32` of its own.
#[derive(Clone, Copy)]
enum Traced {
    I64(i64),
    U64(u64),
    F64(f64),
    Bool(bool),
}

impl Traced {
    fn of(value: Value) -> Self {
        match value {
            Value::I64(value) => Self::I64(value),
            Value::U64(value) => Self::U64(value),
            // The shortest decimal that reads back as the `f32`, read as an `f64`: `0.1f32` is
            // sent as `0.1`, not as `0.10000000149011612`.
            Value::F32(value) => Self::F64(value.to_string().parse().unwrap_or(f64::from(value))),
            Value::F64(value) => Self::F64(value),
            Value::Bool(value) => Self::Bool(value),
        }
    }

    fn as_value(&self) -> &dyn tracing::Value {
        match self {
            Self::I64(value) => value,
            Self::U64(value) => value,
            Self::F64(value) => value,
            Self::Bool(value) => value,
        }
    }
}

/// Sends `record` as one `tracing` event, on the control side, as if the `tracing` macro of its
/// level had been written where the record was made: with the record's level, target, file and
/// line, its message as the event's message, and its named values as fields of their own. So a
/// subscriber filters it by its own target (`my_synth=debug`) and shows where it was made.
///
/// Besides the record's values, the event has the fields `text` (the copied text, when there is
/// one), `source` and `time` (as the sender numbered them) and `repeats` (when the record
/// repeated). Each name is sent once: a record value named `message`, `text`, `source`, `time` or
/// `repeats`, or named as an earlier value of the record, is not sent.
///
/// A record above [`LevelFilter::current`], the most verbose level any subscriber wants, is not
/// sent and makes no metadata, as a macro's event is not.
///
/// The first record of a call site makes that site's `tracing` metadata, which is kept for the
/// life of the process, as the metadata of a `tracing` macro is: there is one per place in the code
/// that logs. The subscriber may allocate, lock or write a file: never call this on the audio
/// thread.
pub fn emit(record: &Record) {
    if record.level() > LevelFilter::current() {
        return;
    }
    let site = site(record);
    let (Some(metadata), Some(fields)) = (site.metadata.get(), site.fields.get()) else {
        return;
    };
    let [message, text, source, time, repeats] = [0, 1, 2, 3, 4].map(|at| &fields[at]);
    let (record_source, record_time, record_repeats) =
        (record.source(), record.time(), record.repeats());
    let record_text = record.text();
    let mut values: [(&Field, Option<&dyn tracing::Value>); FIXED.len() + MAX_FIELDS] =
        [(message, None); FIXED.len() + MAX_FIELDS];
    let message_value = record.message();
    values[0] = (message, Some(&message_value));
    values[1] = (
        text,
        record_text.as_ref().map(|text| text as &dyn tracing::Value),
    );
    values[2] = (source, Some(&record_source));
    values[3] = (time, Some(&record_time));
    values[4] = (
        repeats,
        (record_repeats != 0).then_some(&record_repeats as &dyn tracing::Value),
    );
    let mut traced = [Traced::Bool(false); MAX_FIELDS];
    for (traced, (_, value)) in traced.iter_mut().zip(record.fields()) {
        *traced = Traced::of(*value);
    }
    for ((slot, place), value) in values[FIXED.len()..]
        .iter_mut()
        .zip(site.places)
        .zip(&traced[..record.fields().len()])
    {
        if let Some(field) = place.and_then(|place| fields.get(place)) {
            *slot = (field, Some(value.as_value()));
        }
    }
    let values = metadata.fields().value_set(&values);
    dispatcher::get_default(|current| {
        if current.enabled(metadata) {
            current.event(&Event::new(metadata, &values));
        }
    });
}
