## M5WeatherRelay

Rust-based firmware for the M5Stack Unit C6L (ESP32-C6). The user has reported
successful WS90 reception and decoding with the firmware on hardware; the
reported log did not specify the regional profile or independently verify
measurement accuracy. The user has also confirmed the HMI works on hardware.
Wi-Fi and Improv BLE provisioning are implemented but not yet validated on
hardware. The measurements are exposed to Home Assistant through the ESPHome
Native API with mDNS discovery. That is tested on a host against the Python
`aioesphomeapi` client that Home Assistant uses, but not yet on hardware or
against a running Home Assistant.

## Architecture and integrations
- Hardware: M5Stack Unit C6L, ESP32-C6, onboard SX1262 radio, OLED, RGB LED and buzzer. Consider both the 433 MHz and 868/915 MHz radio variants; select a sensor profile compatible with the board's RF matching and antenna.
- Runtime: Embassy async executor and synchronization.
- HAL: `esp-hal`.
- Wireless: `esp-radio` for Wi-Fi/BLE coexistence. Its Espressif wireless
  libraries include source-unavailable precompiled object code.
- Radio: SX1262 via SPI for receiving Ecowitt RF transmissions.
- SX1262 driver: reuse a local `sx1262` feature branch; upstream fixes and pin
  a published revision before sharing builds.
- SPI and I2C sharing: Embassy shared-bus abstractions for safe access by SX1262 and OLED (SPI) and by the radio front end and the button (I2C, through the I/O expander).
- RF protocol: Pure Rust vendor-specific packet parsing, validation, checksum handling and measurement decoding, initially WS90.
- Packet parsing: Dedicated bit-level parsing for Ecowitt RF packets.
- Home Assistant integration: the ESPHome Native API implemented directly in Rust. No MQTT broker and no custom Home Assistant integration.
- Networking: Embassy DHCP/IPv4 and a TCP server for the API.
- Protocol Buffers: `femtopb` for the ESPHome Native API messages.
- Encryption: a hand-written Noise (`Noise_NNpsk0_25519_ChaChaPoly_SHA256`) handshake and transport on RustCrypto primitives, as ESPHome uses. Its tests include a client built on `snow`, an independent implementation.
- Network discovery: `edge-mdns` advertises `_esphomelib._tcp`, as Home Assistant's built-in ESPHome integration expects, with the `mac` property it needs.
- Provisioning: Improv BLE with a physical authorization window. It provisions
  Wi-Fi only; its BLE credential transfer is not encrypted.


### Software design

Current components:
- "rf" — `services/rf/sensors.rs` is the application-owned registry (`sensor_registry!` declares the enabled decoders and vendor profile lists, and generates the typed `SensorData` enum and model definitions; the module also selects the `ws90-*` receive profile).
- "rf-receiver" — standalone async `no_std` receiver crate; chip-specific drivers.
- "rf-sensor" — `no_std` chip-neutral FSK settings, the `Decoder` trait vendor crates implement per model, and the allocation-free registry that owns dispatch.
- "rf-ecowitt" — Ecowitt `Ws90` decoder (family check, WS90 packet validation), raw/physical measurements and regional radio profiles. WS80 and WS85 are candidates, not yet implemented.
- "platform" — the chip- and board-level building blocks the services use: flash
  partition-table access, the eFuse HMAC and entropy adapters, the types of the
  shared SPI and I2C buses, and `platform::io_expander`, the register access of the
  Unit C6L's I/O expander (PI4IOE5V6408). The expander is not a service: it only
  wires the radio's front end and the button, so the RF service switches the front
  end and the HMI service reads the button, each through its own `I2cDevice` on
  the shared I2C bus. `main` initializes the expander before any service runs, and
  the RF service is the only one that writes its output register. `platform::log`
  prints every log line with the time since boot and a severity (`log!`, `log_warn!`,
  `log_error!`), and keeps the last ones in a ring (`platform::logbuf`, host-tested)
  that any service can follow with a cursor of its own; the `esphome` service uses it
  to forward the log.
