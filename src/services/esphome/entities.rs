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

use core::{fmt::Write as _, net::Ipv4Addr};

use esphome_api_embedded::{
    Category, Command, Entities, Entity, Kind as EntityKind, NAME_CAPACITY, StateClass, SubDevice,
    TEXT_CAPACITY, Text, Value,
};
use heapless::{String, Vec};
use rf_sensor::model::{DeviceId, MeasurementKind, MeasurementValue};

use crate::services::{
    clock::{WallClock, utc_timestamp},
    rf::{DEVICE_CAPACITY, Device, Measurements},
    settings::{DEVICE_NAME_CAPACITY, DeviceNames, HOSTNAME_CAPACITY, NameError},
};

const FNV_OFFSET: u32 = 0x811c_9dc5;
const FNV_PRIME: u32 = 0x0100_0193;

/// The longest label of a sensor, which names its sub-device and its option.
const LABEL_CAPACITY: usize = 24;
/// None and every sensor; a home sensor not heard yet has its place kept among them.
const MAX_OPTIONS: usize = DEVICE_CAPACITY + 1;
/// Not a sensor: the choice of no home sensor.
const NO_SENSOR: &str = "None";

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

/// The entities of the relay itself, in the order they follow the devices' entities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Item {
    HomeSensor,
    DeviceName,
    Hostname,
    Uptime,
    WifiSignal,
    IpAddress,
    PacketsReceived,
    PacketsRejected,
    LastRestart,
    CleanUpOldSensors,
    Restart,
}

impl Item {
    const ALL: [Item; 11] = [
        Item::HomeSensor,
        Item::DeviceName,
        Item::Hostname,
        Item::Uptime,
        Item::WifiSignal,
        Item::IpAddress,
        Item::PacketsReceived,
        Item::PacketsRejected,
        Item::LastRestart,
        Item::CleanUpOldSensors,
        Item::Restart,
    ];

    fn describe(self) -> (&'static str, Category, EntityKind) {
        use StateClass::{Measurement, TotalIncreasing};
        match self {
            Item::HomeSensor => ("Home sensor", Category::Config, EntityKind::Select),
            Item::DeviceName => (
                "Device name",
                Category::Config,
                EntityKind::Text {
                    max_length: DEVICE_NAME_CAPACITY as u32,
                },
            ),
            Item::Hostname => (
                "Hostname",
                Category::Config,
                EntityKind::Text {
                    max_length: HOSTNAME_CAPACITY as u32,
                },
            ),
            Item::Uptime => (
                "Uptime",
                Category::Diagnostic,
                EntityKind::Sensor {
                    unit: "s",
                    accuracy_decimals: 0,
                    // Not "uptime": a numeric one is taken for the time of boot.
                    device_class: "duration",
                    state_class: StateClass::None,
                },
            ),
            Item::WifiSignal => (
                "Wi-Fi signal",
                Category::Diagnostic,
                EntityKind::Sensor {
                    unit: "dBm",
                    accuracy_decimals: 0,
                    device_class: "signal_strength",
                    state_class: Measurement,
                },
            ),
            Item::IpAddress => (
                "IP address",
                Category::Diagnostic,
                EntityKind::TextSensor { device_class: "" },
            ),
            Item::PacketsReceived => (
                "Packets received",
                Category::Diagnostic,
                counter_kind(TotalIncreasing),
            ),
            Item::PacketsRejected => (
                "Packets rejected",
                Category::Diagnostic,
                counter_kind(TotalIncreasing),
            ),
            Item::LastRestart => (
                "Last restart",
                Category::Diagnostic,
                EntityKind::TextSensor { device_class: "" },
            ),
            Item::CleanUpOldSensors => (
                "Clean up old sensors",
                Category::Config,
                EntityKind::Button { device_class: "" },
            ),
            Item::Restart => (
                "Restart",
                Category::Config,
                EntityKind::Button {
                    device_class: "restart",
                },
            ),
        }
    }

    /// The wizard names the entities by key, so a renamed one needs its new key there.
    fn key(self) -> u32 {
        fnv(b"relay\0".iter().copied().chain(self.describe().0.bytes()))
    }
}

