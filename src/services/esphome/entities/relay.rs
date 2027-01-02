//! The relay's own entities: its settings, its diagnostics and its buttons.

use core::fmt::Write as _;

use esphome_api_embedded::{Category, Command, Kind as EntityKind, StateClass, Value};
use heapless::{String, Vec};
use rf_sensor::model::DeviceId;

use super::{
    Change, Description, INFORMATION, Refusal, RelayEntities, fnv, numeric,
    sensors::{LABEL_CAPACITY, sensor_label},
    text,
};
use crate::services::{
    rf::{DEVICE_CAPACITY, Device},
    settings::{DEVICE_NAME_CAPACITY, DeviceNames, HOSTNAME_CAPACITY, NameError},
};

/// None and every sensor; a home sensor not heard yet has its place kept among them.
const MAX_OPTIONS: usize = DEVICE_CAPACITY + 1;
/// Not a sensor: the choice of no home sensor.
const NO_SENSOR: &str = "None";

/// An entity of the relay itself.
pub(super) struct Own {
    pub(super) description: Description,
    role: Role,
}

/// What an entity of the relay is for, which decides its value and the command it follows.
enum Role {
    HomeSensor,
    /// A name the client may change.
    Name {
        shown: fn(&DeviceNames) -> &str,
        renamed: fn(&DeviceNames, &str) -> Result<DeviceNames, NameError>,
    },
    /// Only reports.
    Reading(fn(&RelayEntities) -> Value),
    Button(Change),
}

impl Own {
    pub(super) fn has_options(&self) -> bool {
        matches!(self.role, Role::HomeSensor)
    }
}

const fn config(name: &'static str, kind: EntityKind, role: Role) -> Own {
    Own {
        description: Description {
            name,
            category: Category::Config,
            kind,
        },
        role,
    }
}

const fn diagnostic(
    name: &'static str,
    kind: EntityKind,
    reading: fn(&RelayEntities) -> Value,
) -> Own {
    Own {
        description: Description {
            name,
            category: Category::Diagnostic,
            kind,
        },
        role: Role::Reading(reading),
    }
}

/// The entities of the relay, in the order they follow those of the devices. The wizard names
/// them by key, so a renamed one needs its new key there.
pub(super) static OWN: [Own; 11] = [
    config("Home sensor", EntityKind::Select, Role::HomeSensor),
    config(
        "Device name",
        EntityKind::Text {
            max_length: DEVICE_NAME_CAPACITY as u32,
        },
        Role::Name {
            shown: DeviceNames::device_name,
            renamed: |names, name| DeviceNames::new(names.hostname(), name),
        },
    ),
    config(
        "Hostname",
        EntityKind::Text {
            max_length: HOSTNAME_CAPACITY as u32,
        },
        Role::Name {
            shown: DeviceNames::hostname,
            renamed: |names, name| DeviceNames::new(name, names.device_name()),
        },
    ),
    diagnostic(
        "Uptime",
        // Not "uptime": a numeric one is taken for the time of boot.
        numeric("s", 0, "duration", StateClass::None),
        |relay| Value::Sensor(Some((relay.now_ms / 1000) as f32)),
    ),
    diagnostic(
        "Wi-Fi signal",
        numeric("dBm", 0, "signal_strength", StateClass::Measurement),
        |relay| Value::Sensor(relay.wifi_dbm.map(|dbm| dbm as f32)),
    ),
    diagnostic("IP address", INFORMATION, |relay| {
        Value::TextSensor(relay.address.and_then(|address| {
            let mut buffer = String::<15>::new();
            write!(buffer, "{address}").ok()?;
            text(&buffer)
        }))
    }),
    diagnostic(
        "Packets received",
        numeric("", 0, "", StateClass::TotalIncreasing),
        |relay| Value::Sensor(Some(relay.measurements.reception().accepted as f32)),
    ),
    diagnostic(
        "Packets rejected",
        numeric("", 0, "", StateClass::TotalIncreasing),
        |relay| Value::Sensor(Some(relay.measurements.reception().rejected as f32)),
    ),
    diagnostic("Last restart", INFORMATION, |relay| {
        Value::TextSensor(text(relay.last_restart))
    }),
    config(
        "Clean up old sensors",
        EntityKind::Button { device_class: "" },
        Role::Button(Change::CleanUpOldSensors),
    ),
    config(
        "Restart",
        EntityKind::Button {
            device_class: "restart",
        },
        Role::Button(Change::Restart),
    ),
];

