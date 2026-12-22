//! The logging macros: `tracing`'s syntax, with a literal message and no formatting.

/// Logs a record at a level on this thread: `event!(Level::WARN, name = value, .., "message")`, or
/// with `target: "target",` first. Without one, the target is the calling module's path. The
/// location is the macro's call site.
///
/// The message is a string literal, never formatted. Each value is `name = expression`, where the
/// name is an identifier and the expression converts into a [`Value`](crate::Value) (a primitive
/// integer, float or `bool`); `tracing`'s dotted names, `?` and `%` sigils and shorthand `x` are
/// not taken. At most [`MAX_FIELDS`](crate::MAX_FIELDS) values build; the check runs when the code
/// is built, not in `cargo check`.
///
/// The level is evaluated once, and nothing else when it is above this thread's
/// [maximum](crate::max_level). Never allocates, locks or waits. Call the macros by path
/// (`tutti_rt_log::warn!`) in a module that also imports `log` or `tracing`.
///
/// A message that is not a string literal does not build, and says what the macros take:
///
/// ```compile_fail
/// let message = "not a literal";
/// tutti_rt_log::warn!(message);
/// ```
///
/// More values than [`MAX_FIELDS`](crate::MAX_FIELDS) do not build:
///
/// ```compile_fail,E0080
/// tutti_rt_log::warn!(a = 1u8, b = 2u8, c = 3u8, d = 4u8, "four");
/// ```
///
/// ```
/// use tutti_rt_log::{Level, LevelFilter};
///
/// tutti_rt_log::set_max_level(LevelFilter::WARN);
/// tutti_rt_log::event!(Level::WARN, channel = 2u32, "a sample was not finite");
/// tutti_rt_log::event!(target: "my_synth::voice", Level::ERROR, "voice stolen");
/// ```
#[macro_export]
macro_rules! event {
    (target: $target:expr, $level:expr, $($name:ident = $value:expr,)* $message:literal $(,)?) => {{
        let level: $crate::Level = $level;
        if $crate::enabled(level) {
            $crate::log(
                <$crate::Record>::new(level, $target, $message).with_fields([$((
                    ::core::stringify!($name),
                    <$crate::Value as ::core::convert::From<_>>::from($value),
                )),*]),
            );
        }
    }};
    ($level:expr, $($name:ident = $value:expr,)* $message:literal $(,)?) => {
        $crate::event!(target: ::core::module_path!(), $level, $($name = $value,)* $message)
    };
    ($($rest:tt)*) => {
        ::core::compile_error!(
            "tutti_rt_log's macros take an optional `target: expression,`, then `name = value,` pairs, \
             then a string literal message, which is never formatted"
        )
    };
}

/// Logs an error record on this thread: [`event!`] at [`Level::ERROR`](crate::Level::ERROR).
///
/// ```
/// tutti_rt_log::error!(node = 3u64, "a node panicked");
/// ```
#[macro_export]
macro_rules! error {
    (target: $target:expr, $($rest:tt)+) => {
        $crate::event!(target: $target, $crate::Level::ERROR, $($rest)+)
    };
    ($($rest:tt)+) => {
        $crate::event!($crate::Level::ERROR, $($rest)+)
    };
}

/// Logs a warning record on this thread: [`event!`] at [`Level::WARN`](crate::Level::WARN).
///
/// ```
/// tutti_rt_log::warn!(channel = 1u32, "a sample was not finite");
/// ```
#[macro_export]
macro_rules! warn {
    (target: $target:expr, $($rest:tt)+) => {
        $crate::event!(target: $target, $crate::Level::WARN, $($rest)+)
    };
    ($($rest:tt)+) => {
        $crate::event!($crate::Level::WARN, $($rest)+)
    };
}

/// Logs an information record on this thread: [`event!`] at [`Level::INFO`](crate::Level::INFO).
///
/// ```
/// tutti_rt_log::info!("a voice started");
/// ```
#[macro_export]
macro_rules! info {
    (target: $target:expr, $($rest:tt)+) => {
        $crate::event!(target: $target, $crate::Level::INFO, $($rest)+)
    };
    ($($rest:tt)+) => {
        $crate::event!($crate::Level::INFO, $($rest)+)
    };
}

/// Logs a debugging record on this thread: [`event!`] at [`Level::DEBUG`](crate::Level::DEBUG).
///
/// ```
/// tutti_rt_log::debug!(voices = 8u32, "voices in use");
/// ```
#[macro_export]
macro_rules! debug {
    (target: $target:expr, $($rest:tt)+) => {
        $crate::event!(target: $target, $crate::Level::DEBUG, $($rest)+)
    };
    ($($rest:tt)+) => {
        $crate::event!($crate::Level::DEBUG, $($rest)+)
    };
}

/// Logs a tracing record on this thread: [`event!`] at [`Level::TRACE`](crate::Level::TRACE).
///
/// ```
/// tutti_rt_log::trace!(frame = 480u64, "block started");
/// ```
#[macro_export]
macro_rules! trace {
    (target: $target:expr, $($rest:tt)+) => {
        $crate::event!(target: $target, $crate::Level::TRACE, $($rest)+)
    };
    ($($rest:tt)+) => {
        $crate::event!($crate::Level::TRACE, $($rest)+)
    };
}
