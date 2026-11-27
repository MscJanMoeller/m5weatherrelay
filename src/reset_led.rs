const CLOCK_HZ: u32 = 10_000_000;
const BITS_PER_FRAME: usize = 24;
const PAUSE_CODES: usize = 71;
const PHASE_CODES: usize = BITS_PER_FRAME + PAUSE_CODES;
const WAVEFORM_CODES: usize = 2 * PHASE_CODES + 1;
const BRIGHTNESS: u8 = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pattern {
    Off,
    AwaitingConfirmation,
    Resetting,
    Success,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pulse {
    high_first: bool,
    first_ticks: u16,
    low_ticks: u16,
}

// Match the 10 MHz Adafruit NeoPixel RMT timing used by M5Stack's C6L example.
const ZERO: Pulse = Pulse {
    high_first: true,
    first_ticks: 4,
    low_ticks: 8,
};
const ONE: Pulse = Pulse {
    high_first: true,
    first_ticks: 8,
    low_ticks: 4,
};
const PAUSE: Pulse = Pulse {
    high_first: false,
    first_ticks: 32_767,
    low_ticks: 32_767,
};
const END: Pulse = Pulse {
    high_first: false,
    first_ticks: 0,
    low_ticks: 0,
};

fn waveform(pattern: Pattern) -> [Pulse; WAVEFORM_CODES] {
    let off = [0, 0, 0];
    // The Unit C6L's LED uses GRB byte order.
    let yellow = [BRIGHTNESS, BRIGHTNESS, 0];
    let red = [0, BRIGHTNESS, 0];
    let green = [BRIGHTNESS, 0, 0];
    let frames = match pattern {
        Pattern::Off => [off, off],
        Pattern::AwaitingConfirmation => [yellow, off],
        Pattern::Resetting => [red, off],
        Pattern::Success => [green, green],
        Pattern::Failed => [red, red],
    };
    let mut pulses = [END; WAVEFORM_CODES];
    for (phase, frame) in frames.iter().enumerate() {
        let start = phase * PHASE_CODES;
        for (byte_index, byte) in frame.iter().enumerate() {
            for bit in 0..8 {
                pulses[start + byte_index * 8 + bit] =
                    if byte & (0x80 >> bit) != 0 { ONE } else { ZERO };
            }
        }
        pulses[start + BITS_PER_FRAME..start + PHASE_CODES].fill(PAUSE);
    }
    pulses
}

#[cfg(target_arch = "riscv32")]
mod hardware {
    use super::{CLOCK_HZ, Pattern, waveform};
    use esp_hal::{
        Blocking,
        delay::Delay,
        gpio::Level,
        peripherals::{GPIO2, RMT},
        rmt::{
            Channel, ConfigError, ContinuousTxTransaction, Error as RmtError, LoopMode, PulseCode,
            Rmt, Tx, TxChannelConfig, TxChannelCreator,
        },
        time::Rate,
    };

    pub enum Error {
        Configuration(ConfigError),
        ClockFrequency(u32),
        Transmission(RmtError),
        Unavailable,
    }

    impl core::fmt::Debug for Error {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            match self {
                Self::Configuration(error) => f.debug_tuple("Configuration").field(error).finish(),
                Self::ClockFrequency(frequency) => {
                    f.debug_tuple("ClockFrequency").field(frequency).finish()
                }
                Self::Transmission(error) => f.debug_tuple("Transmission").field(error).finish(),
                Self::Unavailable => f.write_str("Unavailable"),
            }
        }
    }

    pub struct ResetLed {
        channel: Option<Channel<'static, Blocking, Tx>>,
        transaction: Option<ContinuousTxTransaction<'static>>,
        pattern: Option<Pattern>,
    }

    impl ResetLed {
        pub fn new(peripheral: RMT<'static>, pin: GPIO2<'static>) -> Result<Self, Error> {
            let rmt =
                Rmt::new(peripheral, Rate::from_hz(CLOCK_HZ)).map_err(Error::Configuration)?;
            if rmt.frequency().as_hz() != CLOCK_HZ {
                return Err(Error::ClockFrequency(rmt.frequency().as_hz()));
            }
            // Four C6 RMT blocks hold both LED frames and their long low intervals.
            let channel = rmt
                .channel0
                .configure_tx(
                    &TxChannelConfig::default()
                        .with_clk_divider(1)
                        .with_memsize(4)
                        .with_idle_output(true)
                        .with_idle_output_level(Level::Low),
                )
                .map_err(Error::Configuration)?
                .with_pin(pin);
            let mut led = Self {
                channel: Some(channel),
                transaction: None,
                pattern: None,
            };
            led.set(Pattern::Off)?;
            Ok(led)
        }

        pub fn set(&mut self, pattern: Pattern) -> Result<(), Error> {
            if self.pattern == Some(pattern) {
                return Ok(());
            }
            let channel = match self.transaction.take() {
                Some(transaction) => transaction
                    .stop()
                    .map_err(|(error, _channel)| Error::Transmission(error))?,
                None => self.channel.take().ok_or(Error::Unavailable)?,
            };
            self.pattern = None;
            // A stopped frame may be incomplete; hold low long enough to latch/reset it.
            Delay::new().delay_micros(400);
            let pulses = waveform(pattern).map(|pulse| {
                PulseCode::new(
                    if pulse.high_first {
                        Level::High
                    } else {
                        Level::Low
                    },
                    pulse.first_ticks,
                    Level::Low,
                    pulse.low_ticks,
                )
            });
            match channel.transmit_continuously(&pulses, LoopMode::Infinite) {
                Ok(transaction) => {
                    self.transaction = Some(transaction);
                    self.pattern = Some(pattern);
                    Ok(())
                }
                Err((error, channel)) => {
                    self.channel = Some(channel);
                    Err(Error::Transmission(error))
                }
            }
        }
    }
}

