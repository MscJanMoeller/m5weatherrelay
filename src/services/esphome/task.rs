//! The Embassy task of the ESPHome service.

use embassy_net::Stack;

use super::{resources::Resources, service::Context};
use crate::platform::crash::Report;
use crate::services::{
    clock::ClockHandle, rf::RfHandle, settings::SettingsHandle, wifi::WifiHandle,
};

/// What the ESPHome service owns: the network stack's sockets. `stack` is a shared handle; the
/// Wi-Fi service runs it.
pub struct Hardware {
    pub stack: Stack<'static>,
}

/// The services whose state the ESPHome service shows and whose settings it changes.
#[derive(Clone, Copy)]
pub struct Peers {
    pub rf: RfHandle,
    pub settings: SettingsHandle,
    pub clock: ClockHandle,
    pub wifi: WifiHandle,
}

#[embassy_executor::task]
pub async fn task(
    hardware: Hardware,
    peers: Peers,
    report: &'static Report,
    resources: &'static Resources,
) {
    Context::new(hardware, peers, report, resources).run().await
}
