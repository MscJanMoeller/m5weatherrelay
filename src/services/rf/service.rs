//! Owns the SX1262 radio: receives the sensors' packets and publishes the measurements. A radio
//! that fails or falls silent is restarted, see `health`.

use embassy_embedded_hal::shared_bus::asynch::spi::SpiDevice;
use embassy_futures::select::{Either, Either3, select, select3};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex as Raw;
use embassy_time::{Delay, Duration, Instant, Ticker, Timer};
use esp_hal::{
    Async,
    gpio::{Input, Output},
    spi::master::Spi,
};
use rf_receiver::{
    Sx1262,
    sx1262::{Error as RadioError, IRQ_ERRORS, IRQ_RX_DONE},
};
use rf_sensor::{DispatchError, RfProfile, model::Sample};

use super::{
    RADIO_BOARD,
    health::{RadioHealth, SILENCE_TIMEOUT_MS},
    measurements::{Measurements, UpdateOutcome},
    resources::Resources,
    sensors::{self, PROFILE_ID, SensorData},
    task::Hardware,
};
use crate::platform::{
    I2cDevice,
    io_expander::{self, RadioFrontEnd, switch_radio_front_end},
};
use crate::services::settings::{HomeSensor, HomeSensorReceiver, SettingsHandle};
use crate::{log, log_warn};

type Radio = Sx1262<
    SpiDevice<'static, Raw, Spi<'static, Async>, Output<'static>>,
    Input<'static>,
    Input<'static>,
    Delay,
>;

/// Logs a failed radio step; the caller then has the radio restarted.
fn report<E: core::fmt::Debug>(step: &'static str) -> impl FnOnce(E) {
    move |error| log_warn!("SX1262: {} failed: {:?}", step, error)
}

pub(super) struct Service {
    radio: Radio,
    io_expander: I2cDevice,
    profile: RfProfile<SensorData>,
    health: RadioHealth,
    measurements: Measurements,
    settings: SettingsHandle,
    home_sensor_changes: HomeSensorReceiver,
    /// The sensors changed since they were stored.
    sensors_unsaved: bool,
    resources: &'static Resources,
}

impl Service {
    /// Publishes the first snapshot, with the sensors known from before, and starts the radio. A
    /// radio that does not start is tried again by [`Self::run`].
    pub async fn new(
        hardware: Hardware,
        settings: SettingsHandle,
        resources: &'static Resources,
    ) -> Self {
        let mut measurements = match settings.home_sensor().await {
            Some(HomeSensor(chosen)) => {
                Measurements::new(chosen.as_ref().and_then(sensors::resolve_sensor))
            }
            None => Measurements::adopting_home(),
        };
        sensors::restore_sensors(&mut measurements, &settings.loaded_sensors().await);
        // Readers wait for the first snapshot, so it is there before the radio is set up.
        resources.measurements.sender().send(measurements.clone());

        let registry = sensors::registry().expect("RF registry initialization failed");
        let profile = registry
            .select_profile(PROFILE_ID)
            .expect("RF profile selection failed");
        let spi = SpiDevice::new(hardware.bus, hardware.chip_select);
        let radio = Sx1262::new(spi, hardware.busy, hardware.irq, Delay).with_board(RADIO_BOARD);
        let mut service = Self {
            radio,
            io_expander: hardware.io_expander,
            profile,
            health: RadioHealth::default(),
            measurements,
            settings,
            home_sensor_changes: settings.home_sensor_changes(),
            sensors_unsaved: false,
            resources,
        };
        service.restart_radio().await;
        service
    }

    async fn restart_radio(&mut self) {
        let started = self.start_radio().await;
        let now_ms = Instant::now().as_millis();
        match started {
            Ok(()) => self.health.works(now_ms),
            Err(()) => self.health.failed(now_ms),
        }
    }

