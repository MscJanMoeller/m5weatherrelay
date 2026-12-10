//! The typed messages of the settings service.

#[cfg(target_arch = "riscv32")]
use super::{ApiKey, DeviceNames, HomeSensor, WifiCredentials};

/// Availability of the encrypted settings storage.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StorageStatus {
    /// Settings have not been loaded yet.
    #[default]
    Loading,
    /// Settings can be read and written.
    Available,
    /// Settings cannot be used; changes are not persisted until reset or reboot.
    Failed,
}

/// Why a requested change was not made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateError {
    /// The change could not be persisted; the service logs the cause.
    StorageFailed,
    /// The API key is no longer the one the request was based on.
    KeyReplaced,
}

#[cfg(target_arch = "riscv32")]
pub(super) enum Request {
    /// Persist credentials that connected successfully.
    SaveWifi(WifiCredentials),
    /// Persist and apply new names.
    SetDeviceNames(DeviceNames),
    /// Persist and apply the choice of the home sensor.
    SetHomeSensor(HomeSensor),
    /// Persist the key of the Home Assistant API, unless `expected` is no longer the current key.
    SetApiKey {
        expected: Option<ApiKey>,
        key: ApiKey,
    },
    /// Erase all settings and reboot. Only after physical confirmation.
    Reset,
}
