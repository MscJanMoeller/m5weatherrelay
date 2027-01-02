# Design

Architecture and decisions of the firmware. Setup and use are in the
[README](../README.md), library internals in the crate READMEs, and module details
in the doc comments of the code.

## Goals

- Local only: Home Assistant's built-in ESPHome integration, no broker, no custom
  integration, no ESPHome Device Builder.
- Rust and `no_std` with Embassy and `esp-hal`; no ESP-IDF; little dynamic
  allocation.
- Radio, decoding and Home Assistant integration are independent and testable on
  a host.

## Data flow

```text
SX1262 ─> rf-receiver ─> RF profile ─> decoder ─> Measurements ─┬─> HMI (OLED)
                         (rf-sensor)   (rf-ecowitt)             └─> ESPHome API ─> Home Assistant
```

## Services

Every long-running function is an actor: one Embassy task that owns its state and
peripherals and is reached only through its handle.

| Service | Owns | Does |
| --- | --- | --- |
| `settings` | Flash, HMAC | Loads, saves and resets settings |
| `wifi` | Radio controller | Connects, retries, scans, reports link and signal |
| `improv` | Bluetooth | Wi-Fi setup |
| `rf` | SX1262, radio front end | Receives, decodes, publishes measurements |
| `esphome` | API port, mDNS | Home Assistant interface |
| `hmi` | OLED, button | Front panel |
| `clock` | No task | Wall clock, set by the API client |

A service is a folder in [`src/services`](../src/services): `resources` (static
primitives), `handle` (`Copy` public API), `messages`, `service` (logic) and
`task`. Its `mod.rs` is the only public surface.

- `Call` is a request with a reply, `Watch` observable state, `Signal` a value for
  one receiver and `Channel` a command queue.
- Shared by design: the SPI bus (radio, OLED), the I2C bus of the I/O expander
  (radio front end, button) and the network stack.
- [`main`](../src/main.rs) only composes: initialize, create handles, hand over
  peripherals, spawn. The one startup dependency: Wi-Fi starts after the settings
  are loaded.
- [`src/platform`](../src/platform) holds chip and board code: flash partitions,
  eFuse and entropy, I/O expander, watchdog, crash record and the log. The log keeps
  a ring of recent lines that the API forwards.

## Measurements

The `rf` service keeps the latest complete snapshot of up to 16 sensors, one slot
reserved for the home sensor, and publishes a copy after every change. HMI and API
only read it.

- A missing value is unavailable, never carried over. Values expire after the
  timeout of the sensor model.
- The identities of the sensors are stored as `(vendor, model, ID)` when a new one
  is heard, and restored without values at the next start: Home Assistant removes
  entities that are not listed. *Clean up old sensors* drops those not heard
  since the start, except the home sensor; a settings reset drops them all.
- Aliases are assigned in discovery order, which is stored with the sensors.
- The home sensor is stored as `(vendor, model, ID)` or as an explicit *None*.
  Until one is chosen, the first sensor heard after a start is adopted in RAM
  only, so a wrong one never sticks. Home Assistant sees only a chosen one.

## Home Assistant

The ESPHome Native API needs no broker and no custom integration. The protocol is
[esphome-api-embedded](../crates/esphome-api-embedded/README.md); the mapping is
[`entities`](../src/services/esphome/entities/mod.rs).

- Each sensor is a sub-device, its ID a hash of the sensor identity. The relay's
  own entities belong to the relay.
