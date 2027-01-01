//! The Embassy task of the RF service.

use esp_hal::gpio::{Input, Output};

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

#[embassy_executor::task]
pub async fn task(
    hardware: Hardware,
    settings: SettingsHandle,
    resources: &'static Resources,
) -> ! {
    Service::new(hardware, settings, resources)
        .await
        .run()
        .await
}
