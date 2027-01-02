//! The latest measurements of every sensor seen so far.
//!
//! The RF service writes complete, validated snapshots and publishes copies; the HMI and the
//! Home Assistant API only read. The store knows nothing about screens:
//! it keeps each device's most recent snapshot, a stable short alias, and when
//! the device was last heard, so readers can tell stale values from fresh ones.

use core::time::Duration;

use heapless::{String, Vec};
use rf_sensor::model::{
    AttributeKind, AttributeValue, DeviceId, Measurement, MeasurementKind, Sample,
};

pub const DEVICE_CAPACITY: usize = 16;
const KIND_COUNT: usize = 11;
/// The longest firmware version kept; a longer one is dropped.
const FIRMWARE_CAPACITY: usize = 16;
/// The label of the home sensor.
const HOME_ALIAS: [u8; 2] = *b"01";

const fn index(kind: MeasurementKind) -> usize {
    match kind {
        MeasurementKind::Temperature => 0,
        MeasurementKind::Humidity => 1,
        MeasurementKind::WindAverage => 2,
        MeasurementKind::WindGust => 3,
        MeasurementKind::WindDirection => 4,
        MeasurementKind::Light => 5,
        MeasurementKind::UvIndex => 6,
        MeasurementKind::RainTotal => 7,
        MeasurementKind::BatteryVoltage => 8,
        MeasurementKind::SupercapVoltage => 9,
        MeasurementKind::RainActive => 10,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateError {
    CapacityExceeded,
    UnsupportedMeasurement(MeasurementKind),
    DuplicateMeasurement(MeasurementKind),
    CapabilitiesChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateOutcome {
    Existing,
    Discovered([u8; 2]),
}

/// How recent a device's last snapshot is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    Fresh,
    Stale,
    /// No staleness timeout is configured.
    Unknown,
}

#[derive(Clone)]
pub struct Device {
    id: DeviceId,
    alias: [u8; 2],
    capabilities: &'static [MeasurementKind],
    stale_after_ms: Option<u64>,
    values: [Option<Measurement>; KIND_COUNT],
    /// `None` for a sensor only remembered from before the start.
    last_seen_ms: Option<u64>,
    signal_dbm: Option<i16>,
    firmware: Option<String<FIRMWARE_CAPACITY>>,
}

impl Device {
    pub fn id(&self) -> DeviceId {
        self.id
    }

    /// Two-character label, stable for the lifetime of the store; `01` is the
    /// home sensor.
    pub fn alias(&self) -> [u8; 2] {
        self.alias
    }

    pub fn capabilities(&self) -> &'static [MeasurementKind] {
        self.capabilities
    }

    /// When the device was last heard, in milliseconds since boot (`Instant::as_millis`), or
    /// `None` if it was not heard since. The clock service turns that into a Unix time.
    pub fn last_seen_ms(&self) -> Option<u64> {
        self.last_seen_ms
    }

    /// The firmware version of the last packet; it does not go stale. `None` if the sensor
    /// sent none, or was not heard since the start.
    pub fn firmware_version(&self) -> Option<&str> {
        self.firmware.as_deref()
    }
}

/// How many of the radio's packets became measurements and how many did not.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reception {
    /// Packets from a sensor, which updated its measurements.
    pub accepted: u32,
    /// Packets that no sensor could use: unrecognized, invalid, or refused by the store, and
    /// reads the radio failed.
    pub rejected: u32,
}

#[derive(Clone)]
pub struct Measurements {
    home_sensor: Option<DeviceId>,
    /// No home sensor was ever chosen, so the first sensor heard becomes it.
    adopts_home: bool,
    devices: Vec<Device, DEVICE_CAPACITY>,
    next_alias: u16,
    generation: u32,
    reception: Reception,
}

impl Measurements {
    /// The home sensor always keeps a free slot, so other sensors cannot crowd
    /// it out.
    pub fn new(home_sensor: Option<DeviceId>) -> Self {
        Self {
            home_sensor,
            adopts_home: false,
            devices: Vec::new(),
            next_alias: 2,
            generation: 0,
            reception: Reception::default(),
        }
    }