- "measurements" — `rf::Measurements` (in `services/rf/measurements.rs`), the latest validated snapshot
  of each sensor (up to 16 devices, a reserved slot and the alias `01` for the
  home sensor), with freshness and staleness, and a generation counter that
  advances with every accepted update. The RF service owns it and publishes a
  clone after every accepted update; the HMI and the Home Assistant API read
  the snapshots. It knows nothing about screens or protocols.
- "entities" — `services/esphome/entities.rs`, the mapping from `measurements`
  and the relay's own state to the entities Home Assistant
  sees (`RelayEntities`, an `esphome_api_embedded::Entities`). For each device,
  one entity per capability in discovery order, then a "Last seen" text sensor of
  the device class timestamp (the API has no timestamp for the state of an
  entity, so Home Assistant would stamp it itself). Its name is the model, the
  device ID and the kind; its key is an FNV-1a hash of vendor, model, device ID
  and a fixed kind code, so keys survive restarts and re-ordering. After the
  devices come eight entities of the relay: the settings Home sensor (a select of
  the sensors heard, plus *None*), Device name and Hostname (texts), and the
  diagnostics Uptime, Wi-Fi signal, IP address and the counts of packets received
  and rejected. Their keys hash a fixed code. The codes, units, device classes and
  state classes are pinned by tests; never renumber a code. Missing and stale
  values are reported as unavailable. `RelayEntities` is a snapshot made for each
  look at the session, from borrowed state, and `interpret` turns a command of a
  client into a `Change` (a home sensor or new names) or a `Refusal`; it changes
  nothing. The select's options are labelled with the model and device ID, and
  their hash is the `layout`, so the crate tells a client whose list is out of date
  to list again. At most 16 sensors fit its 17 options with *None*.
- "wizard" — `services/esphome/wizard.rs`, the JSON of the device configuration
  wizard. Three pages: what the relay does, its settings and its status. It names
  entities by key and platform, which a test of `entities` compares with the real
  ones; the entities of the sensors are left out, as they come and go. The JSON is
  sent as it is, so it must fit `MAX_WIZARD_LEN` (a test checks it).
- "hmi" — the front-panel controller (`hmi::Controller`, in `hmi/controller.rs`), organized as
  events in, view out. `hmi::Event` is everything the other services can tell
  the panel (storage state, setup state, Wi-Fi link, find-me, reset result);
  `Controller::handle` and `Controller::tick` are pure state transitions, `Controller::screen` is the
  view, and `tick` returns a `hmi::Command` (authorize setup, reset settings)
  for the service to carry out. `hmi::button` holds the press timing and the
  short, long, setup and reset gestures, `hmi::overlay` the system status
  (reset, setup, storage, find-me, Wi-Fi) that overlays the sensor screen as
  the OLED banner, and `hmi::display` the OLED rotation and rendering. The
  controller reads `measurements` but never writes it, and it does no I/O, so
  the whole flow is host-tested.
- "improv-wifi-embedded" — a `no_std` Improv RPC parser and state
  machine, with an optional `trouble-host` BLE advertisement and GATT service.
- "settings" — device settings and their persistence. `settings::DeviceNames`
  holds the validated host name and device name, and `WifiCredentials` the
  station credentials. `settings/record.rs` defines the encrypted records, key
  selection, partition validation and reset; `settings/storage.rs` (firmware
  only) is the `Storage` that uses the platform adapters for flash, HMAC and
  entropy. The record layout is host-tested and pinned.
