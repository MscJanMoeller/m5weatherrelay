//! Console logging: every line starts with the time since boot, so the order and spacing of
//! events from different services can be read from the log.

/// Prints one line, prefixed with the time since boot as `[seconds.millis]`.
///
/// The clock is the chip's system timer, which runs from boot and needs no initialization, so
/// it also stamps the first lines. A line is written in one piece, so lines from different
/// tasks do not interleave.
pub fn line(args: core::fmt::Arguments<'_>) {
    let millis = esp_hal::time::Instant::now()
        .duration_since_epoch()
        .as_millis();
    esp_println::println!("[{:>5}.{:03}] {}", millis / 1000, millis % 1000, args);
}

/// `println!` with a time since boot in front; see [`platform::log::line`](crate::platform::log::line).
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::platform::log::line(format_args!($($arg)*))
    };
}
