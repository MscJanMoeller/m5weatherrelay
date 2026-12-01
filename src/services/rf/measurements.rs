//! The latest measurements of every sensor seen so far.
//!
//! The RF service writes complete, validated snapshots and publishes copies; the HMI and the
//! Home Assistant API only read. The store knows nothing about screens:
//! it keeps each device's most recent snapshot, a stable short alias, and when
//! the device was last heard, so readers can tell stale values from fresh ones.

use heapless::Vec;
use rf_sensor::model::{DeviceId, Measurement, MeasurementKind, Sample};

const DEVICE_CAPACITY: usize = 16;
const KIND_COUNT: usize = 11;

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
    values: [Option<Measurement>; KIND_COUNT],
    last_seen_ms: u64,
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
}

#[derive(Clone)]
pub struct Measurements {
    home_sensor: Option<DeviceId>,
    stale_after_ms: Option<u64>,
    devices: Vec<Device, DEVICE_CAPACITY>,
    next_alias: u16,
    generation: u32,
}

impl Measurements {
    /// The home sensor always keeps a free slot, so other sensors cannot crowd
    /// it out.
    pub fn new(home_sensor: Option<DeviceId>, stale_after_ms: Option<u64>) -> Self {
        Self {
            home_sensor,
            stale_after_ms,
            devices: Vec::new(),
            next_alias: 2,
            generation: 0,
        }
    }

    pub fn home_sensor(&self) -> Option<DeviceId> {
        self.home_sensor
    }

    /// Changes with every accepted update, so a reader can tell whether it has seen the latest.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// The devices in discovery order.
    pub fn devices(&self) -> &[Device] {
        &self.devices
    }

    pub fn device(&self, id: DeviceId) -> Option<&Device> {
        self.devices.iter().find(|device| device.id == id)
    }

    pub fn freshness(&self, device: &Device, now_ms: u64) -> Freshness {
        match self.stale_after_ms {
            Some(timeout) if now_ms.saturating_sub(device.last_seen_ms) >= timeout => {
                Freshness::Stale
            }
            Some(_) => Freshness::Fresh,
            None => Freshness::Unknown,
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

    /// Replace a device's entire snapshot only after validating it.
    pub fn update(
        &mut self,
        sample: &impl Sample,
        capabilities: &'static [MeasurementKind],
        now_ms: u64,
    ) -> Result<UpdateOutcome, UpdateError> {
        let id = sample.device();
        let position = self.devices.iter().position(|device| device.id == id);
        if let Some(position) = position {
            if self.devices[position].capabilities != capabilities {
                return Err(UpdateError::CapabilitiesChanged);
            }
        } else {
            let reserve_home = self.home_sensor.is_some()
                && self.home_sensor != Some(id)
                && !self
                    .devices
                    .iter()
                    .any(|device| Some(device.id) == self.home_sensor);
            if self.devices.is_full() || (reserve_home && self.devices.len() == DEVICE_CAPACITY - 1)
            {
                return Err(UpdateError::CapacityExceeded);
            }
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

        if let Some(position) = position {
            let device = &mut self.devices[position];
            device.values = values;
            device.last_seen_ms = now_ms;
            self.generation = self.generation.wrapping_add(1);
            Ok(UpdateOutcome::Existing)
        } else {
            let alias = if self.home_sensor == Some(id) {
                *b"01"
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
                    values,
                    last_seen_ms: now_ms,
                })
                .map_err(|_| UpdateError::CapacityExceeded)?;
            self.generation = self.generation.wrapping_add(1);
            Ok(UpdateOutcome::Discovered(alias))
        }
    }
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

        fn for_each_attribute<'a>(&'a self, _: &mut impl FnMut(Attribute<'a>)) {}
    }

    pub fn number(kind: MeasurementKind, value: f32) -> Measurement {
        Measurement::numeric(kind, value).unwrap()
    }

    pub fn empty(device: u32) -> TestSample {
        TestSample {
            id: id(device),
            values: vec![],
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
        let mut measurements = Measurements::new(Some(id(1)), Some(1000));
        let mut sensor = sample(1);
        measurements.update(&sensor, &ALL_KINDS, 100).unwrap();
        assert_eq!(temperature(&measurements, 1, 100), Some(21.4));
        sensor
            .values
            .retain(|value| value.kind() != MeasurementKind::Temperature);
        measurements.update(&sensor, &ALL_KINDS, 200).unwrap();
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
        let mut measurements = Measurements::new(None, None);
        assert_eq!(measurements.generation(), 0);
        measurements.update(&sample(1), &ALL_KINDS, 0).unwrap();
        assert_eq!(measurements.generation(), 1);
        measurements.update(&sample(1), &ALL_KINDS, 1).unwrap();
        assert_eq!(measurements.generation(), 2);
        assert!(
            measurements
                .update(&sample(1), &TEMPERATURE_ONLY, 2)
                .is_err()
        );
        assert_eq!(measurements.generation(), 2);
    }

    #[test]
    fn freshness_is_unknown_without_a_timeout() {
        let mut measurements = Measurements::new(None, None);
        measurements.update(&sample(1), &ALL_KINDS, 0).unwrap();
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
        let mut measurements = Measurements::new(Some(id(1)), None);
        let mut sensor = sample(1);
        measurements.update(&sensor, &ALL_KINDS, 0).unwrap();
        sensor
            .values
            .push(number(MeasurementKind::Temperature, 0.0));
        assert_eq!(
            measurements.update(&sensor, &ALL_KINDS, 1),
            Err(UpdateError::DuplicateMeasurement(
                MeasurementKind::Temperature
            ))
        );
        assert_eq!(temperature(&measurements, 1, 1), Some(21.4));
        let other = super::test_support::TestSample {
            id: id(2),
            values: vec![number(MeasurementKind::Humidity, 30.0)],
        };
        assert_eq!(
            measurements.update(&other, &TEMPERATURE_ONLY, 1),
            Err(UpdateError::UnsupportedMeasurement(
                MeasurementKind::Humidity
            ))
        );
        assert_eq!(
            measurements.update(&sample(1), &TEMPERATURE_ONLY, 1),
            Err(UpdateError::CapabilitiesChanged)
        );
    }

    #[test]
    fn capacity_is_explicit_and_aliases_do_not_change() {
        let mut measurements = Measurements::new(None, None);
        for n in 0..DEVICE_CAPACITY {
            assert_eq!(
                measurements.update(&empty(n as u32), &TEMPERATURE_ONLY, 0),
                Ok(UpdateOutcome::Discovered(alias(n as u16 + 2)))
            );
        }
        assert_eq!(
            measurements.update(&empty(100), &TEMPERATURE_ONLY, 0),
            Err(UpdateError::CapacityExceeded)
        );
        assert_eq!(measurements.devices()[0].alias(), *b"02");
        assert_eq!(
            measurements.update(&sample(0), &ALL_KINDS, 1),
            Err(UpdateError::CapabilitiesChanged)
        );
    }

    #[test]
    fn reserves_capacity_for_the_configured_home_sensor() {
        let mut measurements = Measurements::new(Some(id(100)), None);
        for n in 0..DEVICE_CAPACITY - 1 {
            measurements
                .update(&empty(n as u32), &TEMPERATURE_ONLY, 0)
                .unwrap();
        }
        assert_eq!(
            measurements.update(&empty(99), &TEMPERATURE_ONLY, 0),
            Err(UpdateError::CapacityExceeded)
        );
        assert_eq!(
            measurements.update(&empty(100), &TEMPERATURE_ONLY, 0),
            Ok(UpdateOutcome::Discovered(*b"01"))
        );
    }
}
