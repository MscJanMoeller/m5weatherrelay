//! The public API of the HMI service.

use super::resources::Resources;

/// The front panel. Nothing commands it: it follows the other services.
#[derive(Clone, Copy)]
pub struct HmiHandle(&'static Resources);

impl HmiHandle {
    pub const fn new(resources: &'static Resources) -> Self {
        Self(resources)
    }

    /// Waits until the display is initialized.
    pub async fn ready(&self) {
        self.0.ready.wait().await;
    }
}
