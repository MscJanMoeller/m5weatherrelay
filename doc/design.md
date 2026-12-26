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
  eFuse and entropy, I/O expander and the log. The log keeps a ring of recent
  lines that the API forwards.

## Measurements

The `rf` service keeps the latest complete snapshot of up to 16 sensors, one slot
reserved for the home sensor, and publishes a copy after every change. HMI and API
only read it.

- A missing value is unavailable, never carried over. Values expire after the
  timeout of the sensor model.
- Aliases are assigned in discovery order and are not persisted.
- The home sensor is stored as `(vendor, model, ID)` or as an explicit *None*. If
  never chosen, `main` supplies the default.

## Home Assistant

The ESPHome Native API needs no broker and no custom integration. The protocol is
[esphome-api-embedded](../crates/esphome-api-embedded/README.md); the mapping is
[`entities.rs`](../src/services/esphome/entities.rs).

- Entity keys are hashes of the sensor identity and a fixed code, so they survive
  restarts and reordering. **Never renumber a code**: Home Assistant would lose
  the history.
- Units and device classes are decided here, not in the decoders.
- A new sensor or changed select options disconnect the client so that it lists
  the entities again.
- Two connections are served, so that a reconnect works while the old connection
  closes.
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

## HMI

[`hmi::Controller`](../src/services/hmi/controller.rs) is pure: events in, screen
and commands out.

- Home shows one chosen sensor and never substitutes another.
- Rows follow the declared capabilities, not the current values, so screens do not
  jump.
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

Reliability

1. A panic freezes the relay until power-cycled: `esp-backtrace` loops forever and
   all watchdogs are off. Reset on panic and enable a watchdog.
2. A single I2C or SPI error panics (button read, OLED update, radio access). Log,
   retry and re-initialize instead.
3. A silent radio goes unnoticed. Re-initialize it after some minutes without
   packets.

Build and maintenance

4. `sx1262` is a path dependency. Pin it as a git dependency with a revision.
5. No CI (tests, clippy, fmt, firmware build, license check); needs item 4.
6. The default home sensor ID and the serial port `COM3` are specific to one setup.

Usability

7. Blank or dim the OLED when idle, wake it with the button. It shows static
   content around the clock and can burn in.
8. Report the signal strength of each sensor, to help place the relay.
9. Use the first received sensor as home sensor until one is chosen.
10. Show on the display what releasing or holding the button will do.
11. Show IP address and host name on a status screen.
12. Offer a restart button in Home Assistant.

Not validated or not implemented

- 433, 915 and 920 MHz; power loss while writing settings; measurement accuracy
  against a reference.
- Secure boot and flash encryption.
- OTA updates (the partition table has one app slot), WS80 and WS85.
