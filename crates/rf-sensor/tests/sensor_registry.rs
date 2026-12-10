use rf_sensor::model::{
    Attribute, AttributeKind, AttributeValue, DeviceId, Measurement, MeasurementKind, Sample,
};
use rf_sensor::{
    DecodeError, Decoder, FskSettings, RfProfileDefinition, SensorModelKey, sensor_registry,
};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Reading {
    id: u32,
    tenths_c: i16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Beacon {
    id: u32,
    version: [u8; 3],
}

fn device(model_id: &'static str, device_id: u32) -> DeviceId {
    DeviceId {
        model: SensorModelKey {
            vendor: "Example",
            model_id,
        },
        device: device_id,
    }
}

impl Sample for Reading {
    fn device(&self) -> DeviceId {
        device("thermo", self.id)
    }

    fn for_each_measurement(&self, f: &mut impl FnMut(Measurement)) {
        f(Measurement::numeric(
            MeasurementKind::Temperature,
            f32::from(self.tenths_c) / 10.0,
        )
        .unwrap());
    }

    fn for_each_attribute<'a>(&'a self, _f: &mut impl FnMut(Attribute<'a>)) {}
}

impl Sample for Beacon {
    fn device(&self) -> DeviceId {
        device("beacon", self.id)
    }

    fn for_each_measurement(&self, _f: &mut impl FnMut(Measurement)) {}

    fn for_each_attribute<'a>(&'a self, f: &mut impl FnMut(Attribute<'a>)) {
        f(Attribute {
            kind: AttributeKind::FirmwareVersion,
            value: AttributeValue::Bytes(&self.version),
        });
    }
}

struct ThermoModel;

impl Decoder for ThermoModel {
    type SensorData = Reading;
    const VENDOR: &'static str = "Example";
    const MODEL_ID: &'static str = "thermo";
    const PROFILES: &'static [&'static str] = &["example"];
    const CAPABILITIES: &'static [MeasurementKind] = &[MeasurementKind::Temperature];
    const STALE_AFTER: Option<core::time::Duration> = None;

    fn decode(payload: &[u8]) -> Result<Reading, DecodeError> {
        match payload {
            [1, id, tenths] => Ok(Reading {
                id: u32::from(*id),
                tenths_c: i16::from(*tenths),
            }),
            _ => Err(DecodeError::Unsupported),
        }
    }
}

struct BeaconModel;

impl Decoder for BeaconModel {
    type SensorData = Beacon;
    const VENDOR: &'static str = "Example";
    const MODEL_ID: &'static str = "beacon";
    const PROFILES: &'static [&'static str] = &["example"];
    const CAPABILITIES: &'static [MeasurementKind] = &[];
    const STALE_AFTER: Option<core::time::Duration> = None;

    fn decode(payload: &[u8]) -> Result<Beacon, DecodeError> {
        match payload {
            [2, id, major, minor, patch] => Ok(Beacon {
                id: u32::from(*id),
                version: [*major, *minor, *patch],
            }),
            _ => Err(DecodeError::Unsupported),
        }
    }
}

static PROFILES: [RfProfileDefinition; 1] = [RfProfileDefinition {
    id: "example",
    fsk: FskSettings {
        frequency_hz: 868_350_000,
        bit_rate: 17_200,
        frequency_deviation_hz: 35_000,
        rx_bandwidth_hz: 117_300,
        preamble_bits: 48,
        sync_word: &[0x2d, 0xd4],
        packet_length: 5,
        crc: None,
        whitening: None,
    },
}];

sensor_registry! {
    #[derive(Debug, Clone, PartialEq, Eq)]
    profiles: [&PROFILES],
    models: [Thermo => ThermoModel, Beacon => BeaconModel],
}

#[test]
fn registered_models_keep_typed_data_and_sample_behavior() {
    let [thermo, beacon] = MODELS else {
        panic!("expected one entry per listed model");
    };
    assert_eq!([thermo.model_id, beacon.model_id], ["thermo", "beacon"]);
    assert_eq!(thermo.capabilities, [MeasurementKind::Temperature]);

    let reading = (thermo.decode)(&[1, 7, 215]).unwrap();
    assert_eq!(
        reading,
        SensorData::Thermo(Reading {
            id: 7,
            tenths_c: 215
        })
    );
    assert_eq!(reading.device(), device("thermo", 7));
    let mut measurements = Vec::new();
    reading.for_each_measurement(&mut |m| measurements.push(m));
    assert_eq!(
        measurements,
        [Measurement::numeric(MeasurementKind::Temperature, 21.5).unwrap()]
    );

    let announcement = (beacon.decode)(&[2, 9, 1, 6, 0]).unwrap();
    assert_eq!(
        announcement,
        SensorData::Beacon(Beacon {
            id: 9,
            version: [1, 6, 0],
        })
    );
    assert_eq!(announcement.device(), device("beacon", 9));
    let mut attributes = Vec::new();
    announcement.for_each_attribute(&mut |a| attributes.push(a));
    assert_eq!(
        attributes,
        [Attribute {
            kind: AttributeKind::FirmwareVersion,
            value: AttributeValue::Bytes(&[1, 6, 0]),
        }]
    );

    let profile = registry().unwrap().select_profile("example").unwrap();
    assert_eq!(profile.models().count(), 2);
}
