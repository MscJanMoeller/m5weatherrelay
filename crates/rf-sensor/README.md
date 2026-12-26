# rf-sensor

`no_std`, allocation-free and dependency-free building blocks for fixed-length
FSK sensors:

- `FskSettings`: chip-neutral radio settings.
- `Decoder`: implemented once per sensor model.
- `Registry` and `sensor_registry!`: dispatch a received packet to the decoders.
- `model`: vendor-neutral measurements for publishing.

It contains no radio driver and no sensor. See [rf-receiver](../rf-receiver/README.md)
for a radio and [rf-ecowitt](../rf-ecowitt/README.md) for decoders.

## Usage

```rust
use rf_sensor::model::{Attribute, DeviceId, Measurement, MeasurementKind, Sample};
use rf_sensor::{
    DecodeError, Decoder, FskSettings, RfProfileDefinition, SensorModelKey, sensor_registry,
};

pub struct Reading {
    id: u8,
    celsius: i8,
}

pub struct Thermometer;

impl Decoder for Thermometer {
    type SensorData = Reading;
    const VENDOR: &'static str = "Example";
    const MODEL_ID: &'static str = "thermo";
    const PROFILES: &'static [&'static str] = &["example-868"];
    const CAPABILITIES: &'static [MeasurementKind] = &[MeasurementKind::Temperature];
    const STALE_AFTER: Option<core::time::Duration> = None;

    fn decode(payload: &[u8]) -> Result<Reading, DecodeError> {
        match *payload {
            // A real decoder also checks the packet's CRC or checksum.
            [0x54, id, celsius] => Ok(Reading {
                id,
                celsius: celsius as i8,
            }),
            _ => Err(DecodeError::Unsupported),
        }
    }
}

impl Sample for Reading {
    fn device(&self) -> DeviceId {
        DeviceId {
            model: SensorModelKey {
                vendor: "Example",
                model_id: "thermo",
            },
            device: self.id.into(),
        }
    }

    fn for_each_measurement(&self, f: &mut impl FnMut(Measurement)) {
        if let Ok(value) = Measurement::numeric(MeasurementKind::Temperature, self.celsius.into()) {
            f(value);
        }
    }

    fn for_each_attribute<'a>(&'a self, _f: &mut impl FnMut(Attribute<'a>)) {}
}

static PROFILES: [RfProfileDefinition; 1] = [RfProfileDefinition {
    id: "example-868",
    fsk: FskSettings {
        frequency_hz: 868_350_000,
        bit_rate: 17_200,
        frequency_deviation_hz: 35_000,
        rx_bandwidth_hz: 117_300,
        preamble_bits: 48,
        sync_word: &[0x2d, 0xd4],
        packet_length: 3,
        crc: None,
        whitening: None,
    },
}];

// Generates `enum SensorData { Thermo(Reading) }` and `registry()`.
sensor_registry! {
    profiles: [&PROFILES],
    models: [Thermo => Thermometer],
}

fn main() {
    let profile = registry().unwrap().select_profile("example-868").unwrap();
    // Configure the radio with `profile.fsk()`, then decode each received payload.
    let decoded = profile
        .decode(&[0x54, 7, 21], |invalid| println!("{invalid:?}"))
        .unwrap();
    let SensorData::Thermo(reading) = decoded.data;
    assert_eq!(reading.celsius, 21);
}
```

## Rules

**Profiles and models**

- A profile is a named set of RF settings with a globally unique ID.
- A model is identified by `(vendor, model ID)`, which is distinct from the ID an
  individual sensor transmits.
- A model lists its compatible profiles. A matching frequency is not enough:
  modulation, sync word and framing must match too.
- `Registry::new` checks the static declarations once and rejects duplicates and
  unknown references. It needs no capacities and keeps no state.

**Decoding**

- A decoder gets the bytes after the sync word. It returns `Unsupported` for
  unrelated packets, and data only after the integrity checks passed.
- `RfProfile::decode` distinguishes an unexpected length, unsupported, invalid
  and ambiguous packets. Two successful decoders are an error, never an arbitrary
  pick.
- `on_invalid` reports every recognized but invalid candidate, even if another
  decoder succeeds.

**Measurements**

- A `Sample` is a complete snapshot. An omitted measurement is unavailable, so
  protocols with partial updates must assemble the state first.
- `MeasurementKind` fixes the unit and whether the value is numeric or binary.
  Constructors reject mismatches and non-finite values.
- Capabilities are declared per model, so they are known before any packet.
- Expiring old values is up to the application (`STALE_AFTER` is the hint).

## Test

```sh
cargo test -p rf-sensor --target <host-triple>
```

License: [MIT](../../LICENSE)
