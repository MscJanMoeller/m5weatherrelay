//! The statically allocated state of the clock service.

use core::cell::Cell;

use embassy_sync::blocking_mutex::{Mutex, raw::CriticalSectionRawMutex as Raw};

use super::wall_clock::WallClock;

/// Allocate one as a `static` and hand it to the `ClockHandle`.
pub struct Resources {
    pub(super) clock: Mutex<Raw, Cell<WallClock>>,
}

impl Resources {
    pub const fn new() -> Self {
        Self {
            clock: Mutex::new(Cell::new(WallClock::new())),
        }
    }
}