- An ESPHome sub-device has no manufacturer, model or serial number, and Home
  Assistant copies the relay's. A sensor's own are diagnostic text entities until
  [ESPHome supports them](https://github.com/orgs/esphome/discussions/3920).
- Home Assistant identifies an entity by sub-device, platform and name, not by its
  key: **renaming an entity or changing a sub-device ID** makes a new entity and
  leaves the history behind.
- Entity names follow Home Assistant's
  [naming](https://contributors.home-assistant.io/core/entities/naming/): no
  device name, sentence case.
- Entity keys are hashes of the sensor identity and the name. They route states and
  commands, and the wizard names entities by them.
- Units and device classes are decided here, not in the decoders.
- A new sensor or changed select options disconnect the client so that it lists
  the entities again.
- Two connections are served, so that a reconnect works while the old connection
  closes.
- Clients ping only a silent device. The relay is never silent for long, so it
  pings a client that has been quiet for 30 s and drops it after 90 s.
- There is no real-time clock: the client is asked for its time. *Last seen* is an
  entity of its own because API states carry no timestamp.

## Provisioning

Both steps need the same button hold, which opens a 60 s window:

1. Wi-Fi credentials over Improv BLE
   ([security](../crates/improv-wifi-embedded/README.md#security)).
2. API key over ESPHome's
   [runtime provisioning](../crates/esphome-api-embedded/README.md#key-provisioning).

The `esphome` service enforces the window, stores the key with compare-and-set and
ends sessions made with an older key. Only a settings reset removes the key.

## Settings storage

Records are encrypted with
[sequential-storage-secure](../crates/sequential-storage-secure/README.md). Its key
is derived from an eFuse key with
[esp32-efuse-keys](../crates/esp32-efuse-keys/README.md), so hardware flash
encryption is not required. [Partitions](../partitions.csv): `settings` for the
records, `keymeta` for the pinned key slot and the reset guard.

- An empty store takes the highest compatible key slot and pins it. The slot is
  never replaced silently.
- Every write is read back.
- A storage error is sticky until reboot or reset. Nothing is erased
  automatically; the relay continues with what is in RAM.
- An interrupted reset must be repeated.

## Failures

The relay recovers by itself.

| Failure | Reaction |
| --- | --- |
| Panic, CPU exception, stack overflow | Record it, restart after 2 s (panic handler in `main`) |
| Executor stalled, e.g. a blocking wait that never ends | Hardware watchdog restarts after 10 s |
| Radio or I/O expander error | Radio restarted after 10 s, until it works |
| No sensor heard for 5 minutes | Radio restarted |
| Button or OLED error | Logged once and retried |

The watchdog only watches the executor: a single task that hangs in an `await` is
not detected.

[`platform::crash`](../src/platform/crash.rs) keeps the record of a panic in RTC
memory, which survives a restart but not a power loss. The next start reports it,
with what reset the chip, in the *Last restart* entity and the log. A new log
subscription gets the last crash first.

The record carries the version, which names the tag to rebuild, and the start of
the ELF file's SHA-256, which `espflash` writes into the app descriptor.
[`scripts/decode_crash.py`](../scripts/decode_crash.py) checks the rebuilt ELF file
against it. Function names are resolved on the PC: a table of them in flash would
cost about 600 KB and lack line numbers and inlined calls.

## Reproducible builds

A tag has to rebuild the identical ELF file. Pinned are the toolchain
([rust-toolchain.toml](../rust-toolchain.toml)), the crates (`Cargo.lock`), the
revision of the `sx1262` driver, the build time in the app descriptor
(`SOURCE_DATE_EPOCH`) and LF line endings ([.gitattributes](../.gitattributes)),
as hashes of the sources end up in symbol names. `trim-paths` removes the folders
of the PC from code and debug info. Path separators remain, so this holds on
Windows, not across operating systems.

The version is the one in `Cargo.toml`, so no build script has to ask git. The
ELF hash tells builds of the same version apart.

## HMI

[`hmi::Controller`](../src/services/hmi/controller.rs) is pure: events in, screen
and commands out.

- Home shows one chosen sensor and never substitutes another.
- Rows follow the declared capabilities, not the current values, so screens do not
  jump.
- The screens are static, so the display dims and turns off when idle to avoid
  burn-in. Button presses and new messages wake it, the Wi-Fi link does not.
- No Home Assistant symbol: an API client cannot be identified reliably as Home
  Assistant.

## Radio coexistence

Wi-Fi, BLE and reception run concurrently. Power management of the disconnected
station is off, which improves BLE discovery with the current driver at the cost
of idle power.

## Adding a sensor

1. Implement `Decoder` and `Sample` in a vendor crate
   ([rf-sensor](../crates/rf-sensor/README.md)).
2. Register it in [`sensors.rs`](../src/services/rf/sensors.rs).
3. Only for a new measurement kind: extend `measurements`, the HMI groups and
   `entities`.

The radio listens on one profile at a time.

## Open items

Build and maintenance

1. No CI (tests, clippy, fmt, firmware build, license check).
2. The serial port `COM3` is specific to one setup.

Not validated or not implemented

- 433, 915 and 920 MHz; power loss while writing settings; measurement accuracy
  against a reference.
- Recovery from I2C and SPI errors on hardware.
- Secure boot and flash encryption.
- OTA updates (the partition table has one app slot), WS80 and WS85.
