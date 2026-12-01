//! The statically allocated communication primitives of the RF service.

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex as Raw, watch::Watch};

use super::measurements::Measurements;
use crate::services::Ready;

/// The Home Assistant API's listeners and the front panel each follow the measurements.
pub(super) const MEASUREMENT_READERS: usize = 3;

/// Allocate one as a `static` and hand it to the `RfHandle` and the task.
pub struct Resources {
    pub(super) ready: Ready,
    /// The latest snapshot of all measurements; the first one is published as the task starts.
    pub(super) measurements: Watch<Raw, Measurements, MEASUREMENT_READERS>,
}

impl Resources {
    pub const fn new() -> Self {
        Self {
            ready: Ready::new(),
            measurements: Watch::new(),
        }
    }
}
