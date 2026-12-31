//! The ESPHome service: `Context` supplies shared state to the API listeners and discovery task.
//! The session protocol is in `esphome-api-embedded`; `entities` map the relay to its entities.

use embassy_futures::join::join3;
use embassy_net::Stack;
use esp_hal::{
    efuse::{self, InterfaceMacAddress},
    rng::Rng,
};

use super::{
    discovery, listener,
    resources::Resources,
    task::{Hardware, Peers},
};
use crate::platform::crash::Report;
use crate::services::{
    clock::ClockHandle, rf::RfHandle, settings::SettingsHandle, wifi::WifiHandle,
};

/// Shared state the listeners and discovery task need; all of it is `Copy`.
#[derive(Clone, Copy)]
pub(super) struct Context {
    pub(super) stack: Stack<'static>,
    pub(super) rng: Rng,
    pub(super) mac: [u8; 6],
    pub(super) rf: RfHandle,
    pub(super) settings: SettingsHandle,
    pub(super) clock: ClockHandle,
    pub(super) wifi: WifiHandle,
    pub(super) report: &'static Report,
    pub(super) resources: &'static Resources,
}

impl Context {
    pub(super) fn new(
        hardware: Hardware,
        peers: Peers,
        report: &'static Report,
        resources: &'static Resources,
    ) -> Self {
        Self {
            stack: hardware.stack,
            rng: Rng::new(),
            mac: efuse::interface_mac_address(InterfaceMacAddress::Station)
                .as_bytes()
                .try_into()
                .expect("a MAC address has 6 bytes"),
            rf: peers.rf,
            settings: peers.settings,
            clock: peers.clock,
            wifi: peers.wifi,
            report,
            resources,
        }
    }

    pub(super) async fn run(self) {
        let [first, second] = self.resources.listener_buffers.take();
        self.resources.ready.publish();
        join3(
            listener::listen(self, first),
            listener::listen(self, second),
            discovery::run(self),
        )
        .await;
    }
}
