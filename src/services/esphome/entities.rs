//! Presents the stored measurements as the entities a Home Assistant client sees.
//!
//! Every measurement a device can report becomes one entity, so the entity
//! list follows the devices' capabilities in discovery order. Keys are derived
//! from the device identity, not from the position, so Home Assistant keeps
//! its history when devices appear in another order after a restart.

use core::fmt::Write as _;

use esphome_api_embedded::{Entities, Entity, Kind as EntityKind, Reading, StateClass, Value};
use heapless::String;
use rf_sensor::model::{MeasurementKind, MeasurementValue};

use crate::services::rf::{Device, Measurements};

const FNV_OFFSET: u32 = 0x811c_9dc5;
const FNV_PRIME: u32 = 0x0100_0193;

/// Leaves room in the entity name for the device number and the label.
const MODEL_NAME_CHARACTERS: usize = 20;

/// The entities of all devices in `measurements`, valued as of `now_ms`.
pub struct MeasurementEntities<'a> {
    measurements: &'a Measurements,
    now_ms: u64,
}

impl<'a> MeasurementEntities<'a> {
    pub fn new(measurements: &'a Measurements, now_ms: u64) -> Self {
        Self {
            measurements,
            now_ms,
        }
    }

    fn locate(&self, mut index: usize) -> Option<(&'a Device, MeasurementKind)> {
        for device in self.measurements.devices() {
            let kinds = device.capabilities();
            if let Some(&kind) = kinds.get(index) {
                return Some((device, kind));
            }
            index -= kinds.len();
        }
        None
    }
}

impl Entities for MeasurementEntities<'_> {
    fn count(&self) -> usize {
        self.measurements
            .devices()
            .iter()
            .map(|device| device.capabilities().len())
            .sum()
    }

    fn entity(&self, index: usize) -> Option<Entity> {
        let (device, kind) = self.locate(index)?;
        let description = describe(kind);
        let model_id = device.id().model.model_id;
        let model_end = model_id
            .char_indices()
            .nth(MODEL_NAME_CHARACTERS)
            .map_or(model_id.len(), |(end, _)| end);
        let mut name = String::new();
        // Cannot overflow: the parts are bounded by `MODEL_NAME_CHARACTERS` and the labels.
        let _ = write!(
            name,
            "{} {:06x} {}",
            &model_id[..model_end],
            device.id().device,
            description.label
        );
        Some(Entity {
            key: key(device, description.code),
            name,
            diagnostic: description.diagnostic,
            kind: description.kind,
        })
    }

    fn reading(&self, index: usize) -> Option<Reading> {
        let (device, kind) = self.locate(index)?;
        let measured = self
            .measurements
            .value(device, kind, self.now_ms)
            .map(|measurement| measurement.value());
        let value = if kind.is_numeric() {
            Value::Sensor(match measured {
                Some(MeasurementValue::Numeric(value)) => Some(value),
                _ => None,
            })
        } else {
            Value::BinarySensor(match measured {
                Some(MeasurementValue::Binary(active)) => Some(active),
                _ => None,
            })
        };
        Some(Reading {
            key: key(device, describe(kind).code),
            value,
        })
    }
}

struct Description {
    /// Part of the entity key; never renumber, or Home Assistant loses its history.
    code: u8,
    label: &'static str,
    diagnostic: bool,
    kind: EntityKind,
}

fn sensor(
    code: u8,
    label: &'static str,
    unit: &'static str,
    accuracy_decimals: i32,
    device_class: &'static str,
    state_class: StateClass,
) -> Description {
    Description {
        code,
        label,
        diagnostic: false,
        kind: EntityKind::Sensor {
            unit,
            accuracy_decimals,
            device_class,
            state_class,
        },
    }
}

fn describe(kind: MeasurementKind) -> Description {
    use StateClass::{Measurement, MeasurementAngle, TotalIncreasing};
    match kind {
        MeasurementKind::Temperature => {
            sensor(1, "Temperature", "°C", 1, "temperature", Measurement)
        }
        MeasurementKind::Humidity => sensor(2, "Humidity", "%", 0, "humidity", Measurement),
        MeasurementKind::WindAverage => {
            sensor(3, "Wind speed", "m/s", 1, "wind_speed", Measurement)
        }
        MeasurementKind::WindGust => sensor(4, "Wind gust", "m/s", 1, "wind_speed", Measurement),
        MeasurementKind::WindDirection => sensor(
            5,
            "Wind direction",
            "°",
            0,
            "wind_direction",
            MeasurementAngle,
        ),
        MeasurementKind::Light => sensor(6, "Illuminance", "lx", 0, "illuminance", Measurement),
        MeasurementKind::UvIndex => sensor(7, "UV index", "UV index", 1, "", Measurement),
        MeasurementKind::RainTotal => {
            sensor(8, "Rain total", "mm", 1, "precipitation", TotalIncreasing)
        }
        MeasurementKind::BatteryVoltage => Description {
            diagnostic: true,
            ..sensor(9, "Battery voltage", "V", 2, "voltage", Measurement)
        },
        MeasurementKind::SupercapVoltage => Description {
            diagnostic: true,
            ..sensor(10, "Supercap voltage", "V", 2, "voltage", Measurement)
        },
        MeasurementKind::RainActive => Description {
            code: 11,
            label: "Rain",
            diagnostic: false,
            kind: EntityKind::BinarySensor {
                device_class: "moisture",
            },
        },
    }
}