    /// Without any choice, the first sensor heard becomes the home sensor.
    pub fn adopting_home() -> Self {
        Self {
            adopts_home: true,
            ..Self::new(None)
        }
    }

    pub fn home_sensor(&self) -> Option<DeviceId> {
        self.home_sensor
    }

    /// The home sensor as the user chose it; `None` while one was only adopted.
    pub fn chosen_home_sensor(&self) -> Option<DeviceId> {
        self.home_sensor.filter(|_| !self.adopts_home)
    }

    /// Whether the next sensor heard becomes the home sensor.
    pub fn home_pending(&self) -> bool {
        self.adopts_home && self.home_sensor.is_none()
    }

    /// Makes `home_sensor` the one the front panel shows first, which keeps the alias `01`. If
    /// both the new and the old home sensor are known, they swap aliases.
    pub fn set_home_sensor(&mut self, home_sensor: Option<DeviceId>) {
        self.adopts_home = false;
        if self.home_sensor == home_sensor {
            return;
        }
        self.home_sensor = home_sensor;
        let new = home_sensor.and_then(|id| self.devices.iter().position(|d| d.id == id));
        if let Some(new) = new {
            self.take_home_alias(new);
        }
        self.generation = self.generation.wrapping_add(1);
    }

    /// Gives the device at `position` the alias `01`; its holder, if any, gets the one given up.
    fn take_home_alias(&mut self, position: usize) {
        let previous = self.devices[position].alias;
        if let Some(holder) = self.devices.iter_mut().find(|d| d.alias == HOME_ALIAS) {
            holder.alias = previous;
        }
        self.devices[position].alias = HOME_ALIAS;
    }

