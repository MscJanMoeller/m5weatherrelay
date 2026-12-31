//! Chip- and board-level building blocks shared by services: flash access, the eFuse HMAC
//! key, the shared buses, the I/O expander on the I2C bus, the console log, the watchdog and
//! the record of crashes.

pub mod crash;
#[cfg(all(target_arch = "riscv32", feature = "efuse-diagnostics"))]
pub mod diagnostics;
pub mod flash;
pub mod io_expander;
#[cfg(target_arch = "riscv32")]
pub mod log;
pub mod logbuf;
#[cfg(target_arch = "riscv32")]
pub mod security;
#[cfg(target_arch = "riscv32")]
pub mod watchdog;

/// The SPI bus that several services share, each through its own chip select and
/// `embassy_embedded_hal::shared_bus::asynch::spi::SpiDevice`.
#[cfg(target_arch = "riscv32")]
pub type SpiBus = embassy_sync::mutex::Mutex<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    esp_hal::spi::master::Spi<'static, esp_hal::Async>,
>;

/// The I2C bus of the I/O expander, which the radio and HMI services share. Transfers are
/// short and blocking, so it is guarded by a critical section rather than an async mutex.
#[cfg(target_arch = "riscv32")]
pub type I2cBus = embassy_sync::blocking_mutex::Mutex<
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    core::cell::RefCell<esp_hal::i2c::master::I2c<'static, esp_hal::Blocking>>,
>;

/// A service's access to the `I2cBus`.
#[cfg(target_arch = "riscv32")]
pub type I2cDevice = embassy_embedded_hal::shared_bus::blocking::i2c::I2cDevice<
    'static,
    embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex,
    esp_hal::i2c::master::I2c<'static, esp_hal::Blocking>,
>;
