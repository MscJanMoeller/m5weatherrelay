//! Owns the SX1262 radio: receives the sensors' packets and publishes the measurements.

use embassy_embedded_hal::shared_bus::asynch::spi::SpiDevice;
use embassy_futures::select::{Either, select};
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
use crate::log;
use crate::platform::io_expander::{RadioFrontEnd, switch_radio_front_end};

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
    resources: &'static Resources,
}

impl Service {
    /// Resets and configures the radio, then opens its antenna path.
    pub async fn new(hardware: Hardware, config: Config, resources: &'static Resources) -> Self {
        let measurements = Measurements::new(config.home_sensor, config.stale_after_ms);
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
            resources,
        }
    }

    pub async fn run(mut self) -> ! {
        self.resources.ready.publish();
        let mut packets = 0u32;
        let mut buffer = [0; u8::MAX as usize];
        let mut heartbeat = Ticker::every(Duration::from_secs(10));
        loop {
            // DIO1 stays high until the IRQ flags are cleared, so no pin change is missed.
            match select(self.radio.wait_for_irq_pin(), heartbeat.next()).await {
                Either::First(result) => result.expect("SX1262 IRQ pin wait failed"),
                Either::Second(()) => {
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
                log!("SX1262: receive error IRQ 0x{:04x}", flags);
                self.radio
                    .clear_irq_flags(flags)
                    .await
                    .expect("SX1262 IRQ clear failed");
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
                        log!("SX1262: unexpected packet length {}", length);
                    }
                    Err(RadioError::PacketOverrun) => {
                        log!("SX1262: packet dropped, next packet overwrote it");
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
                self.resources
                    .measurements
                    .sender()
                    .send(self.measurements.clone());
            }
            Err(error) => log!(
                "Measurements: rejected {} {} device 0x{:08x}: {:?}",
                device.model.vendor,
                device.model.model_id,
                device.device,
                error
            ),
        }
    }
}
