//! The statically allocated communication primitives of the HMI service.

use crate::services::Ready;

/// Allocate one as a `static` and hand it to the `HmiHandle` and the task. The front panel only
/// follows the other services, so readiness is all it publishes.
pub struct Resources {
    pub(super) ready: Ready,
}

impl Resources {
    pub const fn new() -> Self {
        Self {
            ready: Ready::new(),
        }
    }
}
