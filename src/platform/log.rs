//! Console logging: every line starts with the time since boot, so the order and spacing of
//! events from different services can be read from the log.
//!
//! Lines also go to a ring of recent ones, which a service can follow to forward them, as the
//! ESPHome API does to Home Assistant.

use core::cell::RefCell;

use embassy_sync::{
    blocking_mutex::{Mutex, raw::CriticalSectionRawMutex as Raw},
    watch::{Receiver, Watch},
};

use super::logbuf::Ring;
pub use super::logbuf::{Level, Line, Next};

/// How many recent lines are kept for readers that fall behind.
const RING_LINES: usize = 24;
/// How many readers can follow the log at once.
pub const READERS: usize = 2;

static RING: Mutex<Raw, RefCell<Ring<RING_LINES>>> = Mutex::new(RefCell::new(Ring::new()));
/// Carries the number of lines logged, so that a reader wakes up when there are more.
static LOGGED: Watch<Raw, u64, READERS> = Watch::new_with(0);

/// Prints one line, prefixed with the time since boot as `[seconds.millis]`, and keeps it for
/// the readers of the log.
///
/// The clock is the chip's system timer, which runs from boot and needs no initialization, so
/// it also stamps the first lines. A line is written in one piece, so lines from different
/// tasks do not interleave. Warnings and errors are marked as such on the console.
pub fn write(level: Level, args: core::fmt::Arguments<'_>) {
    let millis = esp_hal::time::Instant::now()
        .duration_since_epoch()
        .as_millis();
    let mark = match level {
        Level::Error => "ERROR ",
        Level::Warn => "WARN ",
        Level::Info => "",
    };
    esp_println::println!(
        "[{:>5}.{:03}] {}{}",
        millis / 1000,
        millis % 1000,
        mark,
        args
    );
    let logged = RING.lock(|ring| ring.borrow_mut().push(Line::new(level, args)));
    LOGGED.sender().send(logged);
}

/// The place after the last line: a reader that starts here sees only later lines.
pub fn head() -> u64 {
    RING.lock(|ring| ring.borrow().head())
}

/// Copies the line at `cursor` to `out`; see [`Ring::next`](super::logbuf::Ring::next).
pub fn next(cursor: &mut u64, out: &mut Line) -> Option<Next> {
    RING.lock(|ring| ring.borrow().next(cursor, out))
}

/// Wakes up when lines were logged since the last time it was looked at.
///
/// # Panics
///
/// If more than [`READERS`] follow the log at once.
pub fn follow() -> Receiver<'static, Raw, u64, READERS> {
    let mut logged = LOGGED
        .receiver()
        .expect("more readers follow the log than the Watch has receivers");
    // The lines logged so far are not news.
    logged.try_get();
    logged
}

/// `println!` with a time since boot in front; see [`platform::log::write`](crate::platform::log::write).
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::platform::log::write($crate::platform::log::Level::Info, format_args!($($arg)*))
    };
}

/// Like [`log!`] for something that went wrong but the device copes with.
#[macro_export]
macro_rules! log_warn {
    ($($arg:tt)*) => {
        $crate::platform::log::write($crate::platform::log::Level::Warn, format_args!($($arg)*))
    };
}

/// Like [`log!`] for something that went wrong so that a feature does not work.
#[macro_export]
macro_rules! log_error {
    ($($arg:tt)*) => {
        $crate::platform::log::write($crate::platform::log::Level::Error, format_args!($($arg)*))
    };
}
