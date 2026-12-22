//! [`Record`], one line of the log, and what it carries.

use core::fmt;
use tracing_core::Level;
use tutti_rt_panic::PanicSite;

/// The most named values a record holds.
pub const MAX_FIELDS: usize = 3;

/// The most bytes of text a record holds unless its type says otherwise: as many as a
/// [`PanicSite`] keeps of a message.
pub const TEXT_CAPACITY: usize = PanicSite::MESSAGE_CAPACITY;

/// A value a record carries under a name.
///
/// Two floats are equal when their bits are, so a NaN equals itself and `0.0` differs from `-0.0`:
/// a record that repeats a value is the same record.
#[derive(Clone, Copy, Debug)]
pub enum Value {
    /// A signed integer.
    I64(i64),
    /// An unsigned integer.
    U64(u64),
    /// A single-precision float, kept as it was given so it displays as written.
    F32(f32),
    /// A double-precision float.
    F64(f64),
    /// A flag.
    Bool(bool),
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (*self, *other) {
            (Self::I64(a), Self::I64(b)) => a == b,
            (Self::U64(a), Self::U64(b)) => a == b,
            (Self::F32(a), Self::F32(b)) => a.to_bits() == b.to_bits(),
            (Self::F64(a), Self::F64(b)) => a.to_bits() == b.to_bits(),
            (Self::Bool(a), Self::Bool(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Value {}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::I64(value) => fmt::Display::fmt(value, f),
            Self::U64(value) => fmt::Display::fmt(value, f),
            Self::F32(value) => fmt::Display::fmt(value, f),
            Self::F64(value) => fmt::Display::fmt(value, f),
            Self::Bool(value) => fmt::Display::fmt(value, f),
        }
    }
}

/// `From` each primitive into the variant that holds it without loss.
macro_rules! value_from {
    ($($from:ty => $variant:ident($into:ty)),* $(,)?) => {$(
        impl From<$from> for Value {
            fn from(value: $from) -> Self {
                Self::$variant(<$into>::from(value))
            }
        }
    )*};
}

value_from! {
    i8 => I64(i64), i16 => I64(i64), i32 => I64(i64), i64 => I64(i64),
    u8 => U64(u64), u16 => U64(u64), u32 => U64(u64), u64 => U64(u64),
    f32 => F32(f32), f64 => F64(f64), bool => Bool(bool),
}

/// A pointer-sized integer is at most 64 bits on every target Rust supports.
impl From<isize> for Value {
    fn from(value: isize) -> Self {
        Self::I64(value as i64)
    }
}

/// A pointer-sized integer is at most 64 bits on every target Rust supports.
impl From<usize> for Value {
    fn from(value: usize) -> Self {
        Self::U64(value as u64)
    }
}

/// Where in the source a record was made: a file, a line and a column, as
/// [`core::panic::Location`] has them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Location {
    file: &'static str,
    line: u32,
    column: u32,
}

impl Location {
    /// The location of the caller of the function this is called in, as
    /// [`core::panic::Location::caller`] gives it.
    #[must_use]
    #[track_caller]
    pub fn caller() -> Self {
        Self::from(core::panic::Location::caller())
    }

    /// The source file.
    #[must_use]
    pub const fn file(&self) -> &'static str {
        self.file
    }

    /// The line, counted from 1.
    #[must_use]
    pub const fn line(&self) -> u32 {
        self.line
    }

    /// The column, counted from 1.
    #[must_use]
    pub const fn column(&self) -> u32 {
        self.column
    }
}

impl From<&core::panic::Location<'static>> for Location {
    fn from(location: &core::panic::Location<'static>) -> Self {
        Self {
            file: location.file(),
            line: location.line(),
            column: location.column(),
        }
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.line, self.column)
    }
}

