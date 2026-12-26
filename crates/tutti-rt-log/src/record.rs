//! [`Record`], one line of the log, and what it keeps.

use core::fmt;
use tracing_core::Level;
use tutti_rt_panic::PanicSite;

/// The most named values a record keeps.
pub const MAX_FIELDS: usize = 3;

/// The most bytes of text a record keeps unless its type says otherwise: as many as a
/// [`PanicSite`] keeps of a message.
pub const TEXT_CAPACITY: usize = PanicSite::MESSAGE_CAPACITY;

/// A value a record keeps under a name. It converts from every primitive integer, float and `bool`.
///
/// Two floats are equal when their bits are. So a NaN equals itself, `0.0` differs from `-0.0`, and
/// a record logged again with the same values counts as a repeat.
///
/// # Examples
///
/// ```
/// use tutti_rt_log::Value;
///
/// assert_eq!(Value::from(-3i8), Value::I64(-3));
/// assert_eq!(Value::from(f32::NAN), Value::from(f32::NAN));
/// assert_ne!(Value::from(0.0f32), Value::from(-0.0f32));
/// ```
#[derive(Clone, Copy, Debug)]
pub enum Value {
    /// A signed integer.
    I64(i64),
    /// An unsigned integer.
    U64(u64),
    /// A single-precision float, kept as given so that it displays as written.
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
    /// Returns the place where the calling function was called, as
    /// [`core::panic::Location::caller`] does.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_log::Location;
    ///
    /// let here = Location::caller();
    /// assert_eq!(here.file(), file!());
    /// assert_eq!(here.line(), line!() - 2);
    /// ```
    #[must_use]
    #[track_caller]
    pub fn caller() -> Self {
        Self::from(core::panic::Location::caller())
    }

    /// Returns the source file.
    #[must_use]
    pub const fn file(&self) -> &'static str {
        self.file
    }

    /// Returns the line, counted from 1.
    #[must_use]
    pub const fn line(&self) -> u32 {
        self.line
    }

    /// Returns the column, counted from 1.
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
/// A record keeps:
///
/// - a severity, a target and a message (`&'static str`s written where it is made, never
///   formatted);
/// - the [`Location`] it was made at;
/// - up to [`MAX_FIELDS`] named [`Value`]s and up to `TEXT` bytes of copied text;
/// - a source and a time, two numbers the sender chooses;
/// - how many more times it was logged on its thread between two flushes.
///
/// It has no pointer but its `&'static str`s and `S`'s own.
///
/// The severity `S` is your own type. The macros make a [`Level`]. A source whose severities say
/// something else, such as a plugin format with a "fatal", keeps its own enum, so nothing is folded
/// into `Level`.
///
/// # Examples
///
/// ```
/// use tutti_rt_log::{Level, Record, Value};
///
/// let record = Record::new(Level::WARN, "my_app::filter", "a sample was not finite")
///     .with_fields([("channel", Value::from(1u32)), ("gain", Value::from(0.5f32))])
///     .with_time(480);
/// assert_eq!(record.fields()[0], ("channel", Value::U64(1)));
/// assert_eq!(record.location().file(), file!());
/// assert_eq!(record.to_string(), "a sample was not finite channel=1 gain=0.5");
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
    /// Creates a record made at the caller's location.
    ///
    /// It has no fields or text, a source and time of 0, and room for [`TEXT_CAPACITY`] bytes of
    /// text. [`new_sized`](Self::new_sized) makes one with another room.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_log::{Level, Record};
    ///
    /// let record = Record::new(Level::INFO, "app", "started");
    /// assert_eq!((record.source(), record.time(), record.text()), (0, 0, None));
    /// ```
    #[must_use]
    #[track_caller]
    pub fn new(severity: S, target: &'static str, message: &'static str) -> Self {
        Self::new_sized(severity, target, message)
    }
}

impl<S: Copy, const TEXT: usize> Record<S, TEXT> {
    /// Creates a record as [`new`](Record::new) does, with room for `TEXT` bytes of text.
    ///
    /// The type says how much, such as the record type of the [`channel`](crate::channel()) it goes
    /// into. More than 65535 does not compile.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_log::{Level, Record};
    ///
    /// let record: Record<Level, 4> = Record::new_sized(Level::INFO, "app", "short");
    /// assert_eq!(record.with_text("abcdef").text(), Some("abcd"));
    /// ```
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

