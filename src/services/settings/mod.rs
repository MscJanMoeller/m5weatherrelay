//! Device settings: the validated values, their persistence in the encrypted store, and the
//! service that owns the flash and the eFuse key.
//!
//! The public API is what this module re-exports: the `SettingsHandle` and its receivers, the
//! `Resources`, `Hardware` and `task` that `main` wires up, and the values the handle
//! exchanges (`DeviceNames`, `WifiCredentials`, `ApiKey`, `StorageStatus`, `UpdateError`).
//!
//! `types` are the validated values and `record` is the store itself, independent of the
//! hardware. Everything else needs the firmware target: `storage` binds the store to the
//! flash and the eFuse key, and `service` runs it behind the handle.

mod messages;
mod record;
mod types;

#[cfg(target_arch = "riscv32")]
mod handle;
#[cfg(target_arch = "riscv32")]
mod resources;
#[cfg(target_arch = "riscv32")]
mod service;
#[cfg(target_arch = "riscv32")]
mod storage;
#[cfg(target_arch = "riscv32")]
mod task;

pub use messages::{StorageStatus, UpdateError};
pub use types::{
    ApiKey, DEVICE_NAME_CAPACITY, DeviceNames, HOSTNAME_CAPACITY, HomeSensor, KnownSensors,
    NameError, SensorId, WifiCredentials,
};

#[cfg(target_arch = "riscv32")]
pub use handle::{DeviceNamesReceiver, HomeSensorReceiver, SettingsHandle, StorageStatusReceiver};
#[cfg(target_arch = "riscv32")]
pub use resources::Resources;
#[cfg(target_arch = "riscv32")]
pub use task::{Hardware, task};
