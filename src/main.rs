//! The composition root: it initializes the chip, builds the services' handles and hands
//! each service its peripherals and the handles of the services it uses. It holds no logic.

#![no_std]
#![no_main]

use core::cell::RefCell;

use embassy_executor::Spawner;
use embassy_sync::mutex::Mutex;
use esp_hal::{
    clock::CpuClock,
    gpio::{Input, InputConfig, Level, Output, OutputConfig},
    i2c::master::{Config as I2cConfig, I2c},
    ram,
    rng::Rng,
    spi::master::{Config as SpiConfig, Spi},
    timer::timg::TimerGroup,
};
use m5weatherrelay::{
    log, log_error,
    platform::{I2cBus, I2cDevice, SpiBus, crash, io_expander, watchdog},
    services::{
        clock::{self, ClockHandle},
        esphome::{self, EsphomeHandle},
        hmi,
        improv::{self, ImprovHandle},
        rf::{self, RfHandle},
        settings::{self, SettingsHandle},
        wifi::{self, WifiHandle},
    },
};
use rf_sensor::{SensorModelKey, model::DeviceId};
use static_cell::StaticCell;

esp_bootloader_esp_idf::esp_app_desc!();

/// A panic or CPU exception is recorded for the next start, which reports it, and the chip
/// restarts.
#[panic_handler]
fn panic(info: &core::panic::PanicInfo<'_>) -> ! {
    crash::record_and_restart(info, env!("CARGO_PKG_VERSION"), build_id())
}

/// The start of the SHA-256 of the ELF file, which `espflash` writes into the app descriptor.
/// `scripts/decode_crash.py` checks a rebuilt ELF file against it.
fn build_id() -> [u8; 8] {
    // SAFETY: the descriptor is never written. The read is volatile because the compiler only
    // knows the zeros that were compiled in.
    let descriptor = unsafe { core::ptr::read_volatile(&raw const ESP_APP_DESC) };
    let mut id = [0; 8];
    id.copy_from_slice(&descriptor.app_elf_sha256()[..8]);
    id
}

// The services' communication primitives.
static SETTINGS: settings::Resources = settings::Resources::new();
static WIFI: wifi::Resources = wifi::Resources::new();
static IMPROV: improv::Resources = improv::Resources::new();
static CLOCK: clock::Resources = clock::Resources::new();
static ESPHOME: esphome::Resources = esphome::Resources::new();
static RF: rf::Resources = rf::Resources::new();
static HMI: hmi::Resources = hmi::Resources::new();

