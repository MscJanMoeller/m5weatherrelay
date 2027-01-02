# M5WeatherRelay

Rust firmware that turns an
[M5Stack Unit C6L](https://docs.m5stack.com/en/unit/Unit_C6L) into a local bridge
between an Ecowitt WS90 weather sensor and Home Assistant. No cloud, no MQTT
broker, no custom integration.

```text
WS90 ── 868 MHz FSK ──> Unit C6L ── ESPHome Native API over Wi-Fi ──> Home Assistant
                        (OLED, one button)
```

**Status:** runs stably on a Unit C6L (868 MHz) with a WS90. The other frequency
bands are untested. See [open items](doc/design.md#open-items).

## Setup

You need a Unit C6L, a WS90, a 2.4 GHz Wi-Fi (open or WPA2-Personal, not WPA3)
and Home Assistant with Bluetooth (or another
[Improv](https://www.improv-wifi.com/) BLE client).

### 1. Tools

Install [rustup](https://rustup.rs) and `espflash`:

```sh
cargo install espflash --locked
```

The Rust version and target in [rust-toolchain.toml](rust-toolchain.toml) are
installed on the first build.

### 2. eFuse key (once per device, irreversible)

Settings are encrypted with a key that only the chip's HMAC peripheral can use.
The firmware never burns eFuses:
[provision the key with `espefuse`](crates/esp32-efuse-keys/README.md#provision-a-key-with-espefuse).

Without it the display shows `CFG ERROR`, Wi-Fi credentials are lost on reboot
and Home Assistant cannot be set up.

### 3. Build and flash

```sh
cargo run --release --locked
```

This flashes over USB and opens the serial monitor on `COM3`; change the port in
[.cargo/config.toml](.cargo/config.toml). Do not use it on a flash-encrypted or
secure-boot device.

### 4. Connect to Wi-Fi

1. Open the **Improv via BLE** integration in Home Assistant. The relay is named
   `M5WeatherRelay`.
2. Hold the button for 3 seconds (`SETUP OK`), then send SSID and password within
   60 seconds.
3. `CONNECT` shows while connecting; then the Wi-Fi symbol turns on.

To change the network later, do the same. If the new credentials fail, the relay
keeps the old ones.

### 5. Add to Home Assistant

The **ESPHome** integration discovers the relay (or add
`m5weatherrelay.local`, port 6053). **Hold the button for 3 seconds, then add the
device within 60 seconds.** Home Assistant generates the encryption key and the
relay stores it.
## Use

### Button

| Press | Action |
| --- | --- |
| Short | Next screen |
| 0.8 s | Back to home |
| 3 s | Allow Wi-Fi setup and Home Assistant key setup for 60 s |
| 10 s, release, then 3 s within 10 s | Erase all settings and reboot |

While you hold the button, the display tells what holding on leads to. The reset
erases Wi-Fi, API key, names, home sensor and remembered sensors, never the eFuse
key.

### Display

Home shows temperature and humidity of the *home sensor*. A short press goes
through the other screens: all sensors, one value per row, then the network
address and host name.

```text
HOME 01     WIND        RAIN/SUN    POWER       SIGNAL      NETWORK
21.4C       01 A3.2m/s  01 R12.3mm  01 B1.32V   01 -87dBm   192.168.
            01 G6.1m/s  01 rOFF     01 S4.85V               178.59
H63%        01 D270deg  01 L12klx                           m5weatherr
                        01 U5.2                             elay
```

- `01` is the sensor's alias; the home sensor is always `01`. A `CLIMATE` screen
  shows temperature and humidity of the other sensors.
- The character after the alias is blank for current values, `!` when nothing was
  received for 60 s (values show `--`) and `?` when unknown, such as for a
  remembered sensor just after a restart.
- `A` average wind, `G` gust, `D` direction, `R` rain counter, `r` rain detected,
  `L` light, `U` UV index, `B` battery, `S` supercapacitor.
- `SIGNAL` helps to place the relay: closer to 0 dBm is stronger.
- Top right: Wi-Fi state. Top line messages: `SETUP OK`, `CONNECT`, `FIND ME`,
  `CFG ERROR` and reset progress.
- The display dims after 1 minute and turns off after 10 minutes without a button
  press or a new message. A short press on a dark display only wakes it.

### Home Assistant

Each sensor received appears as a device of its own, such as **WS90 00a1b2**,
connected through the relay. It provides temperature, humidity, wind speed, wind
gust, wind direction, illuminance, UV index, rain total, rain, battery voltage
and supercap voltage, as entities such as `sensor.ws90_00a1b2_temperature`.
Outdated values become *unavailable*. The relay remembers its sensors, so they
stay after a restart.

Its diagnostics include last seen, signal strength, manufacturer, model, serial
number (the ID it transmits) and firmware version; the latter is unknown until
the sensor is heard. The device information of Home Assistant shows the relay's
manufacturer and model for a sensor too, which the ESPHome API cannot change.

The relay itself provides:

| Entity | Purpose |
| --- | --- |
| Home sensor | Sensor shown on the display's home screen, or *None* |
| Device name, Hostname | Changing them reconnects Home Assistant |
| Uptime, Wi-Fi signal, IP address | Diagnostics |
| Packets received, Packets rejected | Reception diagnostics |
| Last restart | Why the relay restarted, see [crash reports](#crash-reports) |
| Clean up old sensors | Removes the sensors not heard since the last restart, except the home sensor |
| Restart | Button that restarts the relay |

- Until you choose a *Home sensor*, the display uses the first sensor heard after
  each start and the entity shows *None*. Choose a sensor to keep it.
- A sensor's ID can change when it is re-paired; it then appears as a new device.
  To remove the old one, restart the relay, wait a few minutes for your sensors to
  be heard, then press *Clean up old sensors*. A sensor that is still received,
  such as a neighbour's, cannot be removed.
- For daily rain, add a *Utility Meter* helper on **Rain total**.
- To see the relay's log, enable *Subscribe to logs from the device* in the
  ESPHome integration options and set the logger
  `homeassistant.components.esphome` to `info`.

## Releases

Tag what you leave running, so that it can be rebuilt. Set `version` in
[Cargo.toml](Cargo.toml), commit, then tag with that version:

```sh
git tag -a v0.1.0 -m v0.1.0
cargo run --release --locked
```

The version shows in Home Assistant's device information and in
[crash reports](#crash-reports). Any Windows PC rebuilds a tag to the identical ELF
file: the toolchain, the crates and the radio driver are pinned, and neither paths,
build times nor line endings of the PC change it. Another operating system gives a
different file.

## Crash reports

**Last restart** shows `power on`, `brownout`, `watchdog` (the firmware hung),
`software restart`, `reset over USB` or where the firmware crashed, such as
`panic src/services/rf/service.rs:123`. A trailing `(#2)` marks the second crash
since power-on.

The message and backtrace of the last crash appear as `Last crash` lines in the
relay's log in Home Assistant (see above). **Unplugging the relay erases them.**

The file and line are usually enough. For the function names of the backtrace,
copy the `Last crash` lines into `crash.txt`, check out the tag of the version they
name, rebuild it and decode (Python 3.10 or newer):

```sh
cargo install addr2line --features bin
git checkout v0.1.0
cargo build --release --locked
python scripts/decode_crash.py crash.txt
```

Build with the `--features` of the flashed firmware. The script refuses an ELF file
that differs from the crashed one.

## Build options

Add with `--features <name>`.

| Feature | Effect |
| --- | --- |
| `ws90-433`, `ws90-915`, `ws90-920` | Receive on another [band](crates/rf-ecowitt/README.md#radio-profiles) instead of 868 MHz; use at most one. Untested, needs matching hardware and must be legal where you are. |
| `verbose-rf-logs` | Log every packet |
| `efuse-diagnostics` | Log the eFuse key blocks at startup |
| `efuse-hmac-test` | Also run the HMAC self-test; needs [`EFUSE_HMAC_TEST_HASHES`](crates/esp32-efuse-keys/README.md#provision-a-test-device) |

## Troubleshooting

Read the serial log without flashing or resetting:

```sh
espflash monitor --port COM3 --non-interactive --no-reset
```

| Symptom | Cause and action |
| --- | --- |
| `CFG ERROR` | eFuse key missing or stored data unreadable; see the `Settings:` log lines. If the key is fine, erase all settings. |
| `!` and `--`, or `WAITING FOR SENSOR` | No packet for 60 s, or none since the start. Check the sensor's power, distance and band. After 5 minutes of silence the relay restarts its radio. |
| Dark display | It turns off when idle. Press the button. |
| `?` on home | The home sensor was not received. Choose it in Home Assistant. |
| `SET HOME` | The home sensor is set to *None*. |
| Home Assistant cannot find the relay | mDNS needs the same network; otherwise add it by IP address. |
| Home Assistant is disconnected during setup | The 60 s window is closed. Hold 3 s and retry. |
| Not visible over BLE | A connected relay advertises only after a 3 s hold. See the `BLE:` log lines. |
| Uptime starts from zero unexpectedly | The relay restarted. See **Last restart** and [crash reports](#crash-reports). |

## Security

Intended for a trusted home network.

- **Wi-Fi setup over BLE is unencrypted.** Someone nearby can capture the
  password.
- While the relay advertises over BLE, anyone in range can, without the button,
  identify it, read its name and let it scan for Wi-Fi networks.
- The API is encrypted once the key is set. Sending the first key is protected
  against passive sniffing only, not against an active attacker.
- Settings are encrypted on flash, but without secure boot other firmware can use
  the eFuse key. There is no rollback protection.
- The serial log lists nearby network names after a scan; redact before sharing.
- The ESP radio libraries include precompiled code without source. Check the
  licenses (`cargo deny check licenses`) before distributing firmware.

## Development

Architecture and decisions: [doc/design.md](doc/design.md).

```sh
cargo test --workspace --target x86_64-pc-windows-msvc
cargo test -p improv-wifi-embedded --features ble --target x86_64-pc-windows-msvc
cargo clippy --release
cargo fmt --all --check
```

On another host, replace the target triple.

| Crate | Purpose |
| --- | --- |
| [rf-sensor](crates/rf-sensor/README.md) | Sensor decoder interface, registry, measurement model |
| [rf-ecowitt](crates/rf-ecowitt/README.md) | WS90 decoder and radio profiles |
| [rf-receiver](crates/rf-receiver/README.md) | SX1262 FSK receiver |
| [esphome-api-embedded](crates/esphome-api-embedded/README.md) | ESPHome Native API server |
| [improv-wifi-embedded](crates/improv-wifi-embedded/README.md) | Improv Wi-Fi provisioning over BLE |
| [sequential-storage-secure](crates/sequential-storage-secure/README.md) | Encrypted settings on flash |
| [esp32-efuse-keys](crates/esp32-efuse-keys/README.md) | Keys derived from eFuse HMAC |

## License

[MIT](LICENSE)
