//! The Embassy task of the ESPHome service.

use embassy_net::Stack;

use super::{resources::Resources, service::Context};
use crate::services::{rf::RfHandle, settings::SettingsHandle};

/// What the ESPHome service owns: the network stack's sockets. `stack` is a shared handle; the
/// Wi-Fi service runs it.
pub struct Hardware {
    pub stack: Stack<'static>,
}

#[embassy_executor::task]
pub async fn task(
    hardware: Hardware,
    rf: RfHandle,
    settings: SettingsHandle,
    resources: &'static Resources,
) {
    Context::new(hardware, rf, settings, resources).run().await
}
