//! The entities of a sensor: one per measurement it can report, then its diagnostics.

use core::fmt::Write as _;

use esphome_api_embedded::{Category, Kind as EntityKind, StateClass, TEXT_CAPACITY, Value};
use heapless::String;
use rf_sensor::model::{DeviceId, MeasurementKind, MeasurementValue};

use super::{Description, INFORMATION, RelayEntities, fnv, numeric, text};
use crate::services::{clock::utc_timestamp, rf::Device};

/// The longest label of a sensor, which names its sub-device and its option.
pub(super) const LABEL_CAPACITY: usize = 24;

/// A diagnostic of a sensor.
pub(super) struct Diagnostic {
    pub(super) description: Description,
    pub(super) value: fn(&RelayEntities, &Device) -> Value,
}

const fn diagnostic(
    name: &'static str,
    kind: EntityKind,
    value: fn(&RelayEntities, &Device) -> Value,
) -> Diagnostic {
    Diagnostic {
        description: Description {
            name,
            category: Category::Diagnostic,
            kind,
        },
        value,
    }
}

/// The diagnostics of a sensor, in the order they follow its measurements.
pub(super) static DIAGNOSTICS: [Diagnostic; 6] = [
    diagnostic(
        "Last seen",
        EntityKind::TextSensor {
            device_class: "timestamp",
        },
        |relay, device| {
            let unix_seconds = device
                .last_seen_ms()
                .and_then(|ms| relay.clock.unix_seconds_at(ms));
            let timestamp = unix_seconds.and_then(utc_timestamp);
            Value::TextSensor(timestamp.and_then(|timestamp| text(&timestamp)))
        },
    ),
    diagnostic(
        "Signal strength",
        numeric("dBm", 0, "signal_strength", StateClass::Measurement),
        |relay, device| {
            let dbm = relay.measurements.signal_dbm(device, relay.now_ms);
            Value::Sensor(dbm.map(f32::from))
        },
    ),
    diagnostic("Manufacturer", INFORMATION, |_, device| {
        Value::TextSensor(text(device.id().model.vendor))
    }),
    diagnostic("Model", INFORMATION, |_, device| {
        Value::TextSensor(Some(capitals(device.id().model.model_id, TEXT_CAPACITY)))
    }),
    diagnostic("Serial number", INFORMATION, |_, device| {
        Value::TextSensor(text(&serial_number(device.id())))
    }),
    diagnostic("Firmware version", INFORMATION, |_, device| {
        Value::TextSensor(device.firmware_version().and_then(text))
    }),
];

fn measurement(
    name: &'static str,
    unit: &'static str,
    accuracy_decimals: i32,
    device_class: &'static str,
    state_class: StateClass,
) -> Description {
    Description {
        name,
        category: Category::Primary,
        kind: numeric(unit, accuracy_decimals, device_class, state_class),
    }
}

pub(super) fn describe(kind: MeasurementKind) -> Description {
    use MeasurementKind as Kind;
    use StateClass::{Measurement, MeasurementAngle, TotalIncreasing};
    match kind {
        Kind::Temperature => measurement("Temperature", "°C", 1, "temperature", Measurement),
        Kind::Humidity => measurement("Humidity", "%", 0, "humidity", Measurement),
        Kind::WindAverage => measurement("Wind speed", "m/s", 1, "wind_speed", Measurement),
        Kind::WindGust => measurement("Wind gust", "m/s", 1, "wind_speed", Measurement),
        Kind::WindDirection => {
            measurement("Wind direction", "°", 0, "wind_direction", MeasurementAngle)
        }
        Kind::Light => measurement("Illuminance", "lx", 0, "illuminance", Measurement),
        Kind::UvIndex => measurement("UV index", "UV index", 1, "", Measurement),
        Kind::RainTotal => measurement("Rain total", "mm", 1, "precipitation", TotalIncreasing),
        Kind::BatteryVoltage => Description {
            category: Category::Diagnostic,
            ..measurement("Battery voltage", "V", 2, "voltage", Measurement)
        },
        Kind::SupercapVoltage => Description {
            category: Category::Diagnostic,
            ..measurement("Supercap voltage", "V", 2, "voltage", Measurement)
        },
        Kind::RainActive => Description {
            name: "Rain",
            category: Category::Primary,
            kind: EntityKind::BinarySensor {
                device_class: "moisture",
            },
        },
    }
}