    /// Resets and configures the radio, then opens its antenna path.
    async fn start_radio(&mut self) -> Result<(), ()> {
        // The expander may have lost its configuration, which closes the antenna path.
        io_expander::init(&mut self.io_expander).map_err(report("I/O expander setup"))?;
        switch_radio_front_end(&mut self.io_expander, RadioFrontEnd::Reset)
            .map_err(report("reset assertion"))?;
        Timer::after(Duration::from_millis(100)).await;
        switch_radio_front_end(&mut self.io_expander, RadioFrontEnd::Standby)
            .map_err(report("reset release"))?;
        Timer::after(Duration::from_millis(10)).await;
        self.radio
            .init_fsk(self.profile.fsk())
            .await
            .map_err(report("initialization"))?;
        switch_radio_front_end(&mut self.io_expander, RadioFrontEnd::Receive)
            .map_err(report("front-end enable"))?;
        self.radio
            .start_receive()
            .await
            .map_err(report("start of reception"))?;
        log!(
            "SX1262: listening for FSK packets at {} Hz",
            self.profile.fsk().frequency_hz
        );
        Ok(())
    }

    fn publish(&self) {
        self.resources
            .measurements
            .sender()
            .send(self.measurements.clone());
    }

    pub async fn run(mut self) -> ! {
        self.resources.ready.publish();
        let mut packets = 0u32;
        let mut buffer = [0; u8::MAX as usize];
        let mut heartbeat = Ticker::every(Duration::from_secs(10));
        loop {
            // DIO1 stays high until the IRQ flags are cleared, so no pin change is missed.
            let listening = self.health.is_listening();
            let restart_at = Instant::from_millis(self.health.restart_at_ms());
            let radio = &mut self.radio;
            // Only waits are raced, so no SPI transfer is ever cancelled.
            let irq_or_restart = async {
                if listening {
                    select(radio.wait_for_irq_pin(), Timer::at(restart_at)).await
                } else {
                    Timer::at(restart_at).await;
                    Either::Second(())
                }
            };
            let event = select3(
                irq_or_restart,
                heartbeat.next(),
                select(
                    self.home_sensor_changes.changed(),
                    self.resources.clean_up.wait(),
                ),
            )
            .await;
            match event {
                Either3::First(Either::First(irq)) => {
                    let received = match irq.map_err(report("IRQ pin wait")) {
                        Ok(()) => self.receive(&mut buffer, &mut packets).await,
                        Err(()) => Err(()),
                    };
                    match received {
                        Ok(true) => self.health.works(Instant::now().as_millis()),
                        Ok(false) => {}
                        Err(()) => {
                            self.reject_packet();
                            self.health.failed(Instant::now().as_millis());
                        }
                    }
                }
                Either3::First(Either::Second(())) => {
                    if listening {
                        log_warn!(
                            "SX1262: no sensor heard for {} s, restarting the radio",
                            SILENCE_TIMEOUT_MS / 1000
                        );
                    }
                    self.restart_radio().await;
                }
                Either3::Third(Either::First(HomeSensor(chosen))) => {
                    let chosen = chosen.as_ref().and_then(sensors::resolve_sensor);
                    self.measurements.set_home_sensor(chosen);
                    self.publish();
                }
                Either3::Third(Either::Second(())) => {
                    if self.measurements.remove_unheard() {
                        log!("Measurements: removed the sensors not heard since the start");
                        self.sensors_unsaved = true;
                        self.publish();
                    }
                }
                Either3::Second(()) => {
                    if cfg!(feature = "verbose-rf-logs") {
                        log!(
                            "SX1262: listening {}; {} packets, DIO1 {:?}",
                            listening,
                            packets,
                            self.radio.irq_pin_is_high()
                        );
                    }
                }
            }
            if core::mem::take(&mut self.sensors_unsaved) {
                self.store_sensors().await;
            }
        }
    }

    /// Stores the sensors, so that they are known after a restart.
    async fn store_sensors(&self) {
        let known = sensors::known_sensors(&self.measurements);
        if let Err(error) = self.settings.set_known_sensors(known).await {
            log_warn!("Measurements: the sensors were not stored: {:?}", error);
        }
    }

