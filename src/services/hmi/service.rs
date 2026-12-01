//! Owns the OLED: feeds the button and the other services' state into the `Controller`,
//! draws the screen when it changes and carries out the commands the controller returns.

use display_interface_spi::SPIInterface;
use embassy_embedded_hal::shared_bus::asynch::spi::SpiDevice;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex as Raw;
use embassy_time::{Duration, Instant, Ticker, Timer};
use esp_hal::{Async, gpio::Output, spi::master::Spi};
use ssd1306::{
    Ssd1306Async,
    mode::{BufferedGraphicsModeAsync, DisplayConfigAsync},
    size::DisplaySize64x48,
};

use super::{
    controller::{Command, Controller, Event},
    display::{DISPLAY_ROTATION, draw_screen},
    resources::Resources,
    task::{Hardware, Peers},
};
use crate::platform::{I2cDevice, io_expander::button_pressed};

/// The button and the status banners react within a few frames.
const FRAME_INTERVAL: Duration = Duration::from_millis(20);

type Display = Ssd1306Async<
    SPIInterface<SpiDevice<'static, Raw, Spi<'static, Async>, Output<'static>>, Output<'static>>,
    DisplaySize64x48,
    BufferedGraphicsModeAsync<DisplaySize64x48>,
>;

pub(super) struct Service {
    display: Display,
    // Owned so that the panel's reset line stays driven.
    _reset: Output<'static>,
    io_expander: I2cDevice,
    peers: Peers,
}

impl Service {
    /// Releases the panel's reset and initializes it.
    pub async fn new(hardware: Hardware, peers: Peers, resources: &'static Resources) -> Self {
        let Hardware {
            bus,
            chip_select,
            data_command,
            mut reset,
            io_expander,
        } = hardware;
        Timer::after(Duration::from_millis(10)).await;
        reset.set_high();
        Timer::after(Duration::from_millis(10)).await;
        let mut display = Ssd1306Async::new(
            SPIInterface::new(SpiDevice::new(bus, chip_select), data_command),
            DisplaySize64x48,
            DISPLAY_ROTATION,
        )
        .into_buffered_graphics_mode();
        display.init().await.expect("OLED initialization failed");
        resources.ready.publish();
        Self {
            display,
            _reset: reset,
            io_expander,
            peers,
        }
    }

    pub async fn run(mut self) -> ! {
        let Peers {
            settings,
            rf,
            wifi,
            improv,
            esphome,
        } = self.peers;
        let mut controller = Controller::default();
        let mut storage = settings.storage_status_changes();
        let mut link = wifi.link_changes();
        let mut setup = improv.setup_status_changes();
        let mut feed = rf.measurements_changes();
        // The radio's service publishes the first snapshot as it starts.
        let mut measurements = feed.get().await;
        let mut ticker = Ticker::every(FRAME_INTERVAL);
        let mut previous = None;
        loop {
            let now_ms = Instant::now().as_millis();
            if let Some(status) = storage.try_changed() {
                controller.handle(Event::Storage(status), now_ms);
            }
            if let Some(connected) = link.try_changed() {
                controller.handle(Event::WifiConnected(connected), now_ms);
            }
            if let Some(status) = setup.try_changed() {
                controller.handle(Event::Setup(status), now_ms);
            }
            if improv.take_identify_request() {
                controller.handle(Event::Identify, now_ms);
            }
            if let Some(latest) = feed.try_changed() {
                measurements = latest;
            }
            let pressed =
                button_pressed(&mut self.io_expander).expect("Unit C6L button read failed");
            let command = controller.tick(pressed, now_ms, &measurements);
            let screen = controller.screen(&measurements, now_ms);
            if previous.as_ref() != Some(&screen) {
                draw_screen(&mut self.display, &screen)
                    .await
                    .expect("OLED update failed");
                previous = Some(screen);
            }
            // Run after the redraw so the "resetting" banner is on the display first.
            match command {
                Some(Command::AuthorizeSetup) => {
                    improv.authorize();
                    esphome.open_provisioning_window();
                }
                Some(Command::ResetSettings) => {
                    // The button is ignored until this resolves, and on success the device
                    // restarts shortly after.
                    let event = match settings.reset().await {
                        Ok(()) => Event::ResetComplete,
                        Err(_) => Event::ResetFailed,
                    };
                    controller.handle(event, Instant::now().as_millis());
                }
                None => {}
            }
            ticker.next().await;
        }
    }
}
