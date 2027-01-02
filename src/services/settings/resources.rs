//! The statically allocated communication primitives of the settings service.

use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex as Raw, signal::Signal, watch::Watch,
};

use super::{
    ApiKey, DeviceNames, HomeSensor, KnownSensors, StorageStatus, UpdateError, WifiCredentials,
    messages::Request,
};
use crate::services::{Call, Ready};

/// Allocate one as a `static` and hand it to the `SettingsHandle` and the task.
pub struct Resources {
    pub(super) requests: Call<Request, Result<(), UpdateError>>,
    pub(super) ready: Ready,
    pub(super) device_names: Watch<Raw, DeviceNames, 1>,
    /// Holds a value only once a home sensor has been chosen; until then the first sensor heard
    /// is adopted.
    pub(super) home_sensor: Watch<Raw, HomeSensor, 1>,
    /// Holds a value only once a key has been provisioned.
    pub(super) api_key: Watch<Raw, ApiKey, 1>,
    pub(super) storage_status: Watch<Raw, StorageStatus, 1>,
    /// The Wi-Fi credentials stored at startup, signalled once for the startup sequence.
    pub(super) loaded_wifi: Signal<Raw, Option<WifiCredentials>>,
    /// The sensors heard before the start, signalled once for the RF service.
    pub(super) loaded_sensors: Signal<Raw, KnownSensors>,
}

impl Resources {
    pub const fn new() -> Self {
        Self {
            requests: Call::new(),
            ready: Ready::new(),
            device_names: Watch::new(),
            home_sensor: Watch::new(),
            api_key: Watch::new(),
            storage_status: Watch::new_with(StorageStatus::Loading),
            loaded_wifi: Signal::new(),
            loaded_sensors: Signal::new(),
        }
    }
}
