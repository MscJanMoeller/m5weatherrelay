use core::{fmt::Debug, sync::atomic::Ordering};

use esp_radio::ble::controller::BleConnector;
use improv_wifi_embedded::{
    AUTHORIZATION_MS, Credentials, RpcError, State,
    ble::{
        self, Address, Config, Diagnostic, ExternalController, Handler, NameKind, Networks,
        appearance,
    },
};
use m5weatherrelay::settings::names::{NameError, Names};

use crate::network::{
    self, CONTROL, CREDENTIALS, Control, IDENTIFY, NAME_OUTCOME, OUTCOME, Outcome, SCAN_OUTCOME,
    SETUP, SETUP_STATUS, WIFI_CONNECTED,
};

struct App;

impl Handler for App {
    fn is_connected(&self) -> bool {
        WIFI_CONNECTED.load(Ordering::Relaxed)
    }

    async fn wait_for_authorization(&self) {
        SETUP.wait().await;
    }

    fn submit_credentials(&self, credentials: Credentials) -> Result<(), RpcError> {
        CREDENTIALS
            .try_send(credentials)
            .map_err(|_| RpcError::Unknown)
    }

    fn take_outcome(&self) -> Option<Result<(), RpcError>> {
        OUTCOME.try_take().map(|outcome| match outcome {
            Outcome::Connected => Ok(()),
            Outcome::ConnectionFailed => Err(RpcError::UnableToConnect),
            Outcome::StorageFailed => Err(RpcError::Unknown),
        })
    }

    fn capabilities(&self) -> u8 {
        ble::CAPABILITY_IDENTIFY
            | ble::CAPABILITY_DEVICE_INFO
            | ble::CAPABILITY_SCAN
            | ble::CAPABILITY_HOSTNAME
    }

    fn identify(&self) -> Result<(), RpcError> {
        IDENTIFY.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn device_info(&self) -> (&'static str, &'static str, &'static str) {
        ("M5WeatherRelay", env!("CARGO_PKG_VERSION"), "ESP32-C6")
    }

    fn hostname(&self) -> heapless::String<255> {
        heapless::String::try_from(network::names().hostname()).expect("validated hostname fits")
    }

    fn device_name(&self) -> heapless::String<255> {
        heapless::String::try_from(network::names().device_name()).expect("validated name fits")
    }

    async fn scan(&self) -> Result<Networks, RpcError> {
        SCAN_OUTCOME.try_take();
        CONTROL.try_send(Control::Scan).map_err(|_| {
            esp_println::println!("Wi-Fi: Improv scan request rejected; control queue is busy");
            RpcError::Unknown
        })?;
        SCAN_OUTCOME.wait().await
    }

    async fn set_name(&self, kind: NameKind, value: &str) -> Result<(), RpcError> {
        let current = network::names();
        let names = match kind {
            NameKind::Hostname => Names::new(value, current.device_name()),
            NameKind::DeviceName => Names::new(current.hostname(), value),
        }
        .map_err(|error| match error {
            NameError::Hostname => RpcError::BadHostname,
            NameError::DeviceName => RpcError::InvalidPacket,
        })?;
        NAME_OUTCOME.try_take();
        CONTROL
            .try_send(Control::SetNames(names))
            .map_err(|_| RpcError::Unknown)?;
        NAME_OUTCOME.wait().await
    }

    fn state_changed(&self, state: State) {
        let status = match state {
            State::Authorized => 1,
            State::Provisioning => 2,
            _ => 0,
        };
        SETUP_STATUS.store(status, Ordering::Relaxed);
    }

    fn report_error(&self, context: &'static str, error: &dyn Debug) {
        esp_println::println!("BLE: {} failed: {:?}", context, error);
    }

    fn diagnostic(&self, event: Diagnostic) {
        esp_println::println!("BLE: {:?}", event);
    }
}

pub async fn run(controller: ExternalController<BleConnector<'static>, 1>) {
    let mac = esp_hal::efuse::base_mac_address();
    let mac = mac.as_bytes();
    let names = network::names();
    let config = Config {
        random_address: Address::random([mac[5], mac[4], mac[3], mac[2], mac[1], mac[0] | 0xc0]),
        name: names.device_name(),
        appearance: &appearance::power_device::GENERIC_POWER_DEVICE,
        authorization_timeout_ms: AUTHORIZATION_MS,
    };
    ble::run(controller, config, &App)
        .await
        .expect("Improv BLE initialization failed");
}
