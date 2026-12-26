# rf-ecowitt

`no_std` decoder and radio profiles for Ecowitt (Fine Offset) weather sensors,
independent of radio hardware. Built on [rf-sensor](../rf-sensor/README.md).

Supported: **WS90**. WS80 and WS85 are candidates; their packet format and radio
profile have not been verified.

## Usage

Decode a payload directly:

```rust
use rf_ecowitt::ws90;

fn print(payload: &[u8]) {
    match ws90::decode(payload) {
        Ok(data) => println!("{:06x}: {:?}", data.id, data.temperature_tenths_c),
        Err(error) => println!("{error:?}"),
    }
}
```

Or register it, see [rf-sensor](../rf-sensor/README.md):

```rust
rf_sensor::sensor_registry! {
    profiles: [&rf_ecowitt::profiles::RF_PROFILES],
    models: [Ws90 => rf_ecowitt::Ws90],
}
```

## Radio profiles

FSK, 17.2 kbit/s, 35 kHz deviation, 117.3 kHz bandwidth, 48-bit preamble, sync
word `2D D4`, fixed 64 bytes, no hardware CRC.

| Profile ID | Frequency | Confirmed on hardware |
| --- | --- | --- |
| `ecowitt-ws90-v1-868350` | 868.350 MHz | yes |
| `ecowitt-ws90-v1-433925` | 433.925 MHz | no |
| `ecowitt-ws90-v1-915000` | 915.000 MHz | no |
| `ecowitt-ws90-v1-920900` | 920.900 MHz | no |

The frequencies were recovered from WS90 firmware v1.6.2. Its selector 4 uses
other modem settings and is not implemented. The receiving board and antenna must
suit the band, and local radio regulations apply.

## WS90 packet

`decode` accepts the 32-byte core, the 39-byte record or the 64-byte radio
envelope. Multi-byte values are big-endian.

| Byte | Content | Missing value |
| --- | --- | --- |
| 0 | Family `0x90` | |
| 1-3 | Device ID | |
| 4-5 | Illuminance, 10 lx | `FFFF` |
| 6 | Battery, 20 mV | |
| 7 | Flags; high bits of temperature (0-1), wind average (4), direction (5), gust (6) | |
| 8 | Temperature, 0.1 °C, offset -40 °C | `3FF` |
| 9 | Relative humidity, % | `FF` |
| 10 | Wind average, 0.1 m/s | `1FF` |
| 11 | Wind direction, degrees | `1FF` |
| 12 | Wind gust, 0.1 m/s | `1FF` |
| 13 | UV index, 0.1 | `FF` |
| 14-15 | Pressure, raw: scale unconfirmed | `3FFF` |
| 16 | Bit 4: rain detected | |
| 19-20 | Rain counter, 0.1 mm | |
| 21 | Bits 0-5: supercapacitor, 0.1 V | |
| 29 | Firmware version | |
| 30 | CRC-8 of bytes 0-29 (polynomial `0x31`, initial 0) | |
| 31 | Sum of bytes 0-30 | |
| 32-36 | Extension, not interpreted | |
| 37 | CRC-8 of bytes 0-36 | |
| 38 | Sum of bytes 0-37 | |
| 39-63 | Zero padding | |

A record or envelope is accepted only if both integrity layers pass. The result's
`integrity` field tells whether only the core was checked.

The core layout agrees with
[rtl_433](https://github.com/merbanan/rtl_433/blob/master/src/devices/fineoffset_ws90.c);
the record layout comes from firmware analysis and captured packets.

## Published measurements

- Wind direction is normalized to [0, 360); out-of-range values are omitted.
- Rain total is the sensor's counter, not a rate or a daily sum.
- "Rain active" is the sensor's own detection bit.
- Pressure and unknown bytes stay on `ws90::SensorData` and are not published.
- The firmware byte is read as major.minor.patch (confirmed only for 160 = 1.6.0).
- The device ID can change when a sensor is re-paired.
- The WS90 sends about every 8.8 s; its values count as stale after 60 s.

## Test

```sh
cargo test -p rf-ecowitt --target <host-triple>
```

License: [MIT](../../LICENSE)