/// The diagnostics of a sensor, in the order they follow its measurements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Detail {
    LastSeen,
    Signal,
    Manufacturer,
    Model,
    SerialNumber,
    FirmwareVersion,
}

impl Detail {
    const ALL: [Detail; 6] = [
        Detail::LastSeen,
        Detail::Signal,
        Detail::Manufacturer,
        Detail::Model,
        Detail::SerialNumber,
        Detail::FirmwareVersion,
    ];
}

enum Slot<'a> {
    Measurement(&'a Device, MeasurementKind),
    Detail(&'a Device, Detail),
    Relay(Item),
}

/// An option of the home sensor select: a sensor, or none.
struct Choice {
    label: String<LABEL_CAPACITY>,
    sensor: Option<DeviceId>,
}

impl<'a> RelayEntities<'a> {
    fn locate(&self, mut index: usize) -> Option<Slot<'a>> {
        for device in self.measurements.devices() {
            let kinds = device.capabilities();
            if let Some(&kind) = kinds.get(index) {
                return Some(Slot::Measurement(device, kind));
            }
            index -= kinds.len();
            if let Some(&detail) = Detail::ALL.get(index) {
                return Some(Slot::Detail(device, detail));
            }
            index -= Detail::ALL.len();
        }
        Item::ALL.get(index).copied().map(Slot::Relay)
    }

    /// None, every sensor heard so far, and the home sensor if it was not heard yet. A sensor
    /// that cannot fit is left out; the home sensor is the last of them.
    fn choices(&self) -> Vec<Choice, MAX_OPTIONS> {
        let mut choices = Vec::new();
        let none = Choice {
            label: String::try_from(NO_SENSOR).unwrap_or_default(),
            sensor: None,
        };
        let _ = choices.push(none);
        let heard = self.measurements.devices().iter().map(Device::id);
        let home = self.measurements.home_sensor();
        let unheard = home.filter(|home| self.measurements.device(*home).is_none());
        for id in heard.chain(unheard) {
            let _ = choices.push(Choice {
                label: sensor_label(id),
                sensor: Some(id),
            });
        }
        choices
    }

    /// Decides what a command from a client changes, if it is valid.
    pub fn interpret(&self, command: &Command) -> Result<Change, Refusal> {
        match command {
            Command::Select { key, option } if *key == Item::HomeSensor.key() => self
                .choices()
                .iter()
                .find(|choice| choice.label.as_str() == option.as_str())
                .map(|choice| Change::HomeSensor(choice.sensor))
                .ok_or(Refusal::UnknownOption),
            Command::Text { key, text } if *key == Item::DeviceName.key() => {
                DeviceNames::new(self.names.hostname(), text)
                    .map(Change::Names)
                    .map_err(Refusal::InvalidName)
            }
            Command::Text { key, text } if *key == Item::Hostname.key() => {
                DeviceNames::new(text, self.names.device_name())
                    .map(Change::Names)
                    .map_err(Refusal::InvalidName)
            }
            Command::Button { key } if *key == Item::CleanUpOldSensors.key() => {
                Ok(Change::CleanUpOldSensors)
            }
            Command::Button { key } if *key == Item::Restart.key() => Ok(Change::Restart),
            _ => Err(Refusal::UnknownSetting),
        }
    }

    fn relay_entity(&self, item: Item) -> Entity {
        let (name, category, kind) = item.describe();
        Entity {
            key: item.key(),
            name: entity_name(name),
            category,
            kind,
            device_id: 0,
        }
    }

    /// `None` for the buttons, which have no state.
    fn relay_value(&self, item: Item) -> Option<Value> {
        let reception = self.measurements.reception();
        Some(match item {
            Item::HomeSensor => {
                let home = self.measurements.chosen_home_sensor();
                let label = self
                    .choices()
                    .into_iter()
                    .find(|choice| choice.sensor == home)
                    .map(|choice| choice.label);
                Value::Select(label.and_then(|label| text(&label)))
            }
            Item::DeviceName => Value::Text(text(self.names.device_name())),
            Item::Hostname => Value::Text(text(self.names.hostname())),
            Item::Uptime => Value::Sensor(Some((self.now_ms / 1000) as f32)),
            Item::WifiSignal => Value::Sensor(self.wifi_dbm.map(|dbm| dbm as f32)),
            Item::IpAddress => Value::TextSensor(self.address.and_then(|address| {
                let mut buffer = String::<15>::new();
                write!(buffer, "{address}").ok()?;
                text(&buffer)
            })),
            Item::PacketsReceived => Value::Sensor(Some(reception.accepted as f32)),
            Item::PacketsRejected => Value::Sensor(Some(reception.rejected as f32)),
            Item::LastRestart => Value::TextSensor(text(self.last_restart)),
            Item::CleanUpOldSensors | Item::Restart => return None,
        })
    }

    fn detail_entity(device: &Device, detail: Detail) -> Entity {
        let information = EntityKind::TextSensor { device_class: "" };
        let (name, kind) = match detail {
            Detail::LastSeen => (
                "Last seen",
                EntityKind::TextSensor {
                    device_class: "timestamp",
                },
            ),
            Detail::Signal => (
                "Signal strength",
                EntityKind::Sensor {
                    unit: "dBm",
                    accuracy_decimals: 0,
                    device_class: "signal_strength",
                    state_class: StateClass::Measurement,
                },
            ),
            Detail::Manufacturer => ("Manufacturer", information),
            Detail::Model => ("Model", information),
            Detail::SerialNumber => ("Serial number", information),
            Detail::FirmwareVersion => ("Firmware version", information),
        };
        Entity {
            key: key(device, name),
            name: entity_name(name),
            category: Category::Diagnostic,
            kind,
            device_id: sub_device_id(device.id()),
        }
    }

    fn detail_value(&self, device: &Device, detail: Detail) -> Value {
        let id = device.id();
        match detail {
            Detail::LastSeen => Value::TextSensor(self.last_seen(device)),
            Detail::Signal => {
                let dbm = self.measurements.signal_dbm(device, self.now_ms);
                Value::Sensor(dbm.map(f32::from))
            }
            Detail::Manufacturer => Value::TextSensor(text(id.model.vendor)),
            Detail::Model => Value::TextSensor(Some(capitals(id.model.model_id, TEXT_CAPACITY))),
            Detail::SerialNumber => Value::TextSensor(text(&serial_number(id))),
            Detail::FirmwareVersion => Value::TextSensor(device.firmware_version().and_then(text)),
        }
    }

    fn last_seen(&self, device: &Device) -> Option<Text> {
        let unix_seconds = self.clock.unix_seconds_at(device.last_seen_ms()?)?;
        text(&utc_timestamp(unix_seconds)?)
    }
}

