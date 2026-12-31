//! The Unit C6L's I/O expander, which wires up the radio front end and the user button.
//!
//! The RF service and the HMI service each reach it through their own `I2cDevice` on the
//! shared I2C bus. `main` initializes it, and the RF service does so again when it restarts
//! the radio; the RF service is the only one that writes the output register.

use embedded_hal::i2c::I2c;

const ADDRESS: u8 = 0x43;
const ID_REGISTER: u8 = 0x01;
const OUTPUT_REGISTER: u8 = 0x05;
const INPUT_REGISTER: u8 = 0x0f;

// M5Unified's Unit C6L defaults: radio out of reset, RF switch and LNA off.
const DEFAULT_CONFIGURATION: [(u8, u8); 7] = [
    (OUTPUT_REGISTER, 0b1000_0000),
    (0x07, 0b0001_1100),
    (0x03, 0b1110_0000),
    (0x0d, 0b1100_0011),
    (0x0b, 0b1100_0011),
    (0x09, 0b0000_0011),
    (0x11, 0b1111_1100),
];

/// What the radio front end is switched to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadioFrontEnd {
    /// The radio is held in reset.
    Reset,
    /// The radio is out of reset, with the RF switch and the LNA off.
    Standby,
    /// The radio is out of reset and its antenna path is open for receiving.
    Receive,
}

impl RadioFrontEnd {
    /// The expander's output bits for this state: the radio reset line released in bit 7,
    /// and the RF switch and the LNA enabled in bits 6 and 5.
    const fn output_bits(self) -> u8 {
        match self {
            Self::Reset => 0,
            Self::Standby => 0x80,
            Self::Receive => 0xe0,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum InitError<E> {
    I2c(E),
    InvalidExpanderId,
}

pub fn init<I: I2c>(i2c: &mut I) -> Result<(), InitError<I::Error>> {
    let mut id = [0];
    i2c.write_read(ADDRESS, &[ID_REGISTER], &mut id)
        .map_err(InitError::I2c)?;
    if id[0] == 0 {
        return Err(InitError::InvalidExpanderId);
    }

    for (register, value) in DEFAULT_CONFIGURATION {
        i2c.write(ADDRESS, &[register, value])
            .map_err(InitError::I2c)?;
    }
    Ok(())
}

/// Switches the radio front end and leaves the other output pins as they are.
pub fn switch_radio_front_end<I: I2c>(i2c: &mut I, state: RadioFrontEnd) -> Result<(), I::Error> {
    let mut output = [0];
    i2c.write_read(ADDRESS, &[OUTPUT_REGISTER], &mut output)?;
    i2c.write(
        ADDRESS,
        &[OUTPUT_REGISTER, (output[0] & !0xe0) | state.output_bits()],
    )
}

pub fn button_pressed<I: I2c>(i2c: &mut I) -> Result<bool, I::Error> {
    let mut input = [0];
    i2c.write_read(ADDRESS, &[INPUT_REGISTER], &mut input)?;
    Ok(input[0] & 1 == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use embedded_hal::i2c::{ErrorKind, ErrorType, Operation};
    use std::vec::Vec;

    #[derive(Default)]
    struct MockI2c {
        id: u8,
        fail_read: bool,
        fail_write_at: Option<usize>,
        output: u8,
        input: u8,
        writes: Vec<(u8, u8)>,
    }

    impl ErrorType for MockI2c {
        type Error = ErrorKind;
    }

    impl I2c for MockI2c {
        fn transaction(
            &mut self,
            address: u8,
            operations: &mut [Operation<'_>],
        ) -> Result<(), Self::Error> {
            assert_eq!(address, ADDRESS);
            match operations {
                [Operation::Write(register), Operation::Read(data)] => {
                    if self.fail_read {
                        return Err(ErrorKind::Other);
                    }
                    data[0] = match *register {
                        [ID_REGISTER] => self.id,
                        [OUTPUT_REGISTER] => self.output,
                        [INPUT_REGISTER] => self.input,
                        _ => panic!("unexpected register"),
                    };
                }
                [Operation::Write(bytes)] => {
                    if self.fail_write_at == Some(self.writes.len()) {
                        return Err(ErrorKind::Other);
                    }
                    self.writes.push((bytes[0], bytes[1]));
                    if bytes[0] == OUTPUT_REGISTER {
                        self.output = bytes[1];
                    }
                }
                _ => panic!("unexpected I2C transaction"),
            }
            Ok(())
        }
    }

    #[test]
    fn configures_expander_with_radio_front_end_off() {
        let mut i2c = MockI2c {
            id: 1,
            ..Default::default()
        };
        assert_eq!(init(&mut i2c), Ok(()));
        assert_eq!(
            i2c.writes,
            [
                (0x05, 0x80),
                (0x07, 0x1c),
                (0x03, 0xe0),
                (0x0d, 0xc3),
                (0x0b, 0xc3),
                (0x09, 0x03),
                (0x11, 0xfc),
            ]
        );
    }

    #[test]
    fn rejects_zero_id_without_writing() {
        let mut i2c = MockI2c::default();
        assert_eq!(init(&mut i2c), Err(InitError::InvalidExpanderId));
        assert!(i2c.writes.is_empty());
    }

    #[test]
    fn propagates_read_error_without_writing() {
        let mut i2c = MockI2c {
            fail_read: true,
            ..Default::default()
        };
        assert_eq!(init(&mut i2c), Err(InitError::I2c(ErrorKind::Other)));
        assert!(i2c.writes.is_empty());
    }

    #[test]
    fn expander_initialization_stops_at_each_write_error() {
        for index in 0..DEFAULT_CONFIGURATION.len() {
            let mut i2c = MockI2c {
                id: 1,
                fail_write_at: Some(index),
                ..Default::default()
            };
            assert_eq!(init(&mut i2c), Err(InitError::I2c(ErrorKind::Other)));
            assert_eq!(i2c.writes, DEFAULT_CONFIGURATION[..index]);
        }
    }

    #[test]
    fn switches_radio_front_end_without_changing_other_pins() {
        let mut i2c = MockI2c {
            output: 0x1b,
            ..Default::default()
        };
        switch_radio_front_end(&mut i2c, RadioFrontEnd::Reset).unwrap();
        switch_radio_front_end(&mut i2c, RadioFrontEnd::Standby).unwrap();
        switch_radio_front_end(&mut i2c, RadioFrontEnd::Receive).unwrap();
        assert_eq!(i2c.writes, [(0x05, 0x1b), (0x05, 0x9b), (0x05, 0xfb)]);
    }

    #[test]
    fn propagates_front_end_read_and_write_errors() {
        let mut i2c = MockI2c {
            fail_read: true,
            ..Default::default()
        };
        assert_eq!(
            switch_radio_front_end(&mut i2c, RadioFrontEnd::Receive),
            Err(ErrorKind::Other)
        );
        assert!(i2c.writes.is_empty());
        i2c.fail_read = false;
        i2c.fail_write_at = Some(0);
        assert_eq!(
            switch_radio_front_end(&mut i2c, RadioFrontEnd::Receive),
            Err(ErrorKind::Other)
        );
    }

    #[test]
    fn reads_the_active_low_button_and_propagates_errors() {
        let mut i2c = MockI2c {
            input: 1,
            ..Default::default()
        };
        assert_eq!(button_pressed(&mut i2c), Ok(false));
        i2c.input = 0xfe;
        assert_eq!(button_pressed(&mut i2c), Ok(true));
        i2c.fail_read = true;
        assert_eq!(button_pressed(&mut i2c), Err(ErrorKind::Other));
    }
}
