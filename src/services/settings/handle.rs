//! The public API of the settings service.

use embassy_sync::{blocking_mutex::raw::CriticalSectionRawMutex as Raw, watch::Receiver};

use super::{
    ApiKey, DeviceNames, HomeSensor, KnownSensors, StorageStatus, UpdateError, WifiCredentials,
    messages::Request, resources::Resources,
};

pub type StorageStatusReceiver = Receiver<'static, Raw, StorageStatus, 1>;
pub type DeviceNamesReceiver = Receiver<'static, Raw, DeviceNames, 1>;
pub type HomeSensorReceiver = Receiver<'static, Raw, HomeSensor, 1>;

/// Reads the settings and requests changes to them. Changes are persisted before they are
/// published, so what a reader sees has been stored.
#[derive(Clone, Copy)]
pub struct SettingsHandle(&'static Resources);

impl SettingsHandle {
    pub const fn new(resources: &'static Resources) -> Self {
        Self(resources)
    }

    /// Waits until the settings are loaded and published.
    pub async fn ready(&self) {
        self.0.ready.wait().await;
    }

    /// The current device names, once the settings are loaded.
    pub async fn device_names(&self) -> DeviceNames {
        self.ready().await;
        self.0
            .device_names
            .try_get()
            .expect("device names precede readiness")
    }

    /// The current device names, or `None` before the settings are loaded.
    pub fn try_device_names(&self) -> Option<DeviceNames> {
        self.0.device_names.try_get()
    }

    /// The API key, once the settings are loaded; `None` while none is provisioned.
    pub async fn api_key(&self) -> Option<ApiKey> {
        self.ready().await;
        self.0.api_key.try_get()
    }

    /// The home sensor, once the settings are loaded; `None` while none has been chosen, so the
    /// first sensor heard is adopted.
    pub async fn home_sensor(&self) -> Option<HomeSensor> {
        self.ready().await;
        self.0.home_sensor.try_get()
    }

    /// The single subscriber to changes of the home sensor.
    pub fn home_sensor_changes(&self) -> HomeSensorReceiver {
        self.0
            .home_sensor
            .receiver()
            .expect("the home sensor has one subscriber")
    }

    /// The Wi-Fi credentials loaded at startup. Only the startup sequence takes them.
    pub async fn loaded_wifi(&self) -> Option<WifiCredentials> {
        self.0.loaded_wifi.wait().await
    }

    /// The sensors heard before the start. Only the RF service takes them.
    pub async fn loaded_sensors(&self) -> KnownSensors {
        self.0.loaded_sensors.wait().await
    }

    /// The single subscriber to changes of the device names.
    pub fn device_names_changes(&self) -> DeviceNamesReceiver {
        self.0
            .device_names
            .receiver()
            .expect("device names have one subscriber")
    }

    /// The single subscriber to the storage status.
    pub fn storage_status_changes(&self) -> StorageStatusReceiver {
        self.0
            .storage_status
            .receiver()
            .expect("storage status has one subscriber")
    }

    /// Persists credentials that connected successfully.
    pub async fn save_wifi(&self, credentials: WifiCredentials) -> Result<(), UpdateError> {
        self.call(Request::SaveWifi(credentials)).await
    }

    pub async fn set_device_names(&self, names: DeviceNames) -> Result<(), UpdateError> {
        self.call(Request::SetDeviceNames(names)).await
    }

    /// Persists the choice of the home sensor and publishes it to its subscriber.
    pub async fn set_home_sensor(&self, home_sensor: HomeSensor) -> Result<(), UpdateError> {
        self.call(Request::SetHomeSensor(home_sensor)).await
    }

    /// Persists the sensors heard so far, for the next start.
    pub async fn set_known_sensors(&self, sensors: KnownSensors) -> Result<(), UpdateError> {
        self.call(Request::SetKnownSensors(sensors)).await
    }

    /// Replaces the API key if `expected` is still the current one; with no key provisioned,
    /// that is `None`. Deciding whether the caller may do so is up to the caller.
    pub async fn set_api_key(
        &self,
        expected: Option<ApiKey>,
        key: ApiKey,
    ) -> Result<(), UpdateError> {
        self.call(Request::SetApiKey { expected, key }).await
    }

    /// Erases all settings, then the device restarts after a short delay. Works even when the
    /// storage has failed. Only after physical confirmation.
    pub async fn reset(&self) -> Result<(), UpdateError> {
        self.call(Request::Reset).await
    }

    async fn call(&self, request: Request) -> Result<(), UpdateError> {
        self.0.requests.call(request).await
    }
}
