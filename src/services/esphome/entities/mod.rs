//! Presents the relay as the entities a Home Assistant client sees.
//!
//! Each sensor is a sub-device with an entity per measurement it can report, followed by its
//! diagnostics: when it was last heard, how strong its signal was and what it is. The relay's own
//! entities come last: its settings, its diagnostics and its buttons.
//!
//! Home Assistant identifies an entity by its sub-device, kind and name, and shows the name after
//! that of the device, so a sensor's entities are named after the measurement alone. Sub-device
//! IDs are hashes of the sensor's identity, and keys of the identity and name, so neither
//! changes when sensors are heard in another order.

mod relay;
mod sensors;

use core::net::Ipv4Addr;

use esphome_api_embedded::{
    Category, Entities, Entity, Kind as EntityKind, NAME_CAPACITY, StateClass, SubDevice, Text,
    Value,
};
use heapless::String;
use rf_sensor::model::{DeviceId, MeasurementKind};

use crate::services::{
    clock::WallClock,
    rf::{Device, Measurements},
    settings::{DeviceNames, NameError},
};

const FNV_OFFSET: u32 = 0x811c_9dc5;
const FNV_PRIME: u32 = 0x0100_0193;

/// A text sensor of plain information.
const INFORMATION: EntityKind = EntityKind::TextSensor { device_class: "" };

/// The entities of the relay: those of all devices in `measurements`, valued as of `now_ms`,
/// then its own.
pub struct RelayEntities<'a> {
    pub measurements: &'a Measurements,
    pub names: &'a DeviceNames,
    pub clock: WallClock,
    /// Milliseconds since boot, which is also the uptime.
    pub now_ms: u64,
    /// `None` while not connected.
    pub wifi_dbm: Option<i32>,
    pub address: Option<Ipv4Addr>,
    /// Why the relay last restarted.
    pub last_restart: &'a str,
}

/// What a client asked for and the relay agrees to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    HomeSensor(Option<DeviceId>),
    Names(DeviceNames),
    CleanUpOldSensors,
    Restart,
}

/// Why a command is not followed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The key belongs to no setting, or the command does not suit it.
    UnknownSetting,
    /// The option is not one of the select's current ones.
    UnknownOption,
    InvalidName(NameError),
}

/// What an entity is, wherever it belongs.
#[derive(Clone)]
struct Description {
    name: &'static str,
    category: Category,
    kind: EntityKind,
}

/// What is listed at an index.
enum Slot<'a> {
    Measurement(&'a Device, MeasurementKind),
    Diagnostic(&'a Device, &'static sensors::Diagnostic),
    Relay(&'static relay::Own),
}

impl<'a> RelayEntities<'a> {
    fn locate(&self, mut index: usize) -> Option<Slot<'a>> {
        for device in self.measurements.devices() {
            let kinds = device.capabilities();
            if let Some(&kind) = kinds.get(index) {
                return Some(Slot::Measurement(device, kind));
            }
            index -= kinds.len();
            if let Some(diagnostic) = sensors::DIAGNOSTICS.get(index) {
                return Some(Slot::Diagnostic(device, diagnostic));
            }
            index -= sensors::DIAGNOSTICS.len();
        }
        relay::OWN.get(index).map(Slot::Relay)
    }
}

impl Entities for RelayEntities<'_> {
    fn count(&self) -> usize {
        self.measurements
            .devices()
            .iter()
            .map(|device| device.capabilities().len() + sensors::DIAGNOSTICS.len())
            .sum::<usize>()
            + relay::OWN.len()
    }

    fn entity(&self, index: usize) -> Option<Entity> {
        let (device, description) = match self.locate(index)? {
            Slot::Measurement(device, kind) => (Some(device), sensors::describe(kind)),
            Slot::Diagnostic(device, diagnostic) => (Some(device), diagnostic.description.clone()),
            Slot::Relay(own) => (None, own.description.clone()),
        };
        let (key, device_id) = match device {
            Some(device) => (
                sensors::key(device, description.name),
                sensors::sub_device_id(device.id()),
            ),
            None => (relay::key(description.name), 0),
        };
        Some(Entity {
            key,
            name: entity_name(description.name),
            category: description.category,
            kind: description.kind,
            device_id,
        })
    }

    fn sub_device(&self, index: usize) -> Option<SubDevice> {
        let id = self.measurements.devices().get(index)?.id();
        Some(SubDevice {
            id: sensors::sub_device_id(id),
            name: entity_name(&sensors::sensor_label(id)),
        })
    }

    fn reading(&self, index: usize) -> Option<Value> {
        match self.locate(index)? {
            Slot::Measurement(device, kind) => Some(sensors::measured(self, device, kind)),
            Slot::Diagnostic(device, diagnostic) => Some((diagnostic.value)(self, device)),
            Slot::Relay(own) => self.own_value(own),
        }
    }

    fn options(&self, index: usize, option: &mut dyn FnMut(&str)) {
        if matches!(self.locate(index), Some(Slot::Relay(own)) if own.has_options()) {
            for choice in self.choices() {
                option(&choice.label);
            }
        }
    }

    /// The options of the home sensor select.
    fn layout(&self) -> u32 {
        fnv(self
            .choices()
            .iter()
            .flat_map(|choice| choice.label.bytes().chain([0])))
    }
}