    /// Returns the record with `fields` as its named values, in order, in place of any it had.
    ///
    /// More than [`MAX_FIELDS`] does not compile. The check runs when the code is built, not in
    /// `cargo check`:
    ///
    /// ```compile_fail,E0080
    /// # use tutti_rt_log::{Level, Record, Value};
    /// let one = Value::from(1u8);
    /// let _ = Record::new(Level::INFO, "app", "four")
    ///     .with_fields([("a", one), ("b", one), ("c", one), ("d", one)]);
    /// ```
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_log::{Level, Record, Value};
    ///
    /// let record = Record::new(Level::INFO, "app", "note on").with_fields([("key", Value::from(69u8))]);
    /// assert_eq!(record.to_string(), "note on key=69");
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

    /// Returns the record with a copy of `text`, cut to `TEXT` bytes at a `char` boundary.
    ///
    /// A record with text is never counted as a repeat of another. To refuse a long text instead of
    /// cutting it, use [`Sender::try_send_text`](crate::Sender::try_send_text).
    ///
    /// # Examples
    ///
    /// This method cuts, and `try_send_text` refuses:
    ///
    /// ```
    /// use tutti_rt_log::{Level, Record, channel};
    ///
    /// let (sender, _receiver) = channel::<Level, 2>(4);
    /// let record = Record::new_sized(Level::INFO, "app", "cut");
    /// assert_eq!(record.with_text("abc").text(), Some("ab"));
    /// assert!(sender.try_send_text(record, "abc").is_err());
    ///
    /// // A two-byte character that does not fit is left out whole.
    /// assert_eq!(record.with_text("aé").text(), Some("a"));
    /// ```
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

    /// Returns the record with `source`: who logged it, numbered as the sender likes.
    ///
    /// [`Sender::flush`](crate::Sender::flush) replaces it.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_log::{Level, Record};
    ///
    /// let record = Record::new(Level::INFO, "app", "x").with_source(3).with_time(480);
    /// assert_eq!((record.source(), record.time()), (3, 480));
    /// ```
    #[must_use]
    pub const fn with_source(mut self, source: u64) -> Self {
        self.source = source;
        self
    }

    /// Returns the record with `time`: when it was logged, on the sender's clock and in its unit.
    ///
    /// A repeat keeps the time and source of the first record.
    ///
    /// See [`with_source`](Self::with_source) for an example.
    #[must_use]
    pub const fn with_time(mut self, time: u64) -> Self {
        self.time = time;
        self
    }

    /// Returns the severity its producer gave it.
    #[must_use]
    pub const fn severity(&self) -> S {
        self.severity
    }

    /// Returns what it is about: by default a module path, as a `tracing` target is.
    #[must_use]
    pub const fn target(&self) -> &'static str {
        self.target
    }

    /// Returns the message it was made with.
    #[must_use]
    pub const fn message(&self) -> &'static str {
        self.message
    }

    /// Returns where it was made: the caller of [`new`](Self::new), or the place of the panic for
    /// [`from_panic`](Record::from_panic).
    #[must_use]
    pub const fn location(&self) -> Location {
        self.location
    }

    /// Returns the named values, in order.
    #[must_use]
    pub fn fields(&self) -> &[(&'static str, Value)] {
        &self.fields[..usize::from(self.fields_len)]
    }

    /// Returns the copied text, or `None` if there is none.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        let len = usize::from(self.text_len?);
        // The bytes were copied from a `&str` and cut at a `char` boundary.
        core::str::from_utf8(&self.text[..len]).ok()
    }

    /// Returns who logged it.
    #[must_use]
    pub const fn source(&self) -> u64 {
        self.source
    }

    /// Returns when it was logged, on the sender's clock.
    #[must_use]
    pub const fn time(&self) -> u64 {
        self.time
    }

    /// Returns how many more times the same record was logged on its thread between two flushes.
    ///
    /// The same record has the same severity, target, message, location and values, and no text.
    #[must_use]
    pub const fn repeats(&self) -> u32 {
        self.repeats
    }

    /// Whether `other` is the same record logged again: the same severity, target, message,
    /// location and fields, and neither has text.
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
    /// Creates an error record for a caught panic.
    ///
    /// Its message is `"panicked"`, its location is the panic's, and its text is the start of the
    /// panic's message.
    ///
    /// # Examples
    ///
    /// ```
    /// use tutti_rt_log::{Level, Record};
    /// use tutti_rt_panic::{catch, install_hook};
    ///
    /// install_hook(); // the app's choice, once
    /// let payload = catch(|| panic!("lost the device")).unwrap_err();
    /// let record = Record::from_panic("app", &payload.site().unwrap());
    /// assert_eq!(record.severity(), Level::ERROR);
    /// assert_eq!(record.text(), Some("lost the device"));
    /// ```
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