/// One line of the log: fixed-size and `Copy`, so making, moving and reading one never allocates.
///
/// A record holds a severity, a target and a message (`&'static str`s, written where the record is
/// made, never formatted), the [`Location`] it was made at, up to [`MAX_FIELDS`] named [`Value`]s,
/// up to `TEXT` bytes of copied text ([`TEXT_CAPACITY`] unless the type says otherwise), a source and a time (two numbers the sender
/// chooses, such as who logged it and when on its clock) and how many more times it was logged in
/// the same thread between two flushes. It holds no pointer but its `&'static str`s and `S`'s.
///
/// The severity `S` is the producer's own type. The macros make a [`Level`]; a source whose
/// severities say something else, such as a plug-in format with a "fatal" or a "host is
/// misbehaving", carries its own enum, so nothing is folded into `Level`.
///
/// ```
/// use tutti_rt_log::{Level, Record, Value};
///
/// let record = Record::new(Level::WARN, "my_app::filter", "a sample was not finite")
///     .with_fields([("channel", Value::from(1u32)), ("gain", Value::from(0.5f32))])
///     .with_time(480);
/// assert_eq!(record.fields()[0], ("channel", Value::U64(1)));
/// assert_eq!(record.location().file(), file!());
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record<S = Level, const TEXT: usize = TEXT_CAPACITY> {
    severity: S,
    target: &'static str,
    message: &'static str,
    location: Location,
    fields: [(&'static str, Value); MAX_FIELDS],
    fields_len: u8,
    text: [u8; TEXT],
    /// The bytes of `text` in use, or `None` for a record with no text.
    text_len: Option<u16>,
    source: u64,
    time: u64,
    repeats: u32,
}

impl<S: Copy> Record<S> {
    /// A record of `severity` for `target` with `message`, made at the caller's location, with no
    /// fields and no text, a source and time of 0 and room for [`TEXT_CAPACITY`] bytes of text.
    /// [`new_sized`](Self::new_sized) makes one with another room.
    #[must_use]
    #[track_caller]
    pub fn new(severity: S, target: &'static str, message: &'static str) -> Self {
        Self::new_sized(severity, target, message)
    }
}

impl<S: Copy, const TEXT: usize> Record<S, TEXT> {
    /// [`new`](Record::new) with room for `TEXT` bytes of text, where the type says, such as the
    /// record type of the [`channel`](crate::channel) it goes into. More than 65535 does not
    /// build.
    #[must_use]
    #[track_caller]
    pub fn new_sized(severity: S, target: &'static str, message: &'static str) -> Self {
        const {
            assert!(
                TEXT <= u16::MAX as usize,
                "a record holds at most 65535 bytes of text"
            )
        };
        Self {
            severity,
            target,
            message,
            location: Location::caller(),
            fields: [("", Value::Bool(false)); MAX_FIELDS],
            fields_len: 0,
            text: [0; TEXT],
            text_len: None,
            source: 0,
            time: 0,
            repeats: 0,
        }
    }

    /// This record with `fields` as its named values, in order, in place of any it had. More than
    /// [`MAX_FIELDS`] does not build (the check runs when the code is built, not in `cargo check`).
    ///
    /// ```compile_fail,E0080
    /// # use tutti_rt_log::{Level, Record, Value};
    /// let one = Value::from(1u8);
    /// let _ = Record::new(Level::INFO, "app", "four")
    ///     .with_fields([("a", one), ("b", one), ("c", one), ("d", one)]);
    /// ```
    #[must_use]
    pub fn with_fields<const N: usize>(mut self, fields: [(&'static str, Value); N]) -> Self {
        const { assert!(N <= MAX_FIELDS, "a record holds at most MAX_FIELDS values") };
        self.fields = [("", Value::Bool(false)); MAX_FIELDS];
        for (slot, field) in self.fields.iter_mut().zip(fields) {
            *slot = field;
        }
        const { assert!(MAX_FIELDS <= u8::MAX as usize) };
        // `N` is at most `MAX_FIELDS`, which fits a `u8`.
        self.fields_len = N as u8;
        self
    }

    /// This record with a copy of `text`, cut at the last `char` boundary within
    /// `TEXT` bytes. A record with text is never counted as a repeat of another.
    /// [`Sender::try_send_text`](crate::Sender::try_send_text) refuses a long text instead.
    #[must_use]
    pub fn with_text(mut self, text: &str) -> Self {
        let mut end = text.len().min(TEXT);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        self.text = [0; TEXT];
        self.text[..end].copy_from_slice(&text.as_bytes()[..end]);
        // `end` is at most `TEXT`, which `new` asserts fits a `u16`.
        self.text_len = Some(end as u16);
        self
    }

    /// This record with `source`: who logged it, as the sender numbers its sources.
    #[must_use]
    pub const fn with_source(mut self, source: u64) -> Self {
        self.source = source;
        self
    }

    /// This record with `time`: when it was logged, on the sender's clock and in its unit.
    #[must_use]
    pub const fn with_time(mut self, time: u64) -> Self {
        self.time = time;
        self
    }

    /// How severe its producer says it is.
    #[must_use]
    pub const fn severity(&self) -> S {
        self.severity
    }

    /// What it is about: a module path by default, as a `tracing` target is.
    #[must_use]
    pub const fn target(&self) -> &'static str {
        self.target
    }

    /// The message it was made with.
    #[must_use]
    pub const fn message(&self) -> &'static str {
        self.message
    }

    /// Where it was made: the caller of [`new`](Self::new), or the panic of
    /// [`from_panic`](Self::from_panic).
    #[must_use]
    pub const fn location(&self) -> Location {
        self.location
    }

    /// The named values, in order.
    #[must_use]
    pub fn fields(&self) -> &[(&'static str, Value)] {
        &self.fields[..usize::from(self.fields_len)]
    }

    /// The copied text, or `None` for a record with none.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        let len = usize::from(self.text_len?);
        // The bytes were copied from a `&str` and cut at a `char` boundary.
        core::str::from_utf8(&self.text[..len]).ok()
    }

    /// Who logged it, as the sender numbers its sources.
    #[must_use]
    pub const fn source(&self) -> u64 {
        self.source
    }

    /// When it was logged, on the sender's clock.
    #[must_use]
    pub const fn time(&self) -> u64 {
        self.time
    }

    /// How many more times the same record was logged on its thread between two flushes.
    #[must_use]
    pub const fn repeats(&self) -> u32 {
        self.repeats
    }

    /// Whether `other` is the same record logged again: the same severity, target, message, location
    /// and fields, and neither has text.
    pub(crate) fn repeated_by(&self, other: &Self) -> bool
    where
        S: PartialEq,
    {
        self.text_len.is_none()
            && other.text_len.is_none()
            && self.severity == other.severity
            && self.target == other.target
            && self.message == other.message
            && self.location == other.location
            && self.fields() == other.fields()
    }

    /// Counts one more repeat, saturating.
    pub(crate) const fn repeat(&mut self) {
        self.repeats = self.repeats.saturating_add(1);
    }
}

impl Record {
    /// An error record of a caught panic for `target`: its message is `"panicked"`, its location
    /// the panic's, and its text the start of the panic's message.
    #[must_use]
    pub fn from_panic(target: &'static str, site: &PanicSite) -> Self {
        let mut record = Self::new(Level::ERROR, target, "panicked").with_text(site.message());
        record.location = Location {
            file: site.file(),
            line: site.line(),
            column: site.column(),
        };
        record
    }
}

/// The message, then the text, then `name=value` for each field, then the number of repeats.
impl<S: Copy, const TEXT: usize> fmt::Display for Record<S, TEXT> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message)?;
        if let Some(text) = self.text() {
            write!(f, ": {text}")?;
        }
        for (name, value) in self.fields() {
            write!(f, " {name}={value}")?;
        }
        if self.repeats != 0 {
            write!(f, " (repeated {} more times)", self.repeats)?;
        }
        Ok(())
    }
}
