//! The public API of the Improv service.

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex as Raw, watch::Receiver};

use super::{messages::SetupStatus, resources::Resources};

pub type SetupStatusReceiver = Receiver<'static, Raw, SetupStatus, 1>;

/// Authorizes and follows the Wi-Fi setup over Bluetooth.
#[derive(Clone, Copy)]
pub struct ImprovHandle(&'static Resources);

impl ImprovHandle {
    pub const fn new(resources: &'static Resources) -> Self {
        Self(resources)
    }

    /// Waits until the Bluetooth service is initialized.
    pub async fn ready(&self) {
        self.0.ready.wait().await;
    }

    /// Lets a client set up the Wi-Fi, for a limited time. Only after physical confirmation.
    pub fn authorize(&self) {
        self.0.authorization.signal(());
    }

    /// The single subscriber to the setup status.
    pub fn setup_status_changes(&self) -> SetupStatusReceiver {
        self.0
            .status
            .receiver()
            .expect("the setup status has one subscriber")
    }

    /// Whether a client asked the device to identify itself since the last call.
    pub fn take_identify_request(&self) -> bool {
        self.0.identify.try_take().is_some()
    }
}
