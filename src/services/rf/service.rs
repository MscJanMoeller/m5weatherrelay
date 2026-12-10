//! Owns the SX1262 radio: receives the sensors' packets and publishes the measurements.

use embassy_embedded_hal::shared_bus::asynch::spi::SpiDevice;
use embassy_futures::select::{Either3, select3};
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
    measurements::{Measurements, UpdateOutcome},
    resources::Resources,
    sensors::{self, PROFILE_ID, SensorData},
    task::{Config, Hardware},
};
use crate::platform::io_expander::{RadioFrontEnd, switch_radio_front_end};
use crate::services::settings::{HomeSensor, HomeSensorReceiver, SettingsHandle};
use crate::{log, log_warn};

type Radio = Sx1262<
    SpiDevice<'static, Raw, Spi<'static, Async>, Output<'static>>,
    Input<'static>,
    Input<'static>,
    Delay,
>;

pub(super) struct Service {
    radio: Radio,
    profile: RfProfile<SensorData>,
    measurements: Measurements,
    home_sensor_changes: HomeSensorReceiver,
    resources: &'static Resources,
}

impl Service {
    /// Resets and configures the radio, then opens its antenna path.
    pub async fn new(
        hardware: Hardware,
        config: Config,
        settings: SettingsHandle,
        resources: &'static Resources,
    ) -> Self {
        // The chosen home sensor, if one was ever chosen, replaces the factory default.
        let home_sensor = match settings.home_sensor().await {
            Some(HomeSensor(chosen)) => chosen.as_ref().and_then(sensors::resolve_sensor),
            None => config.home_sensor,
        };
        let measurements = Measurements::new(home_sensor);
        // Readers wait for the first snapshot, so it is there before the radio is set up.
        resources.measurements.sender().send(measurements.clone());

        let mut io_expander = hardware.io_expander;
        switch_radio_front_end(&mut io_expander, RadioFrontEnd::Reset)
            .expect("Radio reset assertion failed");
        Timer::after(Duration::from_millis(100)).await;
        switch_radio_front_end(&mut io_expander, RadioFrontEnd::Standby)
            .expect("Radio reset release failed");
        Timer::after(Duration::from_millis(10)).await;

        let registry = sensors::registry().expect("RF registry initialization failed");
        let profile = registry
            .select_profile(PROFILE_ID)
            .expect("RF profile selection failed");
        let spi = SpiDevice::new(hardware.bus, hardware.chip_select);
        let mut radio =
            Sx1262::new(spi, hardware.busy, hardware.irq, Delay).with_board(RADIO_BOARD);
        radio
            .init_fsk(profile.fsk())
            .await
            .expect("SX1262 initialization failed");
        switch_radio_front_end(&mut io_expander, RadioFrontEnd::Receive)
            .expect("Radio front-end enable failed");
        radio
            .start_receive()
            .await
            .expect("SX1262 start receive failed");
        log!(
            "SX1262: listening for FSK packets at {} Hz",
            profile.fsk().frequency_hz
        );
        Self {
            radio,
            profile,
            measurements,
            home_sensor_changes: settings.home_sensor_changes(),
            resources,
        }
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
            let event = select3(
                self.radio.wait_for_irq_pin(),
                heartbeat.next(),
                self.home_sensor_changes.changed(),
            )
            .await;
            match event {
                Either3::First(result) => result.expect("SX1262 IRQ pin wait failed"),
                Either3::Third(HomeSensor(chosen)) => {
                    let chosen = chosen.as_ref().and_then(sensors::resolve_sensor);
                    self.measurements.set_home_sensor(chosen);
                    self.publish();
                    continue;
                }
                Either3::Second(()) => {
                    if cfg!(feature = "verbose-rf-logs") {
                        log!(
                            "SX1262: listening; {} packets, DIO1 {}",
                            packets,
                            self.radio
                                .irq_pin_is_high()
                                .expect("SX1262 IRQ pin read failed")
                        );
                    }
                    continue;
                }
            }
            let flags = self
                .radio
                .read_irq_flags()
                .await
                .expect("SX1262 IRQ read failed");
            if flags & IRQ_ERRORS != 0 {
                log_warn!("SX1262: receive error IRQ 0x{:04x}", flags);
                self.radio
                    .clear_irq_flags(flags)
                    .await
                    .expect("SX1262 IRQ clear failed");
                self.reject_packet();
            } else if flags & IRQ_RX_DONE != 0 {
                match self.radio.read_packet(&mut buffer).await {
                    Ok(packet) => {
                        packets = packets.wrapping_add(1);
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
                        self.process_packet(&buffer[..packet.len]);
                    }
                    Err(RadioError::InvalidPacketLength(length)) => {
                        log_warn!("SX1262: unexpected packet length {}", length);
                        self.reject_packet();
                    }
                    Err(RadioError::PacketOverrun) => {
                        log_warn!("SX1262: packet dropped, next packet overwrote it");
                        self.reject_packet();
                    }
                    Err(error) => panic!("SX1262 packet read failed: {:?}", error),
                }
            } else {
                panic!(
                    "SX1262: IRQ pin asserted without receive IRQ: 0x{:04x}",
                    flags
                );
            }
        }
    }

    /// Counts a packet, or a failed read, that no sensor could use.
    fn reject_packet(&mut self) {
        self.measurements.reject_packet();
        self.publish();
    }

    /// Decodes a packet and, if it is valid, adds it to the measurements and publishes them.
    fn process_packet(&mut self, packet: &[u8]) {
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
                return;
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
                if let UpdateOutcome::Discovered(alias) = update {
                    log!(
                        "Measurements: {}{} = {} {} device 0x{:08x}",
                        char::from(alias[0]),
                        char::from(alias[1]),
                        device.model.vendor,
                        device.model.model_id,
                        device.device
                    );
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
    }
}