impl Entities for RelayEntities<'_> {
    fn count(&self) -> usize {
        self.measurements
            .devices()
            .iter()
            .map(|device| device.capabilities().len() + Detail::ALL.len())
            .sum::<usize>()
            + Item::ALL.len()
    }

    fn entity(&self, index: usize) -> Option<Entity> {
        match self.locate(index)? {
            Slot::Measurement(device, kind) => {
                let description = describe(kind);
                Some(Entity {
                    key: key(device, description.label),
                    name: entity_name(description.label),
                    category: description.category,
                    kind: description.kind,
                    device_id: sub_device_id(device.id()),
                })
            }
            Slot::Detail(device, detail) => Some(Self::detail_entity(device, detail)),
            Slot::Relay(item) => Some(self.relay_entity(item)),
        }
    }

    fn sub_device(&self, index: usize) -> Option<SubDevice> {
        let id = self.measurements.devices().get(index)?.id();
        Some(SubDevice {
            id: sub_device_id(id),
            name: entity_name(&sensor_label(id)),
        })
    }

    fn reading(&self, index: usize) -> Option<Value> {
        Some(match self.locate(index)? {
            Slot::Measurement(device, kind) => {
                let measured = self
                    .measurements
                    .value(device, kind, self.now_ms)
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
            Slot::Detail(device, detail) => self.detail_value(device, detail),
            Slot::Relay(item) => self.relay_value(item)?,
        })
    }

    fn options(&self, index: usize, option: &mut dyn FnMut(&str)) {
        if matches!(self.locate(index), Some(Slot::Relay(Item::HomeSensor))) {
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

fn text(value: &str) -> Option<Text> {
    Text::try_from(value).ok()
}

fn counter_kind(state_class: StateClass) -> EntityKind {
    EntityKind::Sensor {
        unit: "",
        accuracy_decimals: 0,
        device_class: "",
        state_class,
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
fn sensor_label(id: DeviceId) -> String<LABEL_CAPACITY> {
    let number = serial_number(id);
    let mut label = capitals(id.model.model_id, LABEL_CAPACITY - 1 - number.len());
    // Cannot overflow: the model was cut to leave room for the rest.
    let _ = write!(label, " {number}");
    label
}

/// An entity or sub-device name; those of the relay fit, as they are fixed or labels.
fn entity_name(name: &str) -> String<NAME_CAPACITY> {
    String::try_from(name).unwrap_or_default()
}

struct Description {
    label: &'static str,
    category: Category,
    kind: EntityKind,
}

fn sensor(
    label: &'static str,
    unit: &'static str,
    accuracy_decimals: i32,
    device_class: &'static str,
    state_class: StateClass,
) -> Description {
    Description {
        label,
        category: Category::Primary,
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
        MeasurementKind::Temperature => sensor("Temperature", "°C", 1, "temperature", Measurement),
        MeasurementKind::Humidity => sensor("Humidity", "%", 0, "humidity", Measurement),
        MeasurementKind::WindAverage => sensor("Wind speed", "m/s", 1, "wind_speed", Measurement),
        MeasurementKind::WindGust => sensor("Wind gust", "m/s", 1, "wind_speed", Measurement),
        MeasurementKind::WindDirection => {
            sensor("Wind direction", "°", 0, "wind_direction", MeasurementAngle)
        }
        MeasurementKind::Light => sensor("Illuminance", "lx", 0, "illuminance", Measurement),
        MeasurementKind::UvIndex => sensor("UV index", "UV index", 1, "", Measurement),
        MeasurementKind::RainTotal => {
            sensor("Rain total", "mm", 1, "precipitation", TotalIncreasing)
        }
        MeasurementKind::BatteryVoltage => Description {
            category: Category::Diagnostic,
            ..sensor("Battery voltage", "V", 2, "voltage", Measurement)
        },
        MeasurementKind::SupercapVoltage => Description {
            category: Category::Diagnostic,
            ..sensor("Supercap voltage", "V", 2, "voltage", Measurement)
        },
        MeasurementKind::RainActive => Description {
            label: "Rain",
            category: Category::Primary,
            kind: EntityKind::BinarySensor {
                device_class: "moisture",
            },
        },
    }
}

fn fnv(bytes: impl Iterator<Item = u8>) -> u32 {
    bytes.fold(FNV_OFFSET, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(FNV_PRIME)
    })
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
fn key(device: &Device, name: &str) -> u32 {
    fnv(identity(device.id()).chain(name.bytes()))
}

/// The sub-device of a sensor, never 0, which is the relay.
fn sub_device_id(id: DeviceId) -> u32 {
    fnv(identity(id)).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::rf::test_support::*;
    use rf_sensor::SensorModelKey;
    use std::{collections::HashSet, vec};

    fn two_devices() -> Measurements {
        let mut measurements = Measurements::new(None);
        measurements
            .update(&sample(1), &ALL_KINDS, timeout_ms(1000), 0)
            .unwrap();
        measurements
            .update(&empty(0x2b3c4d), &TEMPERATURE_ONLY, timeout_ms(1000), 0)
            .unwrap();
        measurements
    }

    fn entities<'a>(measurements: &'a Measurements, names: &'a DeviceNames) -> RelayEntities<'a> {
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

    /// The index of a relay entity, which follows the entities of all devices.
    fn relay(entities: &RelayEntities, item: Item) -> usize {
        entities.count() - Item::ALL.len() + Item::ALL.iter().position(|i| *i == item).unwrap()
    }

    fn value(entities: &RelayEntities, index: usize) -> Value {
        entities.reading(index).unwrap()
    }

    fn label(entities: &RelayEntities, index: usize) -> std::string::String {
        entities.entity(index).unwrap().name.as_str().into()
    }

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
            let details: std::vec::Vec<_> = (first..first + 6).map(name).collect();
            assert_eq!(
                details,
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
    fn keys_are_unique_and_the_buttons_have_no_state() {
        let measurements = two_devices();
        let names = DeviceNames::default();
        let entities = entities(&measurements, &names);
        let keys: HashSet<u32> = (0..entities.count())
            .map(|index| entities.entity(index).unwrap().key)
            .collect();
        assert_eq!(keys.len(), 35);
        assert!(entities.reading(relay(&entities, Item::Restart)).is_none());
        assert!(
            entities
                .reading(relay(&entities, Item::CleanUpOldSensors))
                .is_none()
        );
    }

    #[test]
    fn the_wizard_names_the_settings_by_the_key_and_platform_of_their_entities() {
        let measurements = two_devices();
        let names = DeviceNames::default();
        let entities = entities(&measurements, &names);
        let relay_start = entities.count() - Item::ALL.len();
        let shown: std::vec::Vec<(u32, &str)> = crate::services::esphome::wizard::WIZARD
            .split(r#"{"key":"#)
            .skip(1)
            .map(|entry| {
                let (key, rest) = entry.split_once(r#","platform":""#).unwrap();
                (key.parse().unwrap(), rest.split_once('"').unwrap().0)
            })
            .collect();
        for (key, platform) in &shown {
            let index = (relay_start..entities.count())
                .find(|index| entities.entity(*index).unwrap().key == *key)
                .unwrap_or_else(|| panic!("{key} is no entity of the relay"));
            let expected = match entities.entity(index).unwrap().kind {
                EntityKind::Sensor { .. } => "sensor",
                EntityKind::BinarySensor { .. } => "binary_sensor",
                EntityKind::TextSensor { .. } => "text_sensor",
                EntityKind::Select => "select",
                EntityKind::Text { .. } => "text",
                EntityKind::Button { .. } => "button",
                ref other => panic!("{other:?}"),
            };
            assert_eq!(*platform, expected, "{key}");
        }
        for index in relay_start..entities.count() {
            // Not settings, so the wizard leaves them out.
            if index == relay(&entities, Item::Restart)
                || index == relay(&entities, Item::CleanUpOldSensors)
            {
                continue;
            }
            let entity = entities.entity(index).unwrap();
            assert!(
                shown.iter().any(|(key, _)| *key == entity.key),
                "{} is missing in the wizard",
                entity.name
            );
        }
    }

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
        let details = |first: usize| {
            (first..first + 4)
                .map(|index| value(&entities, index))
                .collect::<std::vec::Vec<_>>()
        };
        let expected = |serial, firmware| {
            [Some("Example"), Some("WEATHER"), Some(serial), firmware]
                .map(|value| Value::TextSensor(value.and_then(text)))
        };
        assert_eq!(details(13), expected("002b3c", Some("1.6.0")));
        assert_eq!(details(20), expected("000003", None));
    }

    #[test]
    fn the_relay_reports_its_diagnostics() {
        let mut measurements = two_devices();
        measurements.reject_packet();
        measurements.reject_packet();
        let names = DeviceNames::default();
        let entities = RelayEntities {
            now_ms: 3_725_999,
            wifi_dbm: Some(-61),
            address: Some(Ipv4Addr::new(192, 168, 100, 23)),
            ..entities(&measurements, &names)
        };
        let diagnostics = |item| value(&entities, relay(&entities, item));
        assert_eq!(diagnostics(Item::Uptime), Value::Sensor(Some(3725.0)));
        assert_eq!(diagnostics(Item::WifiSignal), Value::Sensor(Some(-61.0)));
        assert_eq!(
            diagnostics(Item::IpAddress),
            Value::TextSensor(text("192.168.100.23"))
        );
        assert_eq!(diagnostics(Item::PacketsReceived), Value::Sensor(Some(2.0)));
        assert_eq!(diagnostics(Item::PacketsRejected), Value::Sensor(Some(2.0)));
        assert_eq!(
            diagnostics(Item::LastRestart),
            Value::TextSensor(text("power on"))
        );
        let offline = RelayEntities {
            wifi_dbm: None,
            address: None,
            ..entities
        };
        assert_eq!(
            value(&offline, relay(&offline, Item::WifiSignal)),
            Value::Sensor(None)
        );
        assert_eq!(
            value(&offline, relay(&offline, Item::IpAddress)),
            Value::TextSensor(None)
        );
        for item in [
            Item::Uptime,
            Item::WifiSignal,
            Item::IpAddress,
            Item::PacketsReceived,
            Item::PacketsRejected,
        ] {
            let entity = offline.entity(relay(&offline, item)).unwrap();
            assert_eq!(entity.category, Category::Diagnostic);
        }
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
    fn the_buttons_restart_the_relay_and_clean_up_old_sensors() {
        let measurements = two_devices();
        let names = DeviceNames::default();
        let entities = entities(&measurements, &names);
        let press = |item: Item| entities.interpret(&Command::Button { key: item.key() });
        assert_eq!(press(Item::Restart), Ok(Change::Restart));
        assert_eq!(
            press(Item::CleanUpOldSensors),
            Ok(Change::CleanUpOldSensors)
        );
        assert_eq!(press(Item::Uptime), Err(Refusal::UnknownSetting));
    }

    #[test]
    fn the_settings_are_config_entities_with_their_current_values() {
        let measurements = two_devices();
        let names = DeviceNames::new("relay-1", "Weather relay").unwrap();
        let entities = entities(&measurements, &names);
        let index = |item| relay(&entities, item);
        for item in [Item::HomeSensor, Item::DeviceName, Item::Hostname] {
            let entity = entities.entity(index(item)).unwrap();
            assert_eq!(entity.category, Category::Config);
        }
        assert_eq!(
            entities.entity(index(Item::DeviceName)).unwrap().kind,
            EntityKind::Text {
                max_length: DEVICE_NAME_CAPACITY as u32
            }
        );
        assert_eq!(
            entities.entity(index(Item::Hostname)).unwrap().kind,
            EntityKind::Text {
                max_length: HOSTNAME_CAPACITY as u32
            }
        );
        assert_eq!(
            value(&entities, index(Item::DeviceName)),
            Value::Text(text("Weather relay"))
        );
        assert_eq!(
            value(&entities, index(Item::Hostname)),
            Value::Text(text("relay-1"))
        );
    }

    fn options(entities: &RelayEntities) -> std::vec::Vec<std::string::String> {
        let index = relay(entities, Item::HomeSensor);
        assert_eq!(entities.entity(index).unwrap().kind, EntityKind::Select);
        let mut options = std::vec::Vec::new();
        entities.options(index, &mut |option| options.push(option.into()));
        options
    }

    fn home_state(entities: &RelayEntities) -> Value {
        value(entities, relay(entities, Item::HomeSensor))
    }

    #[test]
    fn the_home_sensor_is_chosen_among_the_sensors_heard_and_none() {
        let mut measurements = two_devices();
        let names = DeviceNames::default();
        assert_eq!(
            options(&entities(&measurements, &names)),
            ["None", "WEATHER 000001", "WEATHER 2b3c4d"]
        );
        assert_eq!(
            home_state(&entities(&measurements, &names)),
            Value::Select(text("None"))
        );
        measurements.set_home_sensor(Some(id(0x2b3c4d)));
        assert_eq!(
            home_state(&entities(&measurements, &names)),
            Value::Select(text("WEATHER 2b3c4d"))
        );
    }

    #[test]
    fn an_adopted_home_sensor_is_not_shown_as_chosen() {
        let mut measurements = Measurements::adopting_home();
        measurements
            .update(&empty(1), &TEMPERATURE_ONLY, None, 0)
            .unwrap();
        assert_eq!(measurements.home_sensor(), Some(id(1)));
        let names = DeviceNames::default();
        assert_eq!(
            home_state(&entities(&measurements, &names)),
            Value::Select(text("None"))
        );
    }

    #[test]
    fn a_home_sensor_not_heard_yet_is_still_an_option() {
        let mut measurements = Measurements::new(Some(id(7)));
        measurements
            .update(&empty(1), &TEMPERATURE_ONLY, None, 0)
            .unwrap();
        let names = DeviceNames::default();
        let layout = entities(&measurements, &names).layout();
        assert_eq!(
            options(&entities(&measurements, &names)),
            ["None", "WEATHER 000001", "WEATHER 000007"]
        );
        assert_eq!(
            home_state(&entities(&measurements, &names)),
            Value::Select(text("WEATHER 000007"))
        );
        // Heard now: the same options.
        measurements
            .update(&empty(7), &TEMPERATURE_ONLY, None, 0)
            .unwrap();
        assert_eq!(
            options(&entities(&measurements, &names)),
            ["None", "WEATHER 000001", "WEATHER 000007"]
        );
        assert_eq!(entities(&measurements, &names).layout(), layout);
    }

    #[test]
    fn the_layout_follows_the_options() {
        let mut measurements = Measurements::new(None);
        let names = DeviceNames::default();
        let empty_layout = entities(&measurements, &names).layout();
        measurements
            .update(&empty(1), &TEMPERATURE_ONLY, None, 0)
            .unwrap();
        let one = entities(&measurements, &names).layout();
        assert_ne!(one, empty_layout);
        measurements
            .update(&empty(1), &TEMPERATURE_ONLY, None, 1)
            .unwrap();
        assert_eq!(entities(&measurements, &names).layout(), one);
    }

    #[test]
    fn the_options_never_outgrow_what_a_select_can_hold() {
        let mut measurements = Measurements::new(Some(id(1000)));
        for n in 0..16 {
            let _ = measurements.update(&empty(n), &TEMPERATURE_ONLY, None, 0);
        }
        let names = DeviceNames::default();
        assert_eq!(options(&entities(&measurements, &names)).len(), 17);
        // Not a sensor of the registry: a long identity is cut to fit.
        assert!(sensor_label(id(u32::MAX)).len() <= LABEL_CAPACITY);
    }

    #[test]
    fn interprets_a_choice_of_the_home_sensor() {
        let measurements = two_devices();
        let names = DeviceNames::default();
        let entities = entities(&measurements, &names);
        let select = |option: &str| Command::Select {
            key: Item::HomeSensor.key(),
            option: text(option).unwrap(),
        };
        assert_eq!(
            entities.interpret(&select("WEATHER 2b3c4d")),
            Ok(Change::HomeSensor(Some(id(0x2b3c4d))))
        );
        assert_eq!(
            entities.interpret(&select("None")),
            Ok(Change::HomeSensor(None))
        );
        assert_eq!(
            entities.interpret(&select("WEATHER 000099")),
            Err(Refusal::UnknownOption)
        );
        assert_eq!(
            entities.interpret(&Command::Select {
                key: Item::Hostname.key(),
                option: text("None").unwrap(),
            }),
            Err(Refusal::UnknownSetting)
        );
    }

    #[test]
    fn interprets_new_names_and_refuses_invalid_ones() {
        let measurements = two_devices();
        let names = DeviceNames::new("relay", "Weather relay").unwrap();
        let entities = entities(&measurements, &names);
        let set = |item: Item, value: &str| Command::Text {
            key: item.key(),
            text: text(value).unwrap(),
        };
        assert_eq!(
            entities.interpret(&set(Item::DeviceName, "Garden")),
            Ok(Change::Names(DeviceNames::new("relay", "Garden").unwrap()))
        );
        assert_eq!(
            entities.interpret(&set(Item::Hostname, "garden-relay")),
            Ok(Change::Names(
                DeviceNames::new("garden-relay", "Weather relay").unwrap()
            ))
        );
        assert_eq!(
            entities.interpret(&set(Item::Hostname, "not a hostname")),
            Err(Refusal::InvalidName(NameError::Hostname))
        );
        assert_eq!(
            entities.interpret(&set(Item::DeviceName, "")),
            Err(Refusal::InvalidName(NameError::DeviceName))
        );
        assert_eq!(
            entities.interpret(&set(Item::Uptime, "5")),
            Err(Refusal::UnknownSetting)
        );
        assert_eq!(
            entities.interpret(&Command::Text {
                key: 0x1234_5678,
                text: text("x").unwrap()
            }),
            Err(Refusal::UnknownSetting)
        );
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
