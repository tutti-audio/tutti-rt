//! [`MaxLevel`], the most verbose level a log takes, set on one thread and read on another.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use tracing::Level;
use tracing::level_filters::LevelFilter;
use tutti_rt_scope::ControlDrop;

/// The most verbose level a log takes, as one atomic byte: the control side
/// [sets](Self::set) it and the audio thread [reads](Self::get) it, once per block, into each
/// thread, through [`set_max_level`](crate::set_max_level). A clone shares the level.
///
/// Reading and setting never allocate, lock or wait. A read is `Relaxed`: a level set on one
/// thread reaches another at its next read or soon after, with no other order.
///
/// Dropping the last clone frees the level, so drop every clone on the control side: in a debug
/// build, dropping one inside a [`RealtimeScope`](tutti_rt_scope::RealtimeScope) panics.
#[derive(Debug)]
pub struct MaxLevel {
    level: Arc<AtomicU8>,
    _control: ControlDrop<MaxLevel>,
}

impl Clone for MaxLevel {
    fn clone(&self) -> Self {
        Self {
            level: Arc::clone(&self.level),
            _control: ControlDrop::new(),
        }
    }
}

impl MaxLevel {
    /// A shared level at `max_level`. Allocates.
    #[must_use]
    pub fn new(max_level: LevelFilter) -> Self {
        Self {
            level: Arc::new(AtomicU8::new(to_byte(max_level))),
            _control: ControlDrop::new(),
        }
    }

    /// Sets the most verbose level the log takes.
    pub fn set(&self, max_level: LevelFilter) {
        self.level.store(to_byte(max_level), Ordering::Relaxed);
    }

    /// The most verbose level the log takes.
    #[must_use]
    pub fn get(&self) -> LevelFilter {
        from_byte(self.level.load(Ordering::Relaxed))
    }
}

/// 0 for off, then 1 for `ERROR` to 5 for `TRACE`.
fn to_byte(max_level: LevelFilter) -> u8 {
    match max_level.into_level() {
        None => 0,
        Some(Level::ERROR) => 1,
        Some(Level::WARN) => 2,
        Some(Level::INFO) => 3,
        Some(Level::DEBUG) => 4,
        Some(Level::TRACE) => 5,
    }
}

/// The level of [`to_byte`]'s byte. Only `to_byte` writes the byte.
fn from_byte(byte: u8) -> LevelFilter {
    match byte {
        0 => LevelFilter::OFF,
        1 => LevelFilter::ERROR,
        2 => LevelFilter::WARN,
        3 => LevelFilter::INFO,
        4 => LevelFilter::DEBUG,
        _ => LevelFilter::TRACE,
    }
}