#[esp_rtos::main]
async fn main(spawner: Spawner) {
    // Initialize the MCU and the HAL, and the resources that several services share.
    let p = esp_hal::init(esp_hal::Config::default().with_cpu_clock(CpuClock::max()));
    esp_alloc::heap_allocator!(#[ram(reclaimed)] size: 64 * 1024);
    esp_alloc::heap_allocator!(size: 64 * 1024);
    esp_rtos::start(TimerGroup::new(p.TIMG0).timer0, p.FROM_CPU_INTR0);
    // Enabled first, so that it also covers a hang during startup.
    spawner.spawn(
        watchdog::task(watchdog::enable(p.TIMG1)).expect("the watchdog task is spawned once"),
    );
    // Why the relay restarted, which the log and Home Assistant show.
    static REPORT: StaticCell<crash::Report> = StaticCell::new();
    let report: &'static crash::Report = REPORT.init(crash::take_report());
    log!(
        "M5WeatherRelay: starting version {} build {}, last restart: {}",
        env!("CARGO_PKG_VERSION"),
        crash::hex(build_id()),
        report.summary
    );
    for line in &report.details {
        log_error!("{}", line.text);
    }
    log!("Hold the button for 3 seconds to authorize Wi-Fi setup");

    // Keep BLE discoverable with Wi-Fi active on the current radio driver.
    let config = esp_radio::wifi::ControllerConfig::default().with_sta_disconnected_pm(false);
    // Enabling the radio also enables the entropy source the settings service needs, so it
    // is created before any service runs.
    let wifi_controller =
        esp_radio::wifi::WifiController::new(p.WIFI, config).expect("Wi-Fi initialization failed");

    // The network stack serves the Wi-Fi and the ESPHome service. Its runner is spawned below.
    let rng = Rng::new();
    let seed = (u64::from(rng.random()) << 32) | u64::from(rng.random());
    static NET_RESOURCES: StaticCell<embassy_net::StackResources<8>> = StaticCell::new();
    // The Wi-Fi service sets the DHCP hostname whenever it connects.
    let (stack, net_runner) = embassy_net::new(
        esp_radio::wifi::Interface::station(),
        embassy_net::Config::dhcpv4(Default::default()),
        NET_RESOURCES.init(embassy_net::StackResources::new()),
        seed,
    );

    // The SPI bus is shared by the radio and the OLED, each through its own chip select. Every
    // chip select idles high before any service uses the bus.
    let radio_cs = Output::new(p.GPIO23, Level::High, OutputConfig::default());
    let oled_cs = Output::new(p.GPIO6, Level::High, OutputConfig::default());
    let oled_dc = Output::new(p.GPIO18, Level::Low, OutputConfig::default());
    let oled_reset = Output::new(p.GPIO15, Level::Low, OutputConfig::default());
    let radio_irq = Input::new(p.GPIO7, InputConfig::default());
    let radio_busy = Input::new(p.GPIO19, InputConfig::default());
    let _buzzer = Output::new(p.GPIO11, Level::Low, OutputConfig::default());
    let spi = Spi::new(p.SPI2, SpiConfig::default())
        .expect("SPI configuration failed")
        .with_sck(p.GPIO20)
        .with_mosi(p.GPIO21)
        .with_miso(p.GPIO22)
        .into_async();
    static SPI_BUS: StaticCell<SpiBus> = StaticCell::new();
    let bus: &'static SpiBus = SPI_BUS.init(Mutex::new(spi));

    // The I2C bus carries only the Unit C6L's I/O expander, which the radio and the HMI share:
    // the radio's front end and the button. The expander is initialized before any service
    // uses it.
    let mut i2c = I2c::new(p.I2C0, I2cConfig::default())
        .expect("I2C configuration failed")
        .with_sda(p.GPIO10)
        .with_scl(p.GPIO8);
    io_expander::init(&mut i2c).expect("Unit C6L I/O expander initialization failed");
    static I2C_BUS: StaticCell<I2cBus> = StaticCell::new();
    let i2c_bus: &'static I2cBus = I2C_BUS.init(I2cBus::new(RefCell::new(i2c)));

    // Construct the handles.
    let settings = SettingsHandle::new(&SETTINGS);
    let wifi = WifiHandle::new(&WIFI);
    let improv = ImprovHandle::new(&IMPROV);
    let clock = ClockHandle::new(&CLOCK);
    let esphome = EsphomeHandle::new(&ESPHOME);
    let rf = RfHandle::new(&RF);

    // Hand each service its peripherals and the handles it uses, and spawn it.
    spawner.spawn(
        settings::task(
            settings::Hardware {
                flash: p.FLASH,
                hmac: p.HMAC,
            },
            &SETTINGS,
        )
        .expect("the settings task is spawned once"),
    );
    spawner.spawn(
        wifi::task(
            wifi::Hardware {
                controller: wifi_controller,
                stack,
            },
            settings,
            &WIFI,
        )
        .expect("the Wi-Fi task is spawned once"),
    );
    spawner.spawn(wifi::network_task(net_runner).expect("the network task is spawned once"));
    spawner.spawn(
        improv::task(
            improv::Hardware { bluetooth: p.BT },
            wifi,
            settings,
            &IMPROV,
        )
        .expect("the Improv task is spawned once"),
    );
    spawner.spawn(
        rf::task(
            rf::Hardware {
                bus,
                chip_select: radio_cs,
                irq: radio_irq,
                busy: radio_busy,
                io_expander: I2cDevice::new(i2c_bus),
            },
            rf::Config {
                // Set to the complete identity printed when a sensor is first received.
                home_sensor: Some(DeviceId {
                    model: SensorModelKey {
                        vendor: rf_ecowitt::VENDOR,
                        model_id: rf_ecowitt::WS90_MODEL_ID,
                    },
                    device: 0x01136c,
                }),
            },
            settings,
            &RF,
        )
        .expect("the RF task is spawned once"),
    );
    spawner.spawn(
        esphome::task(
            esphome::Hardware { stack },
            esphome::Peers {
                rf,
                settings,
                clock,
                wifi,
            },
            report,
            &ESPHOME,
        )
        .expect("the ESPHome task is spawned once"),
    );
    spawner.spawn(
        hmi::task(
            hmi::Hardware {
                bus,
                chip_select: oled_cs,
                data_command: oled_dc,
                reset: oled_reset,
                io_expander: I2cDevice::new(i2c_bus),
            },
            hmi::Peers {
                settings,
                rf,
                wifi,
                improv,
                esphome,
            },
            &HMI,
        )
        .expect("the HMI task is spawned once"),
    );
    log!("M5WeatherRelay: services spawned");

    // Startup coordination: the Wi-Fi service starts once the settings are loaded. The services
    // do their own work; this is the only dependency between their startups.
    wifi.start(settings.loaded_wifi().await);
}
