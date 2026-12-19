//! [`emit`]: a record as a `tracing` event of its own call site.

use crate::record::{Location, MAX_FIELDS, Record, Value};
use std::collections::HashMap;
use std::sync::OnceLock;
use tracing::callsite::{Callsite, Identifier, register};
use tracing::field::{Field, FieldSet};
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
    /// The fields of the metadata, in [`FIXED`] order and then the record's own.
    fields: OnceLock<Box<[Field]>>,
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
};

/// Makes the site of `key`, leaked for the life of the process, and registers it.
fn make(key: Key) -> &'static Site {
    let site: &'static Site = Box::leak(Box::new(Site {
        metadata: OnceLock::new(),
        fields: OnceLock::new(),
    }));
    let names: Vec<&'static str> = FIXED
        .iter()
        .copied()
        .chain(key.names[..key.len].iter().copied())
        .collect();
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
    register(site);
    site
}

/// The site of `record`'s call site, made the first time one of its records is emitted.
fn site(record: &Record) -> &'static Site {
    static SITES: OnceLock<Mutex<HashMap<Key, &'static Site>>> = OnceLock::new();
    let key = Key::of(record);
    let mut sites = SITES.get_or_init(Mutex::default).lock();
    sites.entry(key).or_insert_with(|| make(key))
}

/// `value` as a `tracing` value.
fn traced(value: &Value) -> &dyn tracing::Value {
    match value {
        Value::I64(value) => value,
        Value::U64(value) => value,
        Value::F32(value) => value,
        Value::F64(value) => value,
        Value::Bool(value) => value,
    }
}

/// Sends `record` as one `tracing` event, on the control side, as if the `tracing` macro of its
/// level had been written where the record was made: with the record's level, target, file and
/// line, its message as the event's message, and its named values as fields of their own. So a
/// subscriber filters it by its own target (`my_synth=debug`) and shows where it was made.
///
/// Besides the record's values, the event has the fields `text` (the copied text, when there is
/// one), `source` and `time` (as the sender numbered them) and `repeats` (when the record
/// repeated). A record value of one of these names is shadowed by it.
///
/// The first record of a call site makes that site's `tracing` metadata, which is kept for the
/// life of the process, as the metadata of a `tracing` macro is: there is one per place in the code
/// that logs. The subscriber may allocate, lock or write a file: never call this on the audio
/// thread.
pub fn emit(record: &Record) {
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
    for (slot, (field, (_, value))) in values[FIXED.len()..]
        .iter_mut()
        .zip(fields[FIXED.len()..].iter().zip(record.fields()))
    {
        *slot = (field, Some(traced(value)));
    }
    let values = metadata.fields().value_set(&values);
    dispatcher::get_default(|current| {
        if current.enabled(metadata) {
            current.event(&Event::new(metadata, &values));
        }
    });
}
