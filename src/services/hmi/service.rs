//! Owns the OLED: feeds the button and the other services' state into the `Controller`,
//! draws the screen when it changes (which includes dimming and turning it off) and carries
//! out the commands the controller returns. A failing button or panel is retried; the rest of
//! the relay keeps running.

use display_interface::DisplayError;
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
use crate::{log, log_warn};

/// The button and the status banners react within a few frames.
const FRAME_INTERVAL: Duration = Duration::from_millis(20);
/// Pause before a failed panel is restarted.
const DISPLAY_RETRY: Duration = Duration::from_secs(1);

type Display = Ssd1306Async<
    SPIInterface<SpiDevice<'static, Raw, Spi<'static, Async>, Output<'static>>, Output<'static>>,
    DisplaySize64x48,
    BufferedGraphicsModeAsync<DisplaySize64x48>,
>;

/// Logs a fault that is checked again and again only when it starts and when it ends.
struct Fault {
    what: &'static str,
    failing: bool,
}

impl Fault {
    const fn new(what: &'static str) -> Self {
        Self {
            what,
            failing: false,
        }
    }

    fn check<T, E: core::fmt::Debug>(&mut self, result: Result<T, E>) -> Option<T> {
        match result {
            Ok(value) => {
                if core::mem::take(&mut self.failing) {
                    log!("HMI: {} works again", self.what);
                }
                Some(value)
            }
            Err(error) => {
                if !core::mem::replace(&mut self.failing, true) {
                    log_warn!("HMI: {} failed: {:?}", self.what, error);
                }
                None
            }
        }
    }
}

pub(super) struct Service {
    display: Display,
    reset: Output<'static>,
    io_expander: I2cDevice,
    peers: Peers,
}

impl Service {
    pub async fn new(hardware: Hardware, peers: Peers, resources: &'static Resources) -> Self {
        let Hardware {
            bus,
            chip_select,
            data_command,
            reset,
            io_expander,
        } = hardware;
        let display = Ssd1306Async::new(
            SPIInterface::new(SpiDevice::new(bus, chip_select), data_command),
            DisplaySize64x48,
            DISPLAY_ROTATION,
        )
        .into_buffered_graphics_mode();
        resources.ready.publish();
        Self {
            display,
            reset,
            io_expander,
            peers,
        }
    }

    /// Resets the panel and initializes it.
    async fn start_display(&mut self) -> Result<(), DisplayError> {
        self.reset.set_low();
        Timer::after(Duration::from_millis(10)).await;
        self.reset.set_high();
        Timer::after(Duration::from_millis(10)).await;
        self.display.init().await
    }

    pub async fn run(mut self) -> ! {
        let Peers {
            settings,
            rf,
            wifi,
            improv,
            esphome,
            stack,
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
        let mut button = Fault::new("button");
        let mut panel = Fault::new("OLED");
        // When to (re)start the panel; `None` while it works.
        let mut display_start_at = Some(Instant::now());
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
            controller.set_network(
                stack.config_v4().map(|config| config.address.address()),
                settings
                    .try_device_names()
                    .as_ref()
                    .map_or("", |names| names.hostname()),
            );
            // A failed read is skipped, so it does not look like a released button.
            let command = button
                .check(button_pressed(&mut self.io_expander))
                .and_then(|pressed| controller.tick(pressed, now_ms, &measurements));
            if display_start_at.is_some_and(|at| Instant::now() >= at) {
                match self.start_display().await {
                    Ok(()) => {
                        display_start_at = None;
                        previous = None;
                    }
                    Err(error) => {
                        panel.check::<(), _>(Err(error));
                        display_start_at = Some(Instant::now() + DISPLAY_RETRY);
                    }
                }
            }
            let screen = controller.screen(&measurements, now_ms);
            if display_start_at.is_none() && previous.as_ref() != Some(&screen) {
                match panel.check(draw_screen(&mut self.display, &screen).await) {
                    Some(()) => previous = Some(screen),
                    None => display_start_at = Some(Instant::now() + DISPLAY_RETRY),
                }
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
