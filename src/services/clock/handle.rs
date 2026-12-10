//! The public API of the clock service.

use core::cell::Cell;

use embassy_time::Instant;

use super::{resources::Resources, wall_clock::WallClock};

/// Sets and reads the wall clock.
#[derive(Clone, Copy)]
pub struct ClockHandle(&'static Resources);

impl ClockHandle {
    pub const fn new(resources: &'static Resources) -> Self {
        Self(resources)
    }

    /// Tells the clock that it is `unix_seconds` now.
    pub fn set_unix_seconds(&self, unix_seconds: u64) {
        let now_ms = Instant::now().as_millis();
        self.0.clock.lock(|clock| {
            let mut updated = clock.get();
            updated.set(unix_seconds, now_ms);
            clock.set(updated);
        });
    }

    /// The Unix time at `monotonic_ms`, a time of `embassy_time::Instant::as_millis`, such as when
    /// a sensor was last heard. `None` until a client has set the clock.
    pub fn unix_seconds_at(&self, monotonic_ms: u64) -> Option<u64> {
        self.wall_clock().unix_seconds_at(monotonic_ms)
    }

    /// A copy of the clock, for working out many times without locking it each time.
    pub fn wall_clock(&self) -> WallClock {
        self.0.clock.lock(Cell::get)
    }
}
