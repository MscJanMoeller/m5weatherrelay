//! The Embassy task of the RF service.

use esp_hal::gpio::{Input, Output};
use rf_sensor::model::DeviceId;

use super::{resources::Resources, service::Service};
use crate::platform::{I2cDevice, SpiBus};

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
    /// The sensor the front panel shows first. Set it to the complete identity printed when a
    /// sensor is first received.
    pub home_sensor: Option<DeviceId>,
    /// How long a sensor may stay silent before its values are stale, if known.
    pub stale_after_ms: Option<u64>,
}

#[embassy_executor::task]
pub async fn task(hardware: Hardware, config: Config, resources: &'static Resources) -> ! {
    Service::new(hardware, config, resources).await.run().await
}
