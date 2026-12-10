//! The Embassy task of the RF service.

use esp_hal::gpio::{Input, Output};
use rf_sensor::model::DeviceId;

use super::{resources::Resources, service::Service};
use crate::{
    platform::{I2cDevice, SpiBus},
    services::settings::SettingsHandle,
};

/// The peripherals the RF service owns, as `main` configured them: the chip select idles high
/// before any service uses the shared bus, and the I/O expander is already initialized.
pub struct Hardware {
    pub bus: &'static SpiBus,
    pub chip_select: Output<'static>,
    pub irq: Input<'static>,
    pub busy: Input<'static>,
    /// Switches the radio's front end through the I/O expander.
    pub io_expander: I2cDevice,
}

pub struct Config {
    /// The sensor the front panel shows first until a choice is stored. Set it to the complete
    /// identity printed when a sensor is first received.
    pub home_sensor: Option<DeviceId>,
}

#[embassy_executor::task]
pub async fn task(
    hardware: Hardware,
    config: Config,
    settings: SettingsHandle,
    resources: &'static Resources,
) -> ! {
    Service::new(hardware, config, settings, resources)
        .await
        .run()
        .await
}