pub(super) fn key(name: &str) -> u32 {
    fnv(b"relay\0".iter().copied().chain(name.bytes()))
}

/// An option of the home sensor select: a sensor, or none.
pub(super) struct Choice {
    pub(super) label: String<LABEL_CAPACITY>,
    sensor: Option<DeviceId>,
}

impl RelayEntities<'_> {
    /// None, every sensor heard so far, and the home sensor if it was not heard yet. A sensor
    /// that cannot fit is left out; the home sensor is the last of them.
    pub(super) fn choices(&self) -> Vec<Choice, MAX_OPTIONS> {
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

    /// `None` for the buttons, which have no state.
    pub(super) fn own_value(&self, own: &Own) -> Option<Value> {
        Some(match own.role {
            Role::HomeSensor => {
                let home = self.measurements.chosen_home_sensor();
                let label = self
                    .choices()
                    .into_iter()
                    .find(|choice| choice.sensor == home)
                    .map(|choice| choice.label);
                Value::Select(label.and_then(|label| text(&label)))
            }
            Role::Name { shown, .. } => Value::Text(text(shown(self.names))),
            Role::Reading(reading) => reading(self),
            Role::Button(_) => return None,
        })
    }

    /// Decides what a command from a client changes, if it is valid.
    pub fn interpret(&self, command: &Command) -> Result<Change, Refusal> {
        let (Command::Select { key: wanted, .. }
        | Command::Text { key: wanted, .. }
        | Command::Button { key: wanted }) = command
        else {
            return Err(Refusal::UnknownSetting);
        };
        let own = OWN.iter().find(|own| key(own.description.name) == *wanted);
        match (own.map(|own| &own.role), command) {
            (Some(Role::HomeSensor), Command::Select { option, .. }) => self
                .choices()
                .iter()
                .find(|choice| choice.label.as_str() == option.as_str())
                .map(|choice| Change::HomeSensor(choice.sensor))
                .ok_or(Refusal::UnknownOption),
            (Some(Role::Name { renamed, .. }), Command::Text { text: name, .. }) => {
                renamed(self.names, name)
                    .map(Change::Names)
                    .map_err(Refusal::InvalidName)
            }
            (Some(Role::Button(change)), Command::Button { .. }) => Ok(change.clone()),
            _ => Err(Refusal::UnknownSetting),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::test_support::*, *};
    use crate::services::rf::{Measurements, test_support::*};
    use core::net::Ipv4Addr;
    use esphome_api_embedded::Entities;

    /// The index of a relay entity.
    fn relay(entities: &RelayEntities, name: &str) -> usize {
        (entities.count() - OWN.len()..entities.count())
            .find(|index| label(entities, *index) == name)
            .unwrap()
    }

    #[test]
    fn the_wizard_names_the_settings_by_the_key_and_platform_of_their_entities() {
        let measurements = two_devices();
        let names = DeviceNames::default();
        let entities = entities(&measurements, &names);
        let relay_start = entities.count() - OWN.len();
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
            let entity = entities.entity(index).unwrap();
            // Buttons are not settings, so the wizard leaves them out.
            if matches!(entity.kind, EntityKind::Button { .. }) {
                continue;
            }
            assert!(
                shown.iter().any(|(key, _)| *key == entity.key),
                "{} is missing in the wizard",
                entity.name
            );
        }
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
        let diagnostics = |name| value(&entities, relay(&entities, name));
        assert_eq!(diagnostics("Uptime"), Value::Sensor(Some(3725.0)));
        assert_eq!(diagnostics("Wi-Fi signal"), Value::Sensor(Some(-61.0)));
        assert_eq!(
            diagnostics("IP address"),
            Value::TextSensor(text("192.168.100.23"))
        );
        assert_eq!(diagnostics("Packets received"), Value::Sensor(Some(2.0)));
        assert_eq!(diagnostics("Packets rejected"), Value::Sensor(Some(2.0)));
        assert_eq!(
            diagnostics("Last restart"),
            Value::TextSensor(text("power on"))
        );
        let offline = RelayEntities {
            wifi_dbm: None,
            address: None,
            ..entities
        };
        assert_eq!(
            value(&offline, relay(&offline, "Wi-Fi signal")),
            Value::Sensor(None)
        );
        assert_eq!(
            value(&offline, relay(&offline, "IP address")),
            Value::TextSensor(None)
        );
        for name in [
            "Uptime",
            "Wi-Fi signal",
            "IP address",
            "Packets received",
            "Packets rejected",
        ] {
            let entity = offline.entity(relay(&offline, name)).unwrap();
            assert_eq!(entity.category, Category::Diagnostic);
        }
    }

    #[test]
    fn the_buttons_restart_the_relay_and_clean_up_old_sensors() {
        let measurements = two_devices();
        let names = DeviceNames::default();
        let entities = entities(&measurements, &names);
        let press = |name| entities.interpret(&Command::Button { key: key(name) });
        assert_eq!(press("Restart"), Ok(Change::Restart));
        assert_eq!(press("Clean up old sensors"), Ok(Change::CleanUpOldSensors));
        assert_eq!(press("Uptime"), Err(Refusal::UnknownSetting));
        for name in ["Restart", "Clean up old sensors"] {
            assert!(entities.reading(relay(&entities, name)).is_none());
        }
    }

    #[test]
    fn the_settings_are_config_entities_with_their_current_values() {
        let measurements = two_devices();
        let names = DeviceNames::new("relay-1", "Weather relay").unwrap();
        let entities = entities(&measurements, &names);
        let index = |name| relay(&entities, name);
        for name in ["Home sensor", "Device name", "Hostname"] {
            let entity = entities.entity(index(name)).unwrap();
            assert_eq!(entity.category, Category::Config);
        }
        assert_eq!(
            entities.entity(index("Device name")).unwrap().kind,
            EntityKind::Text {
                max_length: DEVICE_NAME_CAPACITY as u32
            }
        );
        assert_eq!(
            entities.entity(index("Hostname")).unwrap().kind,
            EntityKind::Text {
                max_length: HOSTNAME_CAPACITY as u32
            }
        );
        assert_eq!(
            value(&entities, index("Device name")),
            Value::Text(text("Weather relay"))
        );
        assert_eq!(
            value(&entities, index("Hostname")),
            Value::Text(text("relay-1"))
        );
    }

    fn options(entities: &RelayEntities) -> std::vec::Vec<std::string::String> {
        let index = relay(entities, "Home sensor");
        assert_eq!(entities.entity(index).unwrap().kind, EntityKind::Select);
        let mut options = std::vec::Vec::new();
        entities.options(index, &mut |option| options.push(option.into()));
        options
    }

    fn home_state(entities: &RelayEntities) -> Value {
        value(entities, relay(entities, "Home sensor"))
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
            key: key("Home sensor"),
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
                key: key("Hostname"),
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
        let set = |name: &str, value: &str| Command::Text {
            key: key(name),
            text: text(value).unwrap(),
        };
        assert_eq!(
            entities.interpret(&set("Device name", "Garden")),
            Ok(Change::Names(DeviceNames::new("relay", "Garden").unwrap()))
        );
        assert_eq!(
            entities.interpret(&set("Hostname", "garden-relay")),
            Ok(Change::Names(
                DeviceNames::new("garden-relay", "Weather relay").unwrap()
            ))
        );
        assert_eq!(
            entities.interpret(&set("Hostname", "not a hostname")),
            Err(Refusal::InvalidName(NameError::Hostname))
        );
        assert_eq!(
            entities.interpret(&set("Device name", "")),
            Err(Refusal::InvalidName(NameError::DeviceName))
        );
        assert_eq!(
            entities.interpret(&set("Uptime", "5")),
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
}
