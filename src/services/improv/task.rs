//! The Embassy task of the Improv service.

use esp_hal::peripherals::BT;

use super::{resources::Resources, service};
use crate::services::{settings::SettingsHandle, wifi::WifiHandle};

/// The peripherals the Improv service owns.
pub struct Hardware {
    pub bluetooth: BT<'static>,
}

#[embassy_executor::task]
pub async fn task(
    hardware: Hardware,
    wifi: WifiHandle,
    settings: SettingsHandle,
    resources: &'static Resources,
) {
    service::run(hardware, wifi, settings, resources).await
}