#[cfg(target_arch = "riscv32")]
pub use hardware::ResetLed;

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(pulses: &[Pulse]) -> [u8; 3] {
        let mut bytes = [0; 3];
        for (index, pulse) in pulses.iter().enumerate() {
            assert!(*pulse == ZERO || *pulse == ONE);
            bytes[index / 8] = (bytes[index / 8] << 1) | u8::from(*pulse == ONE);
        }
        bytes
    }

    #[test]
    fn reset_patterns_have_grb_frames_and_long_latch_intervals() {
        for (pattern, expected) in [
            (Pattern::Off, [[0, 0, 0], [0, 0, 0]]),
            (
                Pattern::AwaitingConfirmation,
                [[BRIGHTNESS, BRIGHTNESS, 0], [0, 0, 0]],
            ),
            (Pattern::Resetting, [[0, BRIGHTNESS, 0], [0, 0, 0]]),
            (Pattern::Success, [[BRIGHTNESS, 0, 0], [BRIGHTNESS, 0, 0]]),
            (Pattern::Failed, [[0, BRIGHTNESS, 0], [0, BRIGHTNESS, 0]]),
        ] {
            let pulses = waveform(pattern);
            assert_eq!(pulses.len(), 191);
            for (phase, expected_frame) in expected.iter().enumerate() {
                let start = phase * PHASE_CODES;
                assert_eq!(
                    frame(&pulses[start..start + BITS_PER_FRAME]),
                    *expected_frame
                );
                assert!(
                    pulses[start + BITS_PER_FRAME..start + PHASE_CODES]
                        .iter()
                        .all(|pulse| *pulse == PAUSE)
                );
            }
            assert_eq!(pulses[WAVEFORM_CODES - 1], END);
        }
        let tick_ns = 1_000_000_000 / CLOCK_HZ;
        assert!((350..=450).contains(&(u32::from(ZERO.first_ticks) * tick_ns)));
        assert!((750..=850).contains(&(u32::from(ZERO.low_ticks) * tick_ns)));
        assert!((750..=850).contains(&(u32::from(ONE.first_ticks) * tick_ns)));
        assert!((350..=450).contains(&(u32::from(ONE.low_ticks) * tick_ns)));
        assert!(WAVEFORM_CODES <= 4 * 48);
        let phase_ms =
            PAUSE_CODES as u64 * 2 * u64::from(PAUSE.first_ticks) * 1_000 / u64::from(CLOCK_HZ);
        assert!((450..=500).contains(&phase_ms));
    }
}
