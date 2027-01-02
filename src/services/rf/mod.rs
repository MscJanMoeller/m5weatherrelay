//! RF reception: the SX1262 radio and the enabled sensors.
//!
//! The public API is what this module re-exports: the `RfHandle` and its
//! `MeasurementsReceiver`, the `Measurements` it publishes (with `Device` and `Freshness`),
//! and the `Resources`, `Hardware` and `task` that `main` wires up.
//!
//! `sensors` is the registry of enabled sensors, `measurements` is what they report and
//! `health` decides when the radio is restarted; all are target independent. `service` runs the
//! radio on the hardware.

use rf_receiver::sx1262::{BoardConfig, RegulatorMode, TcxoVoltage};

mod health;
mod measurements;
mod sensors;

#[cfg(target_arch = "riscv32")]
mod handle;
#[cfg(target_arch = "riscv32")]
mod resources;
#[cfg(target_arch = "riscv32")]
mod service;
#[cfg(target_arch = "riscv32")]
mod task;

pub use measurements::{DEVICE_CAPACITY, Device, Freshness, Measurements, Reception};
pub use sensors::{known_sensors, resolve_sensor, restore_sensors, sensor_identity};

#[cfg(target_arch = "riscv32")]
pub use {
    handle::{MeasurementsReceiver, RfHandle},
    resources::Resources,
    task::{Hardware, task},
};

/// The Unit C6L's radio is clocked by a 3 V TCXO and has no DC-DC inductor.
pub const RADIO_BOARD: BoardConfig = BoardConfig {
    tcxo: Some(TcxoVoltage::V3_0),
    regulator: RegulatorMode::LdoOnly,
};

/// What other services' tests need to build `Measurements` without a radio.
#[cfg(test)]
pub(crate) mod test_support {
    pub(crate) use super::{
        measurements::test_support::*,
        sensors::{registry, test_support::ws90_packet},
    };
}
