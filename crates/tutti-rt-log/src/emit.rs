//! [`emit`]: a record as a `tracing` event.

use crate::record::Record;
use tracing::Level;

/// The target of every event [`emit`] sends.
pub const EMIT_TARGET: &str = "tutti_rt_log";

/// One event at a level known when the code compiles, which `tracing::event!` needs.
macro_rules! event_at {
    ($level:expr, $record:expr) => {
        tracing::event!(
            target: EMIT_TARGET,
            $level,
            target = $record.target(),
            source = $record.source(),
            stamp = $record.stamp(),
            location = %$record.location(),
            "{}",
            $record,
        )
    };
}

/// Sends `record` as one `tracing` event, on the control side: at the record's level, on the
/// target [`EMIT_TARGET`], with the record's own target, source, stamp and location as fields and
/// the record's [`Display`](core::fmt::Display) as the message.
///
/// A `tracing` event's target and field names are fixed where the event is written, so the
/// record's target is a field (filter on it in the subscriber) and its named values are part of the
/// message, not fields of their own. The event's own file and line are this function's; the
/// record's are the field `location`. The subscriber may allocate, lock or write a file: never
/// call this on the audio thread.
pub fn emit(record: &Record) {
    // `Level` has these five values and no other, so the match is exhaustive.
    match record.level() {
        Level::ERROR => event_at!(Level::ERROR, record),
        Level::WARN => event_at!(Level::WARN, record),
        Level::INFO => event_at!(Level::INFO, record),
        Level::DEBUG => event_at!(Level::DEBUG, record),
        Level::TRACE => event_at!(Level::TRACE, record),
    }
}
