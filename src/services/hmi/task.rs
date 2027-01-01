//! The Embassy task of the HMI service.

use embassy_net::Stack;
use esp_hal::gpio::Output;

use super::{resources::Resources, service::Service};
use crate::{
    platform::{I2cDevice, SpiBus},
    services::{
        esphome::EsphomeHandle, improv::ImprovHandle, rf::RfHandle, settings::SettingsHandle,
        wifi::WifiHandle,
    },
};

/// The peripherals the HMI service owns, as `main` configured them: the chip select idles high
/// before any service uses the shared bus, the reset is held low until the service releases it
/// and the I/O expander is already initialized.
pub struct Hardware {
    pub bus: &'static SpiBus,
    pub chip_select: Output<'static>,
    pub data_command: Output<'static>,
    pub reset: Output<'static>,
    /// Reads the button through the I/O expander.
    pub io_expander: I2cDevice,
}

/// The services the front panel shows and commands.
#[derive(Clone, Copy)]
pub struct Peers {
    pub settings: SettingsHandle,
    pub rf: RfHandle,
    pub wifi: WifiHandle,
    pub improv: ImprovHandle,
    pub esphome: EsphomeHandle,
    /// Read for the network page.
    pub stack: Stack<'static>,
}

#[embassy_executor::task]
pub async fn task(hardware: Hardware, peers: Peers, resources: &'static Resources) -> ! {
    Service::new(hardware, peers, resources).await.run().await
}