    /// Handles the raised IRQ. Returns whether a sensor was heard, or an error if the radio
    /// has to be restarted.
    async fn receive(&mut self, buffer: &mut [u8], packets: &mut u32) -> Result<bool, ()> {
        let flags = self
            .radio
            .read_irq_flags()
            .await
            .map_err(report("IRQ read"))?;
        if flags & IRQ_ERRORS != 0 {
            log_warn!("SX1262: receive error IRQ 0x{:04x}", flags);
            self.radio
                .clear_irq_flags(flags)
                .await
                .map_err(report("IRQ clear"))?;
            self.reject_packet();
            return Ok(false);
        }
        if flags & IRQ_RX_DONE == 0 {
            log_warn!(
                "SX1262: IRQ pin asserted without receive IRQ: 0x{:04x}",
                flags
            );
            return Err(());
        }
        match self.radio.read_packet(buffer).await {
            Ok(packet) => {
                *packets = packets.wrapping_add(1);
                if cfg!(feature = "verbose-rf-logs") {
                    let rssi = -packet.rssi_half_dbm;
                    let bytes = &buffer[..packet.len];
                    log!(
                        "SX1262: packet {} RSSI -{}.{} dBm IRQ 0x{:04x}: {}",
                        packets,
                        rssi / 2,
                        (rssi % 2) * 5,
                        flags,
                        core::fmt::from_fn(|f| {
                            bytes.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
                        })
                    );
                }
                let signal_dbm = packet.rssi_half_dbm / 2;
                Ok(self.process_packet(&buffer[..packet.len], signal_dbm))
            }
            Err(RadioError::InvalidPacketLength(length)) => {
                log_warn!("SX1262: unexpected packet length {}", length);
                self.reject_packet();
                Ok(false)
            }
            Err(RadioError::PacketOverrun) => {
                log_warn!("SX1262: packet dropped, next packet overwrote it");
                self.reject_packet();
                Ok(false)
            }
            Err(error) => {
                report("packet read")(error);
                Err(())
            }
        }
    }

    /// Counts a packet, or a failed read, that no sensor could use.
    fn reject_packet(&mut self) {
        self.measurements.reject_packet();
        self.publish();
    }

    /// Decodes a packet and, if it is valid, adds it to the measurements and publishes them.
    /// Returns whether it was a sensor's packet.
    fn process_packet(&mut self, packet: &[u8], signal_dbm: i16) -> bool {
        let decoded = self.profile.decode(packet, |invalid| {
            log!(
                "{} {}: invalid packet: {:?}",
                invalid.model.vendor,
                invalid.model.model_id,
                invalid.error
            );
        });
        let decoded = match decoded {
            Ok(decoded) => decoded,
            Err(error) => {
                let worth_logging = match error {
                    // Every invalid candidate was already reported above, with its reason.
                    DispatchError::Invalid { .. } => false,
                    DispatchError::Unsupported => cfg!(feature = "verbose-rf-logs"),
                    DispatchError::UnexpectedLength { .. } | DispatchError::Ambiguous { .. } => {
                        true
                    }
                };
                if worth_logging {
                    log!("{}: rejected packet: {:?}", self.profile.id(), error);
                }
                self.reject_packet();
                return false;
            }
        };
        if cfg!(feature = "verbose-rf-logs") {
            log!(
                "{} {}: {:?}",
                decoded.model.vendor,
                decoded.model.model_id,
                decoded.data
            );
        }
        let device = decoded.data.device();
        let update = self.measurements.update(
            &decoded.data,
            decoded.capabilities,
            decoded.stale_after,
            Instant::now().as_millis(),
        );
        match update {
            Ok(update) => {
                self.measurements.set_signal_dbm(device, signal_dbm);
                if let UpdateOutcome::Discovered(alias) = update {
                    log!(
                        "Measurements: {}{} = {} {} device 0x{:08x}",
                        char::from(alias[0]),
                        char::from(alias[1]),
                        device.model.vendor,
                        device.model.model_id,
                        device.device
                    );
                    self.sensors_unsaved = true;
                }
            }
            Err(error) => log_warn!(
                "Measurements: rejected {} {} device 0x{:08x}: {:?}",
                device.model.vendor,
                device.model.model_id,
                device.device,
                error
            ),
        }
        // Accepted or not, the reception counters changed.
        self.publish();
        true
    }
}
