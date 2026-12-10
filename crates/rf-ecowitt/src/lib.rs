//! Ecowitt/Fine Offset packet decoding, independent of radio hardware.
#![no_std]

pub mod profiles;
pub mod ws90;

use core::time::Duration;

use rf_sensor::model::MeasurementKind;
use rf_sensor::{DecodeError, InvalidReason, SensorModelDefinition};

impl From<ws90::Error> for DecodeError {
    fn from(error: ws90::Error) -> Self {
        let reason = match error {
            ws90::Error::InvalidLength(actual) => InvalidReason::InvalidLength {
                expected: &[ws90::CORE_LEN, ws90::RECORD_LEN, ws90::RADIO_LEN],
                actual,
            },
            ws90::Error::InvalidFamily(actual) => InvalidReason::InvalidField {
                field: "family",
                expected: u64::from(ws90::FAMILY),
                actual: u64::from(actual),
            },
            ws90::Error::CoreCrc { expected, actual } => InvalidReason::Integrity {
                scope: "core",
                algorithm: "crc",
                expected: u64::from(expected),
                actual: u64::from(actual),
            },
            ws90::Error::CoreChecksum { expected, actual } => InvalidReason::Integrity {
                scope: "core",
                algorithm: "checksum",
                expected: u64::from(expected),
                actual: u64::from(actual),
            },
            ws90::Error::RecordCrc { expected, actual } => InvalidReason::Integrity {
                scope: "record",
                algorithm: "crc",
                expected: u64::from(expected),
                actual: u64::from(actual),
            },
            ws90::Error::RecordChecksum { expected, actual } => InvalidReason::Integrity {
                scope: "record",
                algorithm: "checksum",
                expected: u64::from(expected),
                actual: u64::from(actual),
            },
            ws90::Error::NonzeroPadding { offset, value } => {
                InvalidReason::NonzeroPadding { offset, value }
            }
        };
        Self::Invalid(reason)
    }
}

/// The Ecowitt WS90. Other Ecowitt families are `Unsupported` until they have
/// their own decoders.
pub struct Ws90;

pub const VENDOR: &str = "Ecowitt";
pub const WS90_MODEL_ID: &str = "ws90";

impl rf_sensor::Decoder for Ws90 {
    type SensorData = ws90::SensorData;
    const VENDOR: &'static str = VENDOR;
    const MODEL_ID: &'static str = WS90_MODEL_ID;
    const PROFILES: &'static [&'static str] = &profiles::WS90_PROFILE_IDS;
    const CAPABILITIES: &'static [MeasurementKind] = &ws90::MEASUREMENT_CAPABILITIES;
    const STALE_AFTER: Option<Duration> = Some(ws90::STALE_AFTER);

    fn decode(payload: &[u8]) -> Result<ws90::SensorData, DecodeError> {
        match payload.first().copied() {
            None => Err(DecodeError::Invalid(InvalidReason::EmptyPayload)),
            Some(ws90::FAMILY) => ws90::decode(payload).map_err(DecodeError::from),
            Some(_) => Err(DecodeError::Unsupported),
        }
    }
}

pub const WS90_MODEL: SensorModelDefinition<ws90::SensorData> = SensorModelDefinition::of::<Ws90>();

pub static MODELS: [SensorModelDefinition<ws90::SensorData>; 1] = [WS90_MODEL];