const fn numeric(
    unit: &'static str,
    accuracy_decimals: i32,
    device_class: &'static str,
    state_class: StateClass,
) -> EntityKind {
    EntityKind::Sensor {
        unit,
        accuracy_decimals,
        device_class,
        state_class,
    }
}

fn text(value: &str) -> Option<Text> {
    Text::try_from(value).ok()
}

/// An entity or sub-device name; those of the relay fit, as they are fixed or labels.
fn entity_name(name: &str) -> String<NAME_CAPACITY> {
    String::try_from(name).unwrap_or_default()
}

fn fnv(bytes: impl Iterator<Item = u8>) -> u32 {
    bytes.fold(FNV_OFFSET, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(FNV_PRIME)
    })
}

#[cfg(test)]
mod test_support {
    use super::*;
    use crate::services::rf::test_support::*;

    pub(super) fn two_devices() -> Measurements {
        let mut measurements = Measurements::new(None);
        measurements
            .update(&sample(1), &ALL_KINDS, timeout_ms(1000), 0)
            .unwrap();
        measurements
            .update(&empty(0x2b3c4d), &TEMPERATURE_ONLY, timeout_ms(1000), 0)
            .unwrap();
        measurements
    }

    pub(super) fn entities<'a>(
        measurements: &'a Measurements,
        names: &'a DeviceNames,
    ) -> RelayEntities<'a> {
        RelayEntities {
            measurements,
            names,
            clock: WallClock::new(),
            now_ms: 0,
            wifi_dbm: None,
            address: None,
            last_restart: "power on",
        }
    }

    pub(super) fn value(entities: &RelayEntities, index: usize) -> Value {
        entities.reading(index).unwrap()
    }

    pub(super) fn label(entities: &RelayEntities, index: usize) -> std::string::String {
        entities.entity(index).unwrap().name.as_str().into()
    }
}

#[cfg(test)]
mod tests {
    use super::{test_support::*, *};
    use crate::services::rf::test_support::*;
    use std::collections::HashSet;

    #[test]
    fn lists_every_capability_of_every_device_then_when_it_was_last_heard_then_the_relay() {
        let measurements = two_devices();
        let names = DeviceNames::default();
        let entities = entities(&measurements, &names);
        assert_eq!(entities.count(), 35);
        let name = |index| label(&entities, index);
        assert_eq!(name(0), "Temperature");
        assert_eq!(name(10), "Rain");
        assert_eq!(name(17), "Temperature");
        for first in [11, 18] {
            let diagnostics: std::vec::Vec<_> = (first..first + 6).map(name).collect();
            assert_eq!(
                diagnostics,
                [
                    "Last seen",
                    "Signal strength",
                    "Manufacturer",
                    "Model",
                    "Serial number",
                    "Firmware version",
                ]
            );
        }
        let relay_names: std::vec::Vec<_> = (24..35).map(name).collect();
        assert_eq!(
            relay_names,
            [
                "Home sensor",
                "Device name",
                "Hostname",
                "Uptime",
                "Wi-Fi signal",
                "IP address",
                "Packets received",
                "Packets rejected",
                "Last restart",
                "Clean up old sensors",
                "Restart",
            ]
        );
        assert!(entities.entity(35).is_none());
        assert!(entities.reading(35).is_none());
    }

    #[test]
    fn each_sensor_is_a_sub_device_with_its_entities() {
        let mut measurements = two_devices();
        measurements.remember(id(3), &TEMPERATURE_ONLY, None);
        let names = DeviceNames::default();
        let entities = entities(&measurements, &names);
        let sub_device = |index| {
            let device = entities.sub_device(index).unwrap();
            (device.id, std::string::String::from(device.name.as_str()))
        };
        assert_eq!(sub_device(0).1, "WEATHER 000001");
        assert_eq!(sub_device(1).1, "WEATHER 2b3c4d");
        assert_eq!(sub_device(2).1, "WEATHER 000003");
        assert_ne!(sub_device(0).0, sub_device(1).0);
        assert!(entities.sub_device(3).is_none());
        let device_of = |index| entities.entity(index).unwrap().device_id;
        for (range, device) in [(0..17, 0), (17..24, 1), (24..31, 2)] {
            for index in range {
                assert_eq!(device_of(index), sub_device(device).0, "{index}");
            }
        }
        for index in 31..entities.count() {
            assert_eq!(device_of(index), 0, "{index}");
        }
        // A sensor only remembered has no values yet.
        assert_eq!(value(&entities, 24), Value::Sensor(None));
        assert_eq!(value(&entities, 25), Value::TextSensor(None));
    }

    #[test]
    fn keys_are_unique() {
        let measurements = two_devices();
        let names = DeviceNames::default();
        let entities = entities(&measurements, &names);
        let keys: HashSet<u32> = (0..entities.count())
            .map(|index| entities.entity(index).unwrap().key)
            .collect();
        assert_eq!(keys.len(), 35);
    }
}
