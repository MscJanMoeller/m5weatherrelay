//! The Embassy tasks of the Wi-Fi service.

use embassy_net::{Runner, Stack};
use esp_radio::wifi::{Interface, WifiController};

use super::{resources::Resources, service::Service};
use crate::services::settings::SettingsHandle;

/// What the Wi-Fi service owns: the radio, and the network stack that runs on top of it.
/// `stack` is a shared handle, which the services that open sockets get as well.
pub struct Hardware {
    pub controller: WifiController<'static>,
    pub stack: Stack<'static>,
}

#[embassy_executor::task]
pub async fn task(
    hardware: Hardware,
    settings: SettingsHandle,
    resources: &'static Resources,
) -> ! {
    Service::new(hardware, settings, resources).run().await
}

/// Runs the network stack over the station interface.
#[embassy_executor::task]
pub async fn network_task(mut runner: Runner<'static, Interface>) -> ! {
    runner.run().await
}