/// FNV-1a over the complete identity of the entity.
fn key(device: &Device, code: u8) -> u32 {
    let id = device.id();
    id.model
        .vendor
        .bytes()
        .chain([0])
        .chain(id.model.model_id.bytes())
        .chain([0])
        .chain(id.device.to_le_bytes())
        .chain([code])
        .fold(FNV_OFFSET, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(FNV_PRIME)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::rf::test_support::*;
    use rf_sensor::SensorModelKey;
    use std::{collections::HashSet, vec};

    fn two_devices() -> Measurements {
        let mut measurements = Measurements::new(None, Some(1000));
        measurements.update(&sample(1), &ALL_KINDS, 0).unwrap();
        measurements
            .update(&empty(0x2b3c4d), &TEMPERATURE_ONLY, 0)
            .unwrap();
        measurements
    }

    #[test]
    fn lists_every_capability_of_every_device_in_discovery_order() {
        let measurements = two_devices();
        let entities = MeasurementEntities::new(&measurements, 0);
        assert_eq!(entities.count(), 12);
        let name = |index| entities.entity(index).unwrap().name;
        assert_eq!(name(0), "weather 000001 Temperature");
        assert_eq!(name(10), "weather 000001 Rain");
        assert_eq!(name(11), "weather 2b3c4d Temperature");
        assert!(entities.entity(12).is_none());
        assert!(entities.reading(12).is_none());
    }

    #[test]
    fn keys_are_unique_stable_and_shared_with_the_readings() {
        let measurements = two_devices();
        let entities = MeasurementEntities::new(&measurements, 0);
        let keys: HashSet<u32> = (0..entities.count())
            .map(|index| entities.entity(index).unwrap().key)
            .collect();
        assert_eq!(keys.len(), 12);
        for index in 0..entities.count() {
            assert_eq!(
                entities.entity(index).unwrap().key,
                entities.reading(index).unwrap().key
            );
        }
        // Pinned: changing a key makes Home Assistant forget the entity's history.
        assert_eq!(entities.entity(0).unwrap().key, 0xbe44_f93d);
        assert_eq!(entities.entity(10).unwrap().key, 0xb444_e97f);
    }

    #[test]
    fn describes_each_kind_with_a_matching_value_shape() {
        let measurements = two_devices();
        let entities = MeasurementEntities::new(&measurements, 0);
        for (index, kind) in ALL_KINDS.iter().enumerate() {
            let numeric = kind.is_numeric();
            let entity = entities.entity(index).unwrap();
            let reading = entities.reading(index).unwrap();
            assert_eq!(matches!(entity.kind, EntityKind::Sensor { .. }), numeric);
            assert_eq!(matches!(reading.value, Value::Sensor(_)), numeric);
        }
        assert!(entities.entity(8).unwrap().diagnostic);
        assert!(!entities.entity(0).unwrap().diagnostic);
    }

    #[test]
    fn wind_direction_is_an_angle() {
        let measurements = two_devices();
        let entity = MeasurementEntities::new(&measurements, 0)
            .entity(4)
            .unwrap();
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
        let value = |now_ms, index| {
            MeasurementEntities::new(&measurements, now_ms)
                .reading(index)
                .unwrap()
                .value
        };
        assert_eq!(value(999, 0), Value::Sensor(Some(21.4)));
        assert_eq!(value(999, 10), Value::BinarySensor(Some(true)));
        assert_eq!(value(1000, 0), Value::Sensor(None));
        assert_eq!(value(1000, 10), Value::BinarySensor(None));
    }

    #[test]
    fn names_fit_even_for_long_model_names() {
        let mut measurements = Measurements::new(None, None);
        let long = SensorModelKey {
            vendor: "Vendor",
            model_id: "a-very-long-model-name-that-would-not-fit-in-an-entity-name",
        };
        let sensor = TestSample {
            id: rf_sensor::model::DeviceId {
                model: long,
                device: u32::MAX,
            },
            values: vec![],
        };
        measurements.update(&sensor, &ALL_KINDS, 0).unwrap();
        let entities = MeasurementEntities::new(&measurements, 0);
        for (index, kind) in ALL_KINDS.iter().enumerate() {
            let name = entities.entity(index).unwrap().name;
            assert!(name.ends_with(describe(*kind).label), "{name}");
        }
    }
}
