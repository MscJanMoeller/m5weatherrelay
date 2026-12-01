//! The public API of the ESPHome service.

use super::resources::Resources;

/// Controls the Home Assistant API.
#[derive(Clone, Copy)]
pub struct EsphomeHandle(&'static Resources);

impl EsphomeHandle {
    pub const fn new(resources: &'static Resources) -> Self {
        Self(resources)
    }

    /// Waits until the API is announced and accepts connections.
    pub async fn ready(&self) {
        self.0.ready.wait().await;
    }

    /// Lets a client provision the key of a device that has none yet, for a limited time. Only
    /// after physical confirmation.
    pub fn open_provisioning_window(&self) {
        self.0.open_provisioning_window();
    }
}