- "services" — the firmware's long-running functionality, each an actor: one
  Embassy task that owns its state and peripherals. A service is a folder under
  `services/` that bundles everything about it: `resources` (the statically
  allocated communication primitives), `handle` (the `Copy` public API that
  wraps `&'static` references to them), `messages` (the typed messages),
  `service` (the logic) and `task` (the `#[embassy_executor::task]` with the
  service's `Hardware`). The service's `mod.rs` is its only public surface: its
  submodules are private and it re-exports the handle, the types the handle
  exchanges, `Resources`, `Hardware` and `task`, so other services and `main`
  never reach into a service by file path. The one exception to the task is
  `clock`, which has none. Services talk to each other only
  through handles:
  - `settings` — sole owner of flash and the HMAC peripheral and of the
    `Storage`. Loads the settings at startup, serializes saves and confirmed
    resets through a request/reply `Call`, and publishes the current
    `DeviceNames`, the API key, the `HomeSensor` and the `StorageStatus` as
    `Watch`es. The home sensor is the identity (vendor, model, device ID) of the sensor the
    display and the alias `01` follow; it is stored as an option, so that a choice of
    *None* differs from never having chosen, in which case `rf::Config` supplies the
    default. The API
    key is replaced by compare-and-set, so a session that does not hold the
    current key cannot replace it. `loaded_wifi` delivers the stored
    credentials once.
  - `clock` — the wall clock. The device has no real-time
    clock, so an API
    client's time is paired with the monotonic time at which it arrived
    (`clock::WallClock`, host-tested). Whoever holds a monotonic time, such as
    `rf::Device::last_seen_ms`, asks `ClockHandle::unix_seconds_at` for its
    Unix time, also for a moment before the clock was set. `clock::utc_timestamp`
    formats it as an ISO 8601 time for the "Last seen" entities. It only keeps what
    `esphome` sets and has no task: a task would only wait for those calls.
  - `rf` — owns the radio's chip select and pins on the shared SPI bus and the
    radio's front end on the I/O expander,
    dispatches packets through the registry and publishes the `Measurements`.
    It follows the `settings` for the home sensor and applies a change at once
    (`Measurements::set_home_sensor`), and counts the packets it accepts and
    rejects (`Reception`). How long a sensor's values stay current is a property of
    its decoder (`Decoder::STALE_AFTER` in `rf-sensor`), not an application setting.
  - `wifi` — owns the radio controller. `Service` steps through an explicit state
    machine for connection attempts, retries, scan requests and submitted
    credentials; it owns the policy. `wifi::wlan` performs the connect, scan
    and link-loss operations, reporting its own errors and neutral scan results
    (`AccessPoints`) rather than Improv types. The service starts when it is
    given the stored credentials, publishes the link state and reports the
    outcome of a submission. While connected it also reads the signal strength every
    10 seconds, which `WifiHandle::signal_dbm` returns. `wifi::network_task` runs the
    network stack.
  - `improv` — owns Bluetooth and is the Improv BLE adapter: it asks `wifi`
    to scan and to connect, `settings` for the device names, and publishes the
    setup state and find-me requests. It is the only module that maps results
    to Improv error codes and scan results to Improv networks and
    authentication labels.
  - `esphome` — serves the ESPHome Native API on TCP port 6053 with two
    listeners, so a client can reconnect while its old connection is still
    closing, and advertises `_esphomelib._tcp` (`esphome::discovery`) with the
    host name and the `mac` and `friendly_name` properties. It announces again
    when the device names or the IPv4 address change. Each connection has its
    own `Session`, which it feeds with the received bytes and a view of
    `measurements` and the rest of the relay's state through `entities`. Its peers
    are bundled as `esphome::Peers` (`rf`, `settings`, `clock`, `wifi`). It sends the states
    again whenever a new snapshot arrives and every 30 seconds, as values expire
    without an update, and closes connections that are silent for 90 seconds. It asks each
    provisioned client for its time when the connection starts and every 15
    minutes (`GetTimeRequest`), and sets `clock` from the answer; the
    client's time zone is ignored. A command for one of the settings goes through
    `entities::RelayEntities::interpret`; the listener passes the result to
    `settings`, which stores it, and `rf` follows its home sensor from there.
    The listener then asks the session to send all states again, so the client sees
    the outcome, and ends the session after a change of the names so that the client
    reads the device info again. It also forwards the log: a client that subscribed
    receives the lines of the `platform::log` ring from the end of the log on, at the
    severity it asked for. The device configuration wizard that it
    offers (`esphome::wizard`) has three pages. A key that a
    client sets is stored through `settings`, only if it passes the
    provisioning rules below.
  - `hmi` — owns the OLED and reads the button on the I/O expander once per frame. Feeds
    the button and the other services' state to
    `Controller`, draws the OLED when the screen changes and carries out the returned
    `Command`. It only follows the other services; none depends on it.

  The primitives follow what is communicated. A `Call` (a one-slot `Channel`
  and a reply `Signal`) is a request with a reply; a `Watch` holds observable
  state that several services may follow; a `Signal` is a notification or value
  for one receiver; a `Channel` queues commands. Each service publishes a
  `Ready` (a `Watch`) once its hardware and state are initialized. Three
  resources are shared by design: the SPI bus of the radio and the OLED, which
  uses `embassy_embedded_hal::shared_bus`, the I2C bus of the I/O expander, which
  the radio and the HMI share the same way, and the `embassy-net` stack, a `Copy`
  handle.
- "esphome-api-embedded" — a standalone sans-IO `no_std` crate: framing,
  Protocol Buffers messages, the Noise handshake and transport, and a `Session`
  that turns received bytes into the frames to send. It lists entities and
  reports their states through an `Entities` trait, which also gives each entity
  a `Kind` (sensor, binary sensor, text sensor, select or text) and a `Category`
  (primary, configuration or diagnostic); a client's select and text commands
  are returned by `take_command`. The trait's `layout` is a hash of what a client
  needs to list again, such as the options of a select: when it changes, the session
  disconnects the client so that it lists the entities again. The crate owns no I/O and no
  allocation, and is tested on a host, including against `snow` and the real
  `aioesphomeapi`. It speaks API version 1.19 and supports the device
  capabilities, the device configuration wizard, the time request and the log
  subscription. A
  wizard is JSON in the `Identity`; the `Session` sends it as a zstd frame of
  one raw block (`zstd`), so that it needs no compressor, and only if it
  fits the transmit buffer (`MAX_WIZARD_LEN`). A log line is cut to
  `MAX_LOG_LEN`. An unprovisioned session offers
  no wizard and no log, and neither asks for nor accepts the time.
- "main" — the composition root. It initializes the chip, creates the shared
  buses (initializing the I/O expander on the I2C bus) and the network stack, constructs the handles, gives each service its
  peripherals and the handles it uses, spawns the tasks and then starts the
  Wi-Fi service once the settings are loaded. It holds no logic.

The API has no password; Noise with a pre-shared key protects it once a key is
stored. ESPHome's strictest setup is a static key and no runtime provisioning;
this device cannot have one built in, so it follows ESPHome's runtime
provisioning with these differences:

- A device without a key is provisioning-only. It never serves entities or
  states. Plaintext is limited to the hello, the device info, ping and
  disconnect, plus an empty entity list. It cannot be dropped altogether:
  Home Assistant reads the name over plaintext and asks for the device info and
  the entity list together before it provisions a key; if the relay refused
  plaintext, Home Assistant would ask the user for a key that does not exist
  yet. A key is accepted only
  over Noise with the all-zeros key, which hides it from passive sniffing, not
  from an active attacker. The key is the base64 text of 32 bytes, as ESPHome
  clients send it; any other form is refused, as is an all-zeros key.
- Provisioning needs a physical gesture. Holding the button opens a 60 second
  window, which the HMI opens for the Wi-Fi setup (`improv`) and the API
  (`esphome`) alike. With the
  window closed, the session answers the hello and then sends a
  `DisconnectRequest` with the reason `PROVISIONING_CLOSED`, as ESPHome's
  `provisioning:` window does; when it closes, unprovisioned sessions that are
  still open are ended the same way. The `esphome` service decides: it calls
  `Session::close_provisioning` when the window is closed and refuses a key
  that arrives outside it; the `Session` carries out the disconnect.
- A key that becomes active ends every session that started with a different
  key, including the one that set it, once its response is sent. Once a key
  exists, plaintext and all-zeros sessions never get beyond the handshake, and
  only a client that has the key can replace it.
- The key is cleared only by resetting the settings, which restarts the device
  and so closes the window.

Entities are listed once per connection. If a device appears afterwards, the
session disconnects the client so that Home Assistant lists them again.

The Wi-Fi and BLE stacks run alongside RF reception and the HMI rather than
replacing them with a global device mode. Settings use authenticated
encryption with a key derived from a pinned, externally provisioned eFuse key.
Hardware flash encryption is not required. A missing key or storage error
prevents persistence; recovery and rollback limitations still apply.
See the [security and setup notes](../README.md#wi-fi-setup-and-configuration-security)
for provisioning risks, flashing limitations and the hardware validation still
required.

Keep radio reception, Ecowitt decoding, sensor state, networking and the ESPHome API independently testable.

The registry validates unique, case-sensitive profile definitions and sensor
models, which stay independent of each other. Each `SensorModelKey` is `(vendor, model ID)`, distinct from the
device IDs sent by individual sensors. Each model explicitly lists compatible
profile IDs. `Registry::new` borrows the vendors' static profile lists and the
application's static model definitions, rejects invalid declarations once and
keeps no state of its own, so it needs no capacities and no heap allocation. An
`RfProfile` finds its models by filtering the model definitions on its ID.
Selecting an `RfProfile` provides the `FskSettings` for
the receiver and dispatches each post-sync payload to every associated model.
A matching frequency alone does not establish compatibility; modulation,
sync, framing, and receiver settings also matter.

The active profile checks the configured fixed payload length. Unrecognized
packets, recognized invalid packets, and multiple valid decoders are reported
separately. Its mandatory invalid-candidate callback exposes every validation
error, even when another model succeeds or several models match. Multiple valid
matches are ambiguous and are not published as one arbitrary model. Validation
rejects duplicate profile or model keys and missing or duplicate model-profile
references. Registry definitions share a typed result. The application registers
decoders and profile lists with `sensor_registry!`, which generates a `SensorData`
enum that preserves each decoder's concrete data type. A successful decode also
returns the dispatched model's capabilities.
Registry decoders use the common
`DecodeError`: unsupported packets, per-decoder framing errors and recognized
invalid packets remain distinct, with structured details for common failure
types. Model identity is carried by the diagnostic callback. Vendor adapters
convert model-specific errors at the registry boundary; direct WS90 decoding
retains `ws90::Error`. Vendor crates
provide their profile definitions and models, not the application registry.
Register a shared profile definition once and associate models with it only
after verifying their RF settings and framing. Neither vendor crates nor
`rf-sensor` depend on radio drivers.

Each model declares unique static measurement capabilities through its
definition; validation rejects duplicates. A `Sample`
exposes a complete snapshot of the available measurements using a shared kind
for numeric and binary values. Kinds fix the canonical unit (`Unit::None` when
unitless) and separately classify the value as numeric or binary. Checked
constructors reject kind/value mismatches and non-finite numeric values. A
supported kind omitted from a snapshot is unavailable rather than retaining
an earlier value. Protocols that send partial updates require state assembly
before providing a snapshot. The application must separately expire stale
values using a monotonic clock. `Received<T>` optionally associates Unix
receive time with decoded data without requiring the decoder to know the clock.
Measurement identity combines model, transmitted device ID and kind;
transmitted IDs can collide or change on re-pairing.

The WS90 projection reports the sensor's rain-detection bit and uncorrected
accumulated-rain counter. It does not infer a rate, reset, or rollover policy.
The firmware byte is exposed only as a `FirmwareVersion` attribute read as
major.minor.patch digits (confirmed only for 160 = 1.6.0), and pressure remains
protocol-specific, until their interpretation is established. ESPHome/HA device
classes, state classes, units and entity naming are decided in `entities`, not
by the decoders.

The receiver must be configured with the selected profile before decoding.
The SX1262 receiver currently accepts one fixed packet length per profile. A
single radio cannot simultaneously receive incompatible profiles; profile
switching and OOK support are future work. WS80 and WS85 require independent
RF-envelope and profile compatibility validation before association.

### Design principles
- Maximize open-source Rust dependencies; avoid ESP-IDF where practical.
- Prefer "no_std"-compatible libraries where practical.
- Use Embassy asynchronous tasks and synchronization.
- Model long-lived functionality as actors: a service is an Embassy task that
  owns its state and its peripherals and is reached only through its handle and
  typed messages; the `clock` only keeps state and has no task. No exclusive
  peripheral sits behind a global lock; the only
  shared resources are the SPI and I2C buses (`embassy_embedded_hal::shared_bus`) and the
  network stack handle.
- Keep `main` the composition root: initialize, construct handles, hand over
  ownership, spawn, start.
- Avoid unnecessary dynamic allocation.
- Keep hardware, RF decoding and Home Assistant integration independent.
- Write unit tests for packet decoding and protocol handling.
- No dependency on ESPHome Device Builder.
- No modifications or custom integrations in Home Assistant.
- License project code MIT, as specified by `Cargo.toml` and `LICENSE`. Commit `Cargo.lock`; review dependencies and licenses with `cargo tree` and `cargo-deny`.

### Initial milestones
1. Bring up Embassy on the ESP32-C6 and initialize hardware.
2. Establish reliable SX1262 reception.
3. Decode and validate WS90 packets.
4. Maintain current weather measurements.
5. Implement ESPHome Native API compatibility.
6. Advertise the device through mDNS.
7. Expose temperature, humidity, wind, rainfall, solar radiation, UV and other available WS90 measurements as Home Assistant entities.

### Target architecture

SX1262 → RF receiver → RF profile dispatch → vendor decoder → sensor state → ESPHome Native API → Home Assistant

The receive, dispatch and WS90 decoding path, the shared `measurements` store,
the ESPHome Native API with Noise encryption and the mDNS advertisement are
implemented. The API and discovery are tested on a host against `snow` and
`aioesphomeapi`, not yet on hardware or against a running Home Assistant.
Still unverified: that Home Assistant's discovery accepts the advertisement,
the entity ids it derives from the entity names, and its acceptance of the
reported API version.

Wi-Fi provisioning uses Improv BLE.

### HMI test implementation

The Unit C6L has a 64 × 48 pixel monochrome OLED. The firmware keeps
volatile sensor snapshots in `measurements` and polls the active-low user button on P0 of the
PI4IOE5V6408 I/O expander. The pin and polarity follow the
[board pin map](https://docs.m5stack.com/en/unit/Unit_C6L) and M5Unified's
Unit C6L button handling. The user reports that the HMI works on hardware;
the new connectivity indicators and RF/Wi-Fi/BLE coexistence still need
hardware validation. The panel does not show Home Assistant connections yet.

#### Screen layout and measurements

Reserve the upper-right 8 × 8 pixels for one connectivity symbol on every
screen. A compact 5 × 7 pixel font with a one-pixel gap fits up to ten
characters in each of the five remaining eight-pixel-high rows. Use the
remaining header space for a short screen title. The home temperature uses
a 10 × 20 pixel font when it fits; fall back to the compact font if the full
value and unit do not fit. The examples below are schematic: `#` stands for
the connectivity symbol, not a literal character.

The home screen shows temperature and relative humidity from a **configured
sensor**, identified by its complete model and transmitted device ID. Do not
silently substitute another sensor or combine readings from different
sensors. If no home sensor is configured, show `SET HOME`; if it has not
reported or a measurement is unavailable, show `--` with the appropriate
unit. Configure the identity in `src/main.rs`; there is no configuration UI.

```text
HOME 01  #
  21.4C
           <- temperature can occupy two rows
H 63%
```

After home, short presses cycle through screens grouped by measurement type,
across all discovered devices, in this order:

| Group | Common measurement kinds | Display |
|---|---|---|
| Climate | `Temperature`, `Humidity` | Temperature in °C and relative humidity in %. Home already shows these for the configured sensor, so omit its climate rows here. |
| Wind | `WindAverage`, `WindGust`, `WindDirection` | Average and gust in m/s; direction in degrees clockwise from north. Do not label the model-specific average as an instantaneous wind speed. |
| Rain / sun | `RainTotal`, `RainActive`, `Light`, `UvIndex` | Reported rain counter in mm, rain detection on/off, illuminance in lux, and UV index. Do not call the counter a rate, daily total or corrected lifetime total, or illuminance solar irradiance. |
| Power | `BatteryVoltage`, `SupercapVoltage` | Battery and supercapacitor voltages in V. |

Use the model's declared capabilities to decide which rows exist, rather than
the current packet's available values. Omit empty groups. This keeps screens
stable when a value temporarily becomes unavailable or a sensor becomes
stale. Pack up to five measurement rows per screen, keeping each group's
devices and their measurements in a deterministic order; continue the group
on another screen when needed. A device's rows may continue on the next
screen, but every row repeats the device alias. Never combine different
groups on one screen merely to fill space. Home is always present, even when
there are no discovered devices.

For example, one WS90 needs home plus one wind, one rain/sun and one power
screen. Other sensors' climate rows and measurements are packed into the same
group sequence rather than creating a separate set of screens per device:

```text
WIND     #    RAIN/SUN #    POWER    #
01 A3.2m/s    01 R12.3mm    01 B1.32V
01 G6.1m/s    01 rON        01 S4.85V
01 D270deg    01 L12klx     02 B1.20V
02 A1.4m/s    01 UV 5.2
02 G2.8m/s
```

`A` and `G` mean average and gust, `D` direction, `R` rain counter, `L`
illuminance, `U` UV index, `r` rain detection, `B` battery and `S`
supercapacitor. Compact units such as `klx`
may be used with the corresponding scaling. Format values to fit the row,
reducing displayed precision when necessary; if a value still cannot be
represented, show an explicit overflow indicator rather than clipping,
wrapping, or presenting a misleading value.

Each two-character alias identifies one complete `(model, device ID)` for the
current session; reserve `01` for the configured home sensor and assign
other aliases in discovery order without reusing them during that session.
Use two base-36 characters (`01` through `ZZ`), reserving `00`.
The test implementation supports up to 16 devices, reserving a slot for the
configured home sensor if it has not yet been received; capacity failures
are logged. The alias-to-full-identity mapping is printed in diagnostic output. Aliases may
change after reboot, and transmitted IDs can collide or change on re-pairing;
the HMI cannot distinguish devices that share the same complete RF identity.
If alias capacity is exhausted, report it explicitly rather than assigning a
duplicate. Do not reorder existing devices when another is discovered.

An omitted value in a complete snapshot is unavailable immediately; do not
keep an earlier reading as current. Track last receipt using a monotonic clock
and apply a model-specific or explicitly configured expiry policy. The
character immediately after each alias is a status slot: blank for a
non-expired reading, `!` for stale, and `?` for unknown freshness. Once
expired, replace values with `--`; if no expiry policy is available, mark
freshness unknown rather than presenting it as confirmed fresh. For example,
`01!A--m/s` is a stale wind average. Apply the same status convention on
home; do not infer missing measurements or rain resets.

#### Connectivity and button

The implementation displays a Wi-Fi symbol or a slashed symbol according to
the current IPv4 configuration. Future connectivity support can use the same
status position:

| Symbol | Meaning |
|---|---|
| Wi-Fi with slash | Wi-Fi is not connected, including when networking is not enabled. |
| Wi-Fi | Wi-Fi is connected; no Home Assistant connection is confirmed. |
| Home Assistant logomark | Wi-Fi is connected and a Home Assistant connection is confirmed. |

The Home Assistant symbol requires a reliable way to identify an active Home Assistant session;
an arbitrary ESPHome API client alone is not proof. Until that is available,
the plain Wi-Fi symbol makes no claim that Home Assistant is disconnected.
The logomark is not included in this test implementation. Its small-size
readability and the [brand guidelines](https://contributors.home-assistant.io/brand/name-and-logo/)
must be checked before use.

Poll the button every 20 ms and debounce it for 30 ms. A debounced press shorter than
800 ms advances once, wrapping from the last screen to home. Holding it for
800 ms returns immediately to home; releasing that long press must not also
advance a screen. Continuing to hold for three seconds also authorizes Improv
setup; the title indicates authorization and connection progress. A long press
on home stays on home. A ten-second hold followed by release and a three-second
hold within ten seconds confirms an all-settings reset. The OLED displays
confirmation, progress, success or failure; progress is drawn before erasure.
The bottom-right status LED is part of the boot/reset circuit and is not
firmware-controlled. The programmable GPIO2 RGB LED is not used for reset.
Reset behavior still requires hardware validation.

Navigation must not block radio reception. If discovered capabilities change, preserve the
currently shown semantic page where possible; otherwise return to home.

#### Validation

Host tests cover layout, row packing, formatting and overflow, multiple
devices, an unconfigured or absent home sensor, unavailable and expired
values, capacity, button timing, and display and expander errors. Confirm the
new setup gesture, status messages and coexistence behavior on hardware.
Future connectivity support must test all states without treating an
unverified API client as Home Assistant.

### WS90 packet and profile decisions

The decoder receives bytes after the radio has removed the preamble and sync
word; it does not search arbitrary bitstreams. It accepts a 32-byte core, a
39-byte application record, or the observed 64-byte envelope with zero padding.
The core has CRC-8 (polynomial `0x31`, initial zero) and an additive checksum;
the record adds its own CRC and checksum. Both layers must pass for a record
or envelope. A core-only result is explicitly marked as such. Sentinel values
are `None`, the pressure scale is unconfirmed and retained as raw, and the
unknown extension is not interpreted. Measurement units use scaled integers.
The 39-byte fixture and the 868 MHz profile come from the sibling bring-up
project's [firmware and capture notes](../../WS90_SX1262_Bringup/WS90_FW_REVERSE_ENGINEERING.md);
the core layout is corroborated by the existing
[rtl_433 decoder](../../rtl_433_ESP/src/rtl_433/devices/fineoffset_ws90.c).

The WS90 v1.6.2 default, and selectors 1-3, share a modem profile but have
firmware-derived carrier frequencies of 433.925, 868.350, 915.000 and
920.900 MHz respectively. Only 868.350 MHz has a confirmed hardware capture
in the separate bring-up project; the other receive profiles need capture
validation with the corresponding sensor and matched board. The reported Rust
firmware capture did not specify its regional profile. Selector 4 has
different modem profiles and is not implemented. Carrier frequency alone must
not be used to infer a board's
usable RF band or local regulatory compliance. The 433 MHz board's GPIO,
front-end, TCXO and regulator settings also need independent validation.

For these byte-aligned packets, direct checked slices and bit masks avoid
allocation and dependencies and make the two integrity layers explicit.
[`pnet_macros`](https://docs.rs/pnet_macros/latest/pnet_macros/) generates
zero-copy packet accessors but its packet declaration requires a `Vec` payload
even for a fixed-size packet; it does not replace WS90 integrity validation.
Alternatives for more complicated
formats include [`packed_struct`](https://docs.rs/packed_struct/latest/packed_struct/)
(`no_std` without its default `std` feature),
[`bitfield-struct`](https://docs.rs/bitfield-struct/latest/bitfield_struct/)
(`no_std` register/bitfield accessors), and
[`deku`](https://docs.rs/deku/latest/deku/) (declarative bit parsing, requires
`alloc` in `no_std`). Reassess dependencies, licenses, and binary size when
adding formats where these abstractions are beneficial.