/// The value of a measurement, missing once it is stale.
pub(super) fn measured(relay: &RelayEntities, device: &Device, kind: MeasurementKind) -> Value {
    let measured = relay
        .measurements
        .value(device, kind, relay.now_ms)
        .map(|measurement| measurement.value());
    if kind.is_numeric() {
        Value::Sensor(match measured {
            Some(MeasurementValue::Numeric(value)) => Some(value),
            _ => None,
        })
    } else {
        Value::BinarySensor(match measured {
            Some(MeasurementValue::Binary(active)) => Some(active),
            _ => None,
        })
    }
}

/// The part of `value` that fits `limit` bytes, cut between characters.
fn truncated(value: &str, limit: usize) -> &str {
    let end = value
        .char_indices()
        .map(|(start, character)| start + character.len_utf8())
        .take_while(|end| *end <= limit)
        .last()
        .unwrap_or(0);
    &value[..end]
}

/// The part of `value` that fits `limit` bytes, which are at most `N`, in capitals.
fn capitals<const N: usize>(value: &str, limit: usize) -> String<N> {
    let mut capitals = String::new();
    // Cannot overflow: the value was cut to fit.
    for character in truncated(value, limit).chars() {
        let _ = capitals.push(character.to_ascii_uppercase());
    }
    capitals
}

/// The number a sensor transmits, which is its serial number.
fn serial_number(id: DeviceId) -> String<8> {
    let mut number = String::new();
    // Cannot overflow: a `u32` has at most 8 hexadecimal digits.
    let _ = write!(number, "{:06x}", id.device);
    number
}

/// How a sensor is named, as a sub-device and among the options: its model in capitals, cut to
/// fit, and its number.
pub(super) fn sensor_label(id: DeviceId) -> String<LABEL_CAPACITY> {
    let number = serial_number(id);
    let mut label = capitals(id.model.model_id, LABEL_CAPACITY - 1 - number.len());
    // Cannot overflow: the model was cut to leave room for the rest.
    let _ = write!(label, " {number}");
    label
}

/// The complete identity of a sensor, as bytes to hash.
fn identity(id: DeviceId) -> impl Iterator<Item = u8> {
    id.model
        .vendor
        .bytes()
        .chain([0])
        .chain(id.model.model_id.bytes())
        .chain([0])
        .chain(id.device.to_le_bytes())
}

/// The key of a sensor's entity: its sensor and name, which Home Assistant identifies it by too.
pub(super) fn key(device: &Device, name: &str) -> u32 {
    fnv(identity(device.id()).chain(name.bytes()))
}

/// The sub-device of a sensor, never 0, which is the relay.
pub(super) fn sub_device_id(id: DeviceId) -> u32 {
    fnv(identity(id)).max(1)
}

#[cfg(test)]
mod tests {
    use super::{super::test_support::*, *};
    use crate::services::{
        clock::WallClock,
        rf::{Measurements, test_support::*},
        settings::DeviceNames,
    };
    use esphome_api_embedded::Entities;
    use rf_sensor::SensorModelKey;
    use std::vec;

    #[test]
    fn describes_each_kind_with_a_matching_value_shape() {
        let measurements = two_devices();
        let names = DeviceNames::default();
        let entities = entities(&measurements, &names);
        for (index, kind) in ALL_KINDS.iter().enumerate() {
            let numeric = kind.is_numeric();
            let entity = entities.entity(index).unwrap();
            let reading = entities.reading(index).unwrap();
            assert_eq!(matches!(entity.kind, EntityKind::Sensor { .. }), numeric);
            assert_eq!(matches!(reading, Value::Sensor(_)), numeric);
        }
        assert_eq!(entities.entity(8).unwrap().category, Category::Diagnostic);
        assert_eq!(entities.entity(0).unwrap().category, Category::Primary);
    }

    #[test]
    fn wind_direction_is_an_angle() {
        let measurements = two_devices();
        let names = DeviceNames::default();
        let entity = entities(&measurements, &names).entity(4).unwrap();
        assert_eq!(
            entity.kind,
            EntityKind::Sensor {
                unit: "°",
                accuracy_decimals: 0,
                device_class: "wind_direction",
                state_class: StateClass::MeasurementAngle,
            }
        );
    }

