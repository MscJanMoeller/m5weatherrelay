//! The ESPHome service: `Context` supplies shared state to the API listeners and discovery task.
//! The session protocol is in `esphome-api-embedded`; `entities` map the measurements.

use embassy_futures::join::join3;
use embassy_net::Stack;
use esp_hal::{
    efuse::{self, InterfaceMacAddress},
    rng::Rng,
};

use super::{discovery, listener, resources::Resources, task::Hardware};
use crate::services::{rf::RfHandle, settings::SettingsHandle};

/// Shared state the listeners and discovery task need; all of it is `Copy`.
#[derive(Clone, Copy)]
pub(super) struct Context {
    pub(super) stack: Stack<'static>,
    pub(super) rng: Rng,
    pub(super) mac: [u8; 6],
    pub(super) rf: RfHandle,
    pub(super) settings: SettingsHandle,
    pub(super) resources: &'static Resources,
}

impl Context {
    pub(super) fn new(
        hardware: Hardware,
        rf: RfHandle,
        settings: SettingsHandle,
        resources: &'static Resources,
    ) -> Self {
        Self {
            stack: hardware.stack,
            rng: Rng::new(),
            mac: efuse::interface_mac_address(InterfaceMacAddress::Station)
                .as_bytes()
                .try_into()
                .expect("a MAC address has 6 bytes"),
            rf,
            settings,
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