    /// Changes with every accepted update, so a reader can tell whether it has seen the latest.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    pub fn reception(&self) -> Reception {
        self.reception
    }

    /// Counts a packet, or a failed read, that no sensor could use. It does not change the
    /// `generation`, as no measurement changed.
    pub fn reject_packet(&mut self) {
        self.reception.rejected = self.reception.rejected.wrapping_add(1);
    }

    /// The devices in discovery order.
    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    pub fn device(&self, id: DeviceId) -> Option<&Device> {
        self.devices.iter().find(|device| device.id == id)
    }

    /// A device not heard since the start is of unknown freshness, and stale once its timeout
    /// has passed since then.
    pub fn freshness(&self, device: &Device, now_ms: u64) -> Freshness {
        match device.stale_after_ms {
            Some(timeout) if now_ms.saturating_sub(device.last_seen_ms.unwrap_or(0)) >= timeout => {
                Freshness::Stale
            }
            Some(_) if device.last_seen_ms.is_some() => Freshness::Fresh,
            _ => Freshness::Unknown,
        }
    }

    /// The device's latest value of `kind`, unless the device went stale.
    pub fn value(
        &self,
        device: &Device,
        kind: MeasurementKind,
        now_ms: u64,
    ) -> Option<Measurement> {
        if self.freshness(device, now_ms) == Freshness::Stale {
            None
        } else {
            device.values[index(kind)]
        }
    }

    /// The signal strength of the device's last packet in dBm, unless the device went stale.
    pub fn signal_dbm(&self, device: &Device, now_ms: u64) -> Option<i16> {
        if self.freshness(device, now_ms) == Freshness::Stale {
            None
        } else {
            device.signal_dbm
        }
    }

    /// Records the signal strength of the packet that was just accepted from `id`.
    pub fn set_signal_dbm(&mut self, id: DeviceId, dbm: i16) {
        if let Some(device) = self.devices.iter_mut().find(|device| device.id == id) {
            device.signal_dbm = Some(dbm);
        }
    }

    /// Replace a device's entire snapshot only after validating it. `stale_after` is the
    /// model's staleness timeout (`SensorModelDefinition::stale_after`).
    pub fn update(
        &mut self,
        sample: &impl Sample,
        capabilities: &'static [MeasurementKind],
        stale_after: Option<Duration>,
        now_ms: u64,
    ) -> Result<UpdateOutcome, UpdateError> {
        let outcome = self.try_update(sample, capabilities, stale_after, now_ms);
        match outcome {
            Ok(_) => self.reception.accepted = self.reception.accepted.wrapping_add(1),
            Err(_) => self.reject_packet(),
        }
        outcome
    }

    fn try_update(
        &mut self,
        sample: &impl Sample,
        capabilities: &'static [MeasurementKind],
        stale_after: Option<Duration>,
        now_ms: u64,
    ) -> Result<UpdateOutcome, UpdateError> {
        let id = sample.device();
        let position = self.devices.iter().position(|device| device.id == id);
        match position {
            Some(position) if self.devices[position].capabilities != capabilities => {
                return Err(UpdateError::CapabilitiesChanged);
            }
            None if !self.has_room_for(id) => return Err(UpdateError::CapacityExceeded),
            _ => {}
        }

        let mut values = [None; KIND_COUNT];
        let mut error = None;
        sample.for_each_measurement(&mut |measurement| {
            let kind = measurement.kind();
            if !capabilities.contains(&kind) {
                error = Some(UpdateError::UnsupportedMeasurement(kind));
            } else if values[index(kind)].is_some() {
                error = Some(UpdateError::DuplicateMeasurement(kind));
            } else {
                values[index(kind)] = Some(measurement);
            }
        });
        if let Some(error) = error {
            return Err(error);
        }
        let mut firmware = None;
        sample.for_each_attribute(&mut |attribute| {
            if let (AttributeKind::FirmwareVersion, AttributeValue::Text(version)) =
                (attribute.kind, attribute.value)
            {
                firmware = String::try_from(version).ok();
            }
        });

        if self.home_pending() {
            self.home_sensor = Some(id);
            if let Some(position) = position {
                self.take_home_alias(position);
            }
        }
        let (position, outcome) = match position {
            Some(position) => (position, UpdateOutcome::Existing),
            None => {
                let position = self.add(id, capabilities)?;
                let alias = self.devices[position].alias;
                (position, UpdateOutcome::Discovered(alias))
            }
        };
        let device = &mut self.devices[position];
        device.values = values;
        device.firmware = firmware;
        device.last_seen_ms = Some(now_ms);
        device.stale_after_ms = millis(stale_after);
        self.generation = self.generation.wrapping_add(1);
        Ok(outcome)
    }

    /// Adds a sensor heard before the start, which has no values until it is heard again.
    pub fn remember(
        &mut self,
        id: DeviceId,
        capabilities: &'static [MeasurementKind],
        stale_after: Option<Duration>,
    ) {
        if self.device(id).is_none()
            && self.has_room_for(id)
            && let Ok(position) = self.add(id, capabilities)
        {
            self.devices[position].stale_after_ms = millis(stale_after);
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// Removes the devices not heard since the start, except the home sensor. Returns whether
    /// there were any.
    pub fn remove_unheard(&mut self) -> bool {
        let count = self.devices.len();
        let home = self.home_sensor;
        self.devices
            .retain(|device| device.last_seen_ms.is_some() || Some(device.id) == home);
        let removed = self.devices.len() != count;
        if removed {
            self.generation = self.generation.wrapping_add(1);
        }
        removed
    }

    /// Whether a new device `id` fits; a slot is kept for the home sensor.
    fn has_room_for(&self, id: DeviceId) -> bool {
        let reserve_home = self.home_sensor.is_some()
            && self.home_sensor != Some(id)
            && !self
                .devices
                .iter()
                .any(|device| Some(device.id) == self.home_sensor);
        !(self.devices.is_full() || (reserve_home && self.devices.len() == DEVICE_CAPACITY - 1))
    }

    /// Appends a device that was not heard yet and returns its position.
    fn add(
        &mut self,
        id: DeviceId,
        capabilities: &'static [MeasurementKind],
    ) -> Result<usize, UpdateError> {
        let alias = if self.home_sensor == Some(id) {
            // The label of the home sensor goes to the new device; its holder, if any, gets
            // another one.
            if let Some(holder) = self.devices.iter_mut().find(|d| d.alias == HOME_ALIAS) {
                holder.alias = alias(self.next_alias);
                self.next_alias += 1;
            }
            HOME_ALIAS
        } else {
            let alias = alias(self.next_alias);
            self.next_alias += 1;
            alias
        };
        self.devices
            .push(Device {
                id,
                alias,
                capabilities,
                stale_after_ms: None,
                values: [None; KIND_COUNT],
                last_seen_ms: None,
                signal_dbm: None,
                firmware: None,
            })
            .map_err(|_| UpdateError::CapacityExceeded)?;
        Ok(self.devices.len() - 1)
    }
}

fn millis(duration: Option<Duration>) -> Option<u64> {
    duration.map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
}

fn alias(number: u16) -> [u8; 2] {
    const DIGITS: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    [
        DIGITS[usize::from(number / 36)],
        DIGITS[usize::from(number % 36)],
    ]
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use rf_sensor::{SensorModelKey, model::Attribute};
    use std::vec;

    pub static ALL_KINDS: [MeasurementKind; KIND_COUNT] = [
        MeasurementKind::Temperature,
        MeasurementKind::Humidity,
        MeasurementKind::WindAverage,
        MeasurementKind::WindGust,
        MeasurementKind::WindDirection,
        MeasurementKind::Light,
        MeasurementKind::UvIndex,
        MeasurementKind::RainTotal,
        MeasurementKind::BatteryVoltage,
        MeasurementKind::SupercapVoltage,
        MeasurementKind::RainActive,
    ];
    pub static TEMPERATURE_ONLY: [MeasurementKind; 1] = [MeasurementKind::Temperature];

    pub fn timeout_ms(milliseconds: u64) -> Option<Duration> {
        Some(Duration::from_millis(milliseconds))
    }

    pub fn id(device: u32) -> DeviceId {
        DeviceId {
            model: SensorModelKey {
                vendor: "Example",
                model_id: "weather",
            },
            device,
        }
    }

    pub struct TestSample {
        pub id: DeviceId,
        pub values: std::vec::Vec<Measurement>,
        pub firmware: Option<&'static str>,
    }

    impl Sample for TestSample {
        fn device(&self) -> DeviceId {
            self.id
        }

        fn for_each_measurement(&self, f: &mut impl FnMut(Measurement)) {
            for value in &self.values {
                f(*value);
            }
        }

        fn for_each_attribute<'a>(&'a self, f: &mut impl FnMut(Attribute<'a>)) {
            if let Some(version) = self.firmware {
                f(Attribute {
                    kind: AttributeKind::FirmwareVersion,
                    value: AttributeValue::Text(version),
                });
            }
        }
    }

    pub fn number(kind: MeasurementKind, value: f32) -> Measurement {
        Measurement::numeric(kind, value).unwrap()
    }

    pub fn empty(device: u32) -> TestSample {
        TestSample {
            id: id(device),
            values: vec![],
            firmware: None,
        }
    }

    pub fn sample(device: u32) -> TestSample {
        TestSample {
            id: id(device),
            values: vec![
                number(MeasurementKind::Temperature, 21.4),
                number(MeasurementKind::Humidity, 63.0),
                number(MeasurementKind::WindAverage, 3.2),
                number(MeasurementKind::WindGust, 6.1),
                number(MeasurementKind::WindDirection, 270.0),
                number(MeasurementKind::RainTotal, 12.3),
                Measurement::binary(MeasurementKind::RainActive, true).unwrap(),
                number(MeasurementKind::Light, 12000.0),
                number(MeasurementKind::UvIndex, 5.2),
                number(MeasurementKind::BatteryVoltage, 1.32),
                number(MeasurementKind::SupercapVoltage, 4.85),
            ],
            firmware: Some("1.6.0"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use std::vec;

    fn temperature(measurements: &Measurements, device: u32, now_ms: u64) -> Option<f32> {
        let device = measurements.device(id(device)).unwrap();
        match measurements
            .value(device, MeasurementKind::Temperature, now_ms)?
            .value()
        {
            rf_sensor::model::MeasurementValue::Numeric(value) => Some(value),
            rf_sensor::model::MeasurementValue::Binary(_) => None,
        }
    }

    #[test]
    fn complete_snapshots_clear_missing_values_and_expire_on_time() {
        let mut measurements = Measurements::new(Some(id(1)));
        let timeout = Some(Duration::from_millis(1000));
        let mut sensor = sample(1);
        measurements
            .update(&sensor, &ALL_KINDS, timeout, 100)
            .unwrap();
        assert_eq!(temperature(&measurements, 1, 100), Some(21.4));
        sensor
            .values
            .retain(|value| value.kind() != MeasurementKind::Temperature);
        measurements
            .update(&sensor, &ALL_KINDS, timeout, 200)
            .unwrap();
        let device = measurements.device(id(1)).unwrap();
        assert_eq!(temperature(&measurements, 1, 1199), None);
        assert!(
            measurements
                .value(device, MeasurementKind::Humidity, 1199)
                .is_some()
        );
        assert_eq!(measurements.freshness(device, 1199), Freshness::Fresh);
        assert_eq!(measurements.freshness(device, 1200), Freshness::Stale);
        assert!(
            measurements
                .value(device, MeasurementKind::Humidity, 1200)
                .is_none()
        );
    }

    #[test]
    fn generation_advances_only_with_accepted_updates() {
        let mut measurements = Measurements::new(None);
        assert_eq!(measurements.generation(), 0);
        measurements
            .update(&sample(1), &ALL_KINDS, None, 0)
            .unwrap();
        assert_eq!(measurements.generation(), 1);
        measurements
            .update(&sample(1), &ALL_KINDS, None, 1)
            .unwrap();
        assert_eq!(measurements.generation(), 2);
        assert!(
            measurements
                .update(&sample(1), &TEMPERATURE_ONLY, None, 2)
                .is_err()
        );
        assert_eq!(measurements.generation(), 2);
    }

    #[test]
    fn freshness_is_unknown_without_a_timeout() {
        let mut measurements = Measurements::new(None);
        measurements
            .update(&sample(1), &ALL_KINDS, None, 0)
            .unwrap();
        let device = measurements.device(id(1)).unwrap();
        assert_eq!(measurements.freshness(device, u64::MAX), Freshness::Unknown);
        assert!(
            measurements
                .value(device, MeasurementKind::Humidity, u64::MAX)
                .is_some()
        );
    }

    #[test]
    fn invalid_snapshots_do_not_replace_last_valid_values() {
        let mut measurements = Measurements::new(Some(id(1)));
        let mut sensor = sample(1);
        measurements.update(&sensor, &ALL_KINDS, None, 0).unwrap();
        sensor
            .values
            .push(number(MeasurementKind::Temperature, 0.0));
        assert_eq!(
            measurements.update(&sensor, &ALL_KINDS, None, 1),
            Err(UpdateError::DuplicateMeasurement(
                MeasurementKind::Temperature
            ))
        );
        assert_eq!(temperature(&measurements, 1, 1), Some(21.4));
        let other = super::test_support::TestSample {
            id: id(2),
            values: vec![number(MeasurementKind::Humidity, 30.0)],
            firmware: None,
        };
        assert_eq!(
            measurements.update(&other, &TEMPERATURE_ONLY, None, 1),
            Err(UpdateError::UnsupportedMeasurement(
                MeasurementKind::Humidity
            ))
        );
        assert_eq!(
            measurements.update(&sample(1), &TEMPERATURE_ONLY, None, 1),
            Err(UpdateError::CapabilitiesChanged)
        );
    }

    #[test]
    fn capacity_is_explicit_and_aliases_do_not_change() {
        let mut measurements = Measurements::new(None);
        for n in 0..DEVICE_CAPACITY {
            assert_eq!(
                measurements.update(&empty(n as u32), &TEMPERATURE_ONLY, None, 0),
                Ok(UpdateOutcome::Discovered(alias(n as u16 + 2)))
            );
        }
        assert_eq!(
            measurements.update(&empty(100), &TEMPERATURE_ONLY, None, 0),
            Err(UpdateError::CapacityExceeded)
        );
        assert_eq!(measurements.devices()[0].alias(), *b"02");
        assert_eq!(
            measurements.update(&sample(0), &ALL_KINDS, None, 1),
            Err(UpdateError::CapabilitiesChanged)
        );
    }

    #[test]
    fn reserves_capacity_for_the_configured_home_sensor() {
        let mut measurements = Measurements::new(Some(id(100)));
        for n in 0..DEVICE_CAPACITY - 1 {
            measurements
                .update(&empty(n as u32), &TEMPERATURE_ONLY, None, 0)
                .unwrap();
        }
        assert_eq!(
            measurements.update(&empty(99), &TEMPERATURE_ONLY, None, 0),
            Err(UpdateError::CapacityExceeded)
        );
        assert_eq!(
            measurements.update(&empty(100), &TEMPERATURE_ONLY, None, 0),
            Ok(UpdateOutcome::Discovered(*b"01"))
        );
    }

    #[test]
    fn each_device_keeps_the_timeout_of_its_model() {
        let mut measurements = Measurements::new(None);
        measurements
            .update(&sample(1), &ALL_KINDS, Some(Duration::from_millis(1000)), 0)
            .unwrap();
        measurements
            .update(&sample(2), &ALL_KINDS, Some(Duration::from_millis(50)), 0)
            .unwrap();
        let first = measurements.device(id(1)).unwrap();
        let second = measurements.device(id(2)).unwrap();
        assert_eq!(measurements.freshness(first, 100), Freshness::Fresh);
        assert_eq!(measurements.freshness(second, 100), Freshness::Stale);
    }

    #[test]
    fn reception_counts_accepted_and_rejected_packets_without_touching_the_generation() {
        let mut measurements = Measurements::new(None);
        measurements
            .update(&sample(1), &ALL_KINDS, None, 0)
            .unwrap();
        assert!(
            measurements
                .update(&sample(1), &TEMPERATURE_ONLY, None, 1)
                .is_err()
        );
        measurements.reject_packet();
        assert_eq!(
            measurements.reception(),
            Reception {
                accepted: 1,
                rejected: 2
            }
        );
        assert_eq!(measurements.generation(), 1);
    }

    fn aliases(measurements: &Measurements) -> std::vec::Vec<(u32, [u8; 2])> {
        measurements
            .devices()
            .iter()
            .map(|device| (device.id().device, device.alias()))
            .collect()
    }

    #[test]
    fn remembered_sensors_have_no_values_until_heard_and_then_become_home() {
        let mut measurements = Measurements::adopting_home();
        let timeout = timeout_ms(1000);
        for n in 1..=2 {
            measurements.remember(id(n), &ALL_KINDS, timeout);
        }
        assert_eq!(aliases(&measurements), [(1, *b"02"), (2, *b"03")]);
        assert_eq!(measurements.home_sensor(), None);
        let device = measurements.device(id(2)).unwrap();
        assert_eq!(device.last_seen_ms(), None);
        assert_eq!(measurements.freshness(device, 999), Freshness::Unknown);
        assert_eq!(measurements.freshness(device, 1000), Freshness::Stale);
        assert_eq!(
            measurements.update(&sample(2), &ALL_KINDS, timeout, 1500),
            Ok(UpdateOutcome::Existing)
        );
        assert_eq!(temperature(&measurements, 2, 1500), Some(21.4));
        assert_eq!(measurements.home_sensor(), Some(id(2)));
        assert_eq!(aliases(&measurements), [(1, *b"02"), (2, *b"01")]);
    }

    #[test]
    fn cleaning_up_removes_the_sensors_not_heard_but_keeps_the_home_sensor() {
        let mut measurements = Measurements::new(Some(id(1)));
        for n in 1..=3 {
            measurements.remember(id(n), &TEMPERATURE_ONLY, None);
        }
        measurements
            .update(&empty(3), &TEMPERATURE_ONLY, None, 0)
            .unwrap();
        let generation = measurements.generation();
        assert!(measurements.remove_unheard());
        assert_eq!(aliases(&measurements), [(1, *b"01"), (3, *b"03")]);
        assert_ne!(measurements.generation(), generation);
        assert!(!measurements.remove_unheard());
    }

    #[test]
    fn a_new_home_sensor_that_is_known_takes_the_home_alias() {
        let mut measurements = Measurements::new(Some(id(1)));
        for n in 1..=3 {
            measurements
                .update(&empty(n), &TEMPERATURE_ONLY, None, 0)
                .unwrap();
        }
        assert_eq!(
            aliases(&measurements),
            [(1, *b"01"), (2, *b"02"), (3, *b"03")]
        );
        let generation = measurements.generation();
        measurements.set_home_sensor(Some(id(3)));
        assert_eq!(measurements.home_sensor(), Some(id(3)));
        assert_eq!(
            aliases(&measurements),
            [(1, *b"03"), (2, *b"02"), (3, *b"01")]
        );
        assert_ne!(measurements.generation(), generation);
        let generation = measurements.generation();
        measurements.set_home_sensor(Some(id(3)));
        assert_eq!(measurements.generation(), generation);
    }

    #[test]
    fn a_new_home_sensor_that_is_not_known_yet_takes_the_home_alias_when_it_arrives() {
        let mut measurements = Measurements::new(Some(id(1)));
        measurements
            .update(&empty(1), &TEMPERATURE_ONLY, None, 0)
            .unwrap();
        measurements.set_home_sensor(Some(id(5)));
        assert_eq!(aliases(&measurements), [(1, *b"01")]);
        measurements
            .update(&empty(5), &TEMPERATURE_ONLY, None, 0)
            .unwrap();
        assert_eq!(aliases(&measurements), [(1, *b"02"), (5, *b"01")]);
    }

    #[test]
    fn the_first_sensor_heard_becomes_the_home_sensor_unless_one_was_chosen() {
        let mut measurements = Measurements::adopting_home();
        assert!(measurements.home_pending());
        for n in [7, 8] {
            measurements
                .update(&empty(n), &TEMPERATURE_ONLY, None, 0)
                .unwrap();
        }
        assert_eq!(measurements.home_sensor(), Some(id(7)));
        assert_eq!(aliases(&measurements), [(7, *b"01"), (8, *b"02")]);

        // Choosing none before anything was heard is a choice too.
        let mut measurements = Measurements::adopting_home();
        measurements.set_home_sensor(None);
        measurements
            .update(&empty(7), &TEMPERATURE_ONLY, None, 0)
            .unwrap();
        assert_eq!(measurements.home_sensor(), None);
    }

    #[test]
    fn the_signal_strength_goes_missing_when_stale() {
        let mut measurements = Measurements::new(None);
        measurements
            .update(&empty(1), &TEMPERATURE_ONLY, timeout_ms(100), 0)
            .unwrap();
        measurements.set_signal_dbm(id(1), -51);
        let device = measurements.device(id(1)).unwrap();
        assert_eq!(measurements.signal_dbm(device, 99), Some(-51));
        assert_eq!(measurements.signal_dbm(device, 100), None);
    }

    #[test]
    fn without_a_home_sensor_no_slot_is_reserved() {
        let mut measurements = Measurements::new(Some(id(100)));
        measurements.set_home_sensor(None);
        for n in 0..DEVICE_CAPACITY as u32 {
            measurements
                .update(&empty(n), &TEMPERATURE_ONLY, None, 0)
                .unwrap();
        }
        assert_eq!(measurements.devices().len(), DEVICE_CAPACITY);
    }
}
