//! The statically allocated communication primitives of the Improv service.

use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex as Raw, signal::Signal, watch::Watch,
};

use super::messages::SetupStatus;
use crate::services::Ready;

/// Allocate one as a `static` and hand it to the `ImprovHandle` and the task.
pub struct Resources {
    pub(super) ready: Ready,
    pub(super) authorization: Signal<Raw, ()>,
    /// Followed by the front panel only.
    pub(super) status: Watch<Raw, SetupStatus, 1>,
    pub(super) identify: Signal<Raw, ()>,
}

impl Resources {
    pub const fn new() -> Self {
        Self {
            ready: Ready::new(),
            authorization: Signal::new(),
            status: Watch::new_with(SetupStatus::Idle),
            identify: Signal::new(),
        }
    }
}