    #[test]
    fn readings_carry_the_values_and_go_missing_when_stale() {
        let measurements = two_devices();
        let names = DeviceNames::default();
        let at = |now_ms, index| {
            RelayEntities {
                now_ms,
                ..entities(&measurements, &names)
            }
            .reading(index)
            .unwrap()
        };
        assert_eq!(at(999, 0), Value::Sensor(Some(21.4)));
        assert_eq!(at(999, 10), Value::BinarySensor(Some(true)));
        assert_eq!(at(1000, 0), Value::Sensor(None));
        assert_eq!(at(1000, 10), Value::BinarySensor(None));
    }

    #[test]
    fn names_fit_even_for_long_model_names() {
        let mut measurements = Measurements::new(None);
        let long = SensorModelKey {
            vendor: "Vendor",
            model_id: "a-very-long-model-name-that-would-not-fit-in-an-entity-name",
        };
        let sensor = TestSample {
            id: DeviceId {
                model: long,
                device: u32::MAX,
            },
            values: vec![],
            firmware: None,
        };
        measurements.update(&sensor, &ALL_KINDS, None, 0).unwrap();
        let names = DeviceNames::default();
        let entities = entities(&measurements, &names);
        let name = entities.sub_device(0).unwrap().name;
        assert_eq!(name.as_str(), "A-VERY-LONG-MOD ffffffff");
        assert_eq!(sensor_label(sensor.id).as_str(), name.as_str());
    }

    #[test]
    fn last_seen_is_a_timestamp_once_the_clock_is_set() {
        let mut measurements = Measurements::new(None);
        measurements
            .update(&empty(1), &TEMPERATURE_ONLY, None, 5_000)
            .unwrap();
        let names = DeviceNames::default();
        let mut clock = WallClock::new();
        let entities = |clock| RelayEntities {
            clock,
            ..entities(&measurements, &names)
        };
        let last_seen = entities(clock).entity(1).unwrap();
        assert_eq!(last_seen.category, Category::Diagnostic);
        assert_eq!(
            last_seen.kind,
            EntityKind::TextSensor {
                device_class: "timestamp"
            }
        );
        assert_eq!(value(&entities(clock), 1), Value::TextSensor(None));
        // Seen 8 s after boot minus 5 s: the packet came 3 s before the client's time.
        clock.set(1_777_639_496, 8_000);
        assert_eq!(
            value(&entities(clock), 1),
            Value::TextSensor(text("2026-05-01T12:44:53Z"))
        );
    }

    #[test]
    fn a_sensor_tells_what_it_is_and_its_firmware_once_heard() {
        let mut measurements = Measurements::new(None);
        measurements
            .update(&sample(0x2b3c), &ALL_KINDS, timeout_ms(1000), 0)
            .unwrap();
        measurements.remember(id(3), &TEMPERATURE_ONLY, None);
        let names = DeviceNames::default();
        // The measurements are stale by now; what the sensor is does not go stale.
        let entities = RelayEntities {
            now_ms: 1000,
            ..entities(&measurements, &names)
        };
        // Manufacturer, model, serial number and firmware version.
        let identification = |first: usize| {
            (first..first + 4)
                .map(|index| value(&entities, index))
                .collect::<std::vec::Vec<_>>()
        };
        let expected = |serial, firmware| {
            [Some("Example"), Some("WEATHER"), Some(serial), firmware]
                .map(|value| Value::TextSensor(value.and_then(text)))
        };
        assert_eq!(identification(13), expected("002b3c", Some("1.6.0")));
        assert_eq!(identification(20), expected("000003", None));
    }

    #[test]
    fn a_device_reports_its_signal_strength_until_it_is_stale() {
        let mut measurements = two_devices();
        measurements.set_signal_dbm(id(1), -87);
        let names = DeviceNames::default();
        let fresh = entities(&measurements, &names);
        assert_eq!(value(&fresh, 12), Value::Sensor(Some(-87.0)));
        assert_eq!(value(&fresh, 19), Value::Sensor(None));
        let stale = RelayEntities {
            now_ms: 1000,
            ..fresh
        };
        assert_eq!(value(&stale, 12), Value::Sensor(None));
    }

    #[test]
    fn labels_are_cut_between_characters() {
        assert_eq!(truncated("abcdef", 3), "abc");
        assert_eq!(truncated("abc", 8), "abc");
        assert_eq!(truncated("äbc", 1), "");
        assert_eq!(truncated("äbc", 2), "ä");
        assert_eq!(truncated("abc", 0), "");
    }
}
