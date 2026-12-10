//! The Improv service: Wi-Fi provisioning over Bluetooth. `Adapter` connects the protocol in
//! `improv-wifi-embedded` to the Wi-Fi and settings services.

use core::fmt::Debug;

use esp_radio::ble::controller::BleConnector;
use improv_wifi_embedded::{
    AUTHORIZATION_MS, Credentials, RpcError, State,
    ble::{
        self, Address, Config, Diagnostic, ExternalController, Handler, NameKind, Networks,
        appearance,
    },
};

use super::{mapping, messages::SetupStatus, resources::Resources, task::Hardware};
use crate::services::{
    settings::{DeviceNames, NameError, SettingsHandle},
    wifi::{ScanError, WifiHandle},
};
use crate::{log, log_warn};

struct Adapter {
    resources: &'static Resources,
    wifi: WifiHandle,
    settings: SettingsHandle,
}

impl Adapter {
    fn names(&self) -> DeviceNames {
        self.settings
            .try_device_names()
            .expect("Improv starts after the settings are loaded")
    }
}

impl Handler for Adapter {
    fn is_connected(&self) -> bool {
        self.wifi.is_connected()
    }

    async fn wait_for_authorization(&self) {
        self.resources.authorization.wait().await;
    }

    fn submit_credentials(&self, credentials: Credentials) -> Result<(), RpcError> {
        self.wifi.submit(credentials).map_err(|_| RpcError::Unknown)
    }

    fn take_outcome(&self) -> Option<Result<(), RpcError>> {
        self.wifi.take_submission_outcome().map(mapping::outcome)
    }

    fn capabilities(&self) -> u8 {
        ble::CAPABILITY_IDENTIFY
            | ble::CAPABILITY_DEVICE_INFO
            | ble::CAPABILITY_SCAN
            | ble::CAPABILITY_HOSTNAME
    }

    fn identify(&self) -> Result<(), RpcError> {
        self.resources.identify.signal(());
        Ok(())
    }

    fn device_info(&self) -> (&'static str, &'static str, &'static str) {
        ("M5WeatherRelay", env!("CARGO_PKG_VERSION"), "ESP32-C6")
    }

    fn hostname(&self) -> heapless::String<255> {
        heapless::String::try_from(self.names().hostname()).expect("validated hostname fits")
    }

    fn device_name(&self) -> heapless::String<255> {
        heapless::String::try_from(self.names().device_name()).expect("validated name fits")
    }

    async fn scan(&self) -> Result<Networks, RpcError> {
        self.wifi
            .scan()
            .await
            .map(|access_points| mapping::networks(&access_points))
            .map_err(|ScanError| RpcError::Unknown)
    }

    async fn set_name(&self, kind: NameKind, value: &str) -> Result<(), RpcError> {
        let current = self.names();
        let names = match kind {
            NameKind::Hostname => DeviceNames::new(value, current.device_name()),
            NameKind::DeviceName => DeviceNames::new(current.hostname(), value),
        }
        .map_err(|error| match error {
            NameError::Hostname => RpcError::BadHostname,
            NameError::DeviceName => RpcError::InvalidPacket,
        })?;
        self.settings
            .set_device_names(names)
            .await
            .map_err(|_| RpcError::Unknown)
    }

    fn state_changed(&self, state: State) {
        self.resources
            .status
            .sender()
            .send(SetupStatus::from(state));
    }

    fn report_error(&self, context: &'static str, error: &dyn Debug) {
        log_warn!("BLE: {} failed: {:?}", context, error);
    }

    fn diagnostic(&self, event: Diagnostic) {
        if matches!(event, Diagnostic::ServiceInitialized { .. }) {
            self.resources.ready.publish();
        }
        log!("BLE: {:?}", event);
    }
}

pub(super) async fn run(
    hardware: Hardware,
    wifi: WifiHandle,
    settings: SettingsHandle,
    resources: &'static Resources,
) {
    let bluetooth = BleConnector::new(hardware.bluetooth, Default::default())
        .expect("BLE initialization failed");
    let controller = ExternalController::<_, 1>::new(bluetooth);
    let mac = esp_hal::efuse::base_mac_address();
    let mac = mac.as_bytes();
    let names = settings.device_names().await;
    let config = Config {
        random_address: Address::random([mac[5], mac[4], mac[3], mac[2], mac[1], mac[0] | 0xc0]),
        name: names.device_name(),
        appearance: &appearance::power_device::GENERIC_POWER_DEVICE,
        authorization_timeout_ms: AUTHORIZATION_MS,
    };
    let adapter = Adapter {
        resources,
        wifi,
        settings,
    };
    ble::run(controller, config, &adapter)
        .await
        .expect("Improv BLE initialization failed");
}
