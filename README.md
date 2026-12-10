# M5WeatherRelay
Rust firmware for the M5Stack Unit C6L. It receives and decodes Ecowitt WS90
weather sensor data and exposes it to Home Assistant through the ESPHome Native
API with mDNS discovery. The Home Assistant side is tested on a host, not yet on
hardware.

## Bring-up

Install Rust 1.95 or newer, the `riscv32imac-unknown-none-elf` target and
`espflash`:

```sh
rustup target add riscv32imac-unknown-none-elf
cargo install espflash --locked
cargo build --release --locked
cargo run --release --locked
espflash monitor --port COM3
```

The build requires the sibling checkout `..\sx1262` on the local
`feature-sx1262-driver-improvements` branch. This branch is not published yet; a path
dependency is not pinned by `Cargo.lock` and is not portable by itself.

Connect the Unit C6L over USB. The OLED displays the HMI described below.
The SX1262 listens at 868.350 MHz using 17.2 kbps FSK, 35 kHz deviation,
117.3 kHz bandwidth, sync `2D D4` and fixed 64-byte packets. The receiver waits
for the radio to raise DIO1 and then reads the packet, while the HMI runs
concurrently. Normal operation does not repeatedly print the receiver heartbeat
or individual packets. Build with `--features verbose-rf-logs` to log packet
counts, DIO1, received bytes, RSSI and decoded values. Errors and newly
discovered devices remain visible without that feature. Every log line starts with the
time since boot as `[seconds.millis]`, so the order and spacing of events from different
services can be read from the serial output. Warnings and errors are marked `WARN` and
`ERROR`, and Home Assistant can show the log of the relay (see below). The decoder has been tested against a
capture from the separate bring-up project. The user has also reported
successful WS90 reception and decoding with the Rust firmware on hardware;
three reported packets are included in the decoder regression tests. The
reported log did not specify the regional profile or independently verify
measurement accuracy.
The buzzer is held low. Reset feedback uses the OLED; the firmware does not
control either LED.

### Testing the HMI

The home screen shows the **home sensor**. Choose it in Home Assistant with the
**Home sensor** setting (see below), which the relay stores; it offers the sensors the
relay has received so far, and *None*. Until you choose, the relay uses the
sensor set in [main.rs](src/main.rs) as the default, the Ecowitt WS90 with ID `0x01136c`
(70508). To make another sensor the default, receive a valid packet and note the
line such as `Measurements: 02 = Ecowitt ws90 device 0x0001136c` in the serial
monitor. Set `home_sensor` in [main.rs](src/main.rs) to that sensor's complete
identity, then rebuild and flash. For example, using the ID above:

```rust
let home_sensor = Some(DeviceId {
    model: rf_sensor::SensorModelKey {
        vendor: "Ecowitt",
        model_id: "ws90",
    },
    device: 0x0001136c,
});
```

Use the identity actually printed for your sensor; transmitted IDs can change
after re-pairing. Until the home sensor is received, home shows `--`.
If there is no home sensor, home shows `SET HOME`.
The button advances through climate, wind, rain/sun and power pages; hold it
for at least 800 ms to return home. Pages are grouped by measurement type,
with a two-character device alias on each row. Home is `01`; other devices
receive aliases in discovery order, and the monitor prints the mapping.
Home's temperature and humidity are not repeated on climate pages.

The firmware stores at most 16 devices, reserving a slot for the home
sensor; capacity errors are reported in the monitor. Omitted values display
`--`. The character after the alias is the freshness of that sensor: blank
when a packet arrived within the sensor model's timeout, `!` when none did (its values
show `--` and are not sent to Home Assistant), and `?` when freshness is
unknown. A model declares its timeout in its decoder crate; for the WS90 it is one
minute (about seven transmit intervals, as it sends every 8.8 s) in
[ws90.rs](crates/rf-ecowitt/src/ws90.rs). A model without one is always `?`. The rain total is the sensor's counter,
not a rain rate or daily total; `rON`/`rOFF` is its rain-detection bit.
The user has confirmed that the HMI works on hardware. The connectivity symbol
now indicates whether Wi-Fi has an IPv4 configuration. The new Wi-Fi and
setup indicators and their coexistence with RF reception still require hardware
testing.

### Home Assistant

Once Wi-Fi is set up, the firmware advertises itself over mDNS as an
`_esphomelib._tcp` service and serves the ESPHome Native API on TCP port 6053.
Home Assistant's built-in **ESPHome** integration should then discover it; you
can also add it by host name or address. Each sensor the relay has received
becomes one entity per measurement (temperature, humidity, wind speed, wind
gust, wind direction, illuminance, UV index, rain total, rain, and the
battery and supercapacitor voltages as diagnostics), and a **Last seen**
diagnostic entity. Entities appear when the
first packet of a sensor arrives; Home Assistant is disconnected once so that
it lists them again. Values that are missing or older than the sensor's expiry
are unavailable. Entity names and keys depend on the model and the sensor's
device ID, so a sensor that is re-paired with a new ID becomes new entities.

The ESPHome API has no timestamp for the state of an entity; Home Assistant
stamps each change itself. **Last seen** is therefore an entity of its own, of
the kind timestamp: the time the sensor's last packet arrived. It is unavailable
until Home Assistant has told the relay the time (see below).

The relay also reports itself, as part of the same device:

| Entity | Kind | Meaning |
| --- | --- | --- |
| Home sensor | Configuration, a select | The sensor the display shows first: one of the sensors heard, or *None*. Stored. |
| Device name | Configuration, a text | The friendly name that Home Assistant shows. Stored. |
| Hostname | Configuration, a text | The host name of the relay, also its mDNS name. Stored. |
| Uptime | Diagnostic, in seconds | Time since boot. |
| Wi-Fi signal | Diagnostic, in dBm | Signal strength of the access point, refreshed every 10 s; unavailable while offline. |
| IP address | Diagnostic | IPv4 address of the relay. |
| Packets received | Diagnostic, a counter | Radio packets that updated the measurements of a sensor. |
| Packets rejected | Diagnostic, a counter | Radio packets that no sensor could use (not recognized, invalid or dropped), and failed reads of the radio. |

The two names are the ones Improv sets too (see below). An invalid value is
refused with a warning in the log. The relay ends its connection
after a change of the names, so that Home Assistant reads them again; a changed
hostname changes the mDNS name too, so Home Assistant may need to find the device
again, and the DHCP host name follows with the next Wi-Fi reconnect.
Neither the Wi-Fi credentials nor the API key are offered as entities.

The API has no password; Noise encryption with a pre-shared key protects it once
a key is stored. Until then the relay is unprovisioned: it serves no
measurements and only lets a client set a key, and only while its provisioning
window is open. **Hold the button for three seconds, then add the device in Home
Assistant within 60 seconds.** This is the gesture and window of the Wi-Fi setup
below, so one hold opens both. While the window is closed, the relay answers a
client's hello and then disconnects it with the reason `PROVISIONING_CLOSED`;
Home Assistant retries later. When the window closes, unprovisioned connections
that are still open are disconnected.

Home Assistant begins with a plaintext request for the device's name, so an
unprovisioned relay answers that, and a list without entities, over plaintext.
It accepts a key only over a Noise handshake with the well-known all-zeros key,
never over plaintext. Home Assistant generates a key and sets it that way on its
first connection. The all-zeros handshake hides the key from passive sniffing,
not from an active attacker nearby, so open the window only on a network you
trust. Setting a key ends every connection opened before it. The all-zeros key
is refused. A client that has the key can replace it. The key is kept in the
encrypted settings store and is cleared only by the all-settings reset below,
after which the window must be opened again.

The API and the discovery are tested on a host against the Python
`aioesphomeapi` client that Home Assistant uses, including the provisioning
window and key handling. They have not yet been tried on hardware or with a
running Home Assistant.

The relay speaks API version 1.19. It answers the device capabilities and offers
a device configuration wizard of three pages: what the relay does, its settings
(the three configuration entities above) and its status (the diagnostics). Home
Assistant's support for the wizard is still experimental, so it may not show it yet.
The wizard names the entities by key, and not those of the sensors, which come
and go. A connected, provisioned client is also asked for its
time, on connecting and every 15 minutes, because the relay has no real-time
clock; the time zone it reports is ignored. The time is kept so that the time
a sensor was last heard can be turned into a Unix time for **Last seen**.

The relay forwards its log to Home Assistant, which shows it in the device's
log view. In the ESPHome integration's options, enable **Subscribe to logs from
the device**. Home Assistant asks for the lines at its own logger level, which is
*warning* by default, so set the `homeassistant.components.esphome` logger (or
the whole logger) to *info* to see the other lines too. A subscription shows the lines logged after
it starts. The relay buffers the last 24 lines, cuts lines longer than 240 bytes,
and tells the client how many lines it dropped because the connection was too slow
to keep up. The forwarded log is the serial log, so it also lists the nearby
network names after a Wi-Fi scan (see below), and only a client that proved the API
key receives it.

### Wi-Fi setup and configuration security

The firmware implements Improv via BLE using a 2.4 GHz open or WPA2-Personal
network; WPA3 is not supported by the current radio stack. When offline, it
advertises as `M5WeatherRelay`. Use Home Assistant's **Improv via BLE**
integration, or another compatible Improv BLE client. Hold the button for
three seconds to authorize setup; the display shows `SETUP OK` during the
60-second authorization window and `CONNECT` during the connection attempt.
The same hold opens the provisioning window of the Home Assistant API (see
above). A failed attempt allows another try for 60 seconds. A successful connection
requires DHCP, after which BLE provisioning stops. Holding the button again
allows credentials to be replaced. If a replacement cannot connect, the relay
retains and retries the previous working credentials. After an AP or DHCP loss,
it retries and makes provisioning available again.

For BLE discovery troubleshooting, monitor the serial output without flashing:
`espflash monitor --port COM3 --non-interactive --no-reset` (adjust the port).
`BLE: ServiceInitialized`, `HostStarting`, `AdvertisingStarting`, and
`AdvertisingStarted` show startup progress and state changes;
`AuthorizationReceived` records the button gesture. `AdvertisingPending` means
the controller request has not completed for five seconds; `BLE: ... failed`
reports an error. Advertising-start success means the controller accepted the
request, not that another device received it. These messages do not contain
Wi-Fi credentials. The Improv service UUID is
`00467768-6228-2272-4663-277478268000`. A passive scanner may not display
the name, which is in the scan response.

Normal firmware disables disconnected-station Wi-Fi power management to
improve BLE discovery with the current radio driver. This workaround can
increase power consumption while offline; the underlying cause has not been
confirmed. The user reported that BLE discovery and a desktop-client test
worked with the diagnostic build using this setting; the normal build with the
same setting still needs hardware verification.

Improv also supports identifying the relay (`FIND ME` on the display), device
information, Wi-Fi scanning, and reading or changing the hostname and device
name. Identify, device information, device-name reads and scanning do not
require button authorization. Scans therefore expose nearby network names to
any BLE client within range. The relay reports the strongest representable
networks that fit one response and logs truncation; the radio result list is
limited to 128 access points. A scan runs only when a client sends the Improv
scan command. Some clients show a manual-entry form and do not request a scan.
`BLE: ScanRequested` confirms the request; `Wi-Fi: scan SSID ...` logs each
access point reported by the radio, including duplicates. Hidden and non-UTF-8
SSIDs are identified without a name. The serial log therefore exposes nearby
network names; redact them before sharing if needed. Scan logs never include
Wi-Fi passwords. `BLE: ScanResponse` reports how many eligible networks fit,
the response size, negotiated ATT MTU and whether result notifications were
enabled. If notifications are disabled, the result is stored for reading but
not sent as a notification. A notification being queued does not prove that the
client received or displayed it. `BLE: ScanResponseTooLarge` means no network
fits in the negotiated notification size. Some security modes are
omitted if the radio cannot map them to Improv's authentication types. Scanning
may include networks this firmware cannot connect to, such as WPA3 networks.
Changes to names require authorization. Hostnames are limited to 32 bytes and
are sent to DHCP on the next connection and announced over mDNS when they
change. Device names
are limited to 22 UTF-8 bytes and appear in subsequent BLE advertisements;
the GAP device-name characteristic updates after reboot.

Response notifications must fit the client's negotiated BLE ATT MTU. If a
device-info or name response does not fit, the relay reports an error instead
of sending a truncated packet. A scan is shortened to fit; if no network fits,
it reports an error. Clients with the minimum 23-byte MTU may therefore be
unable to use some commands.

Wi-Fi credentials, device names and the API key share one authenticated-encrypted settings
store using
[sequential-storage-secure](crates/sequential-storage-secure/README.md) and a
key derived by [esp32-efuse-keys](crates/esp32-efuse-keys/README.md). Hardware
flash encryption is not required. A protected HMAC-upstream key must already be
provisioned externally; this firmware never burns eFuses. On an empty store it
chooses the highest compatible key ID and pins it in flash. Compatibility does
not verify key provenance: provisioning must do that separately. The pinned key
is never automatically replaced if it becomes unavailable.

At startup, `compatible eFuse HMAC key found` reports the highest compatible
slot, even if storage metadata cannot be loaded; it does not mean that slot
was selected. `secure storage key opened` identifies the slot actually
selected for the store.

Credentials are saved only after a successful connection. Settings are checked
by reading them back. If the key, entropy or storage is unavailable, or loading
fails, the display shows `CFG ERROR` and provisioning reports a storage
failure. The current connection can still use credentials in RAM, but they
will not survive reboot. Corrupt or unrecognized storage is not automatically
cleared.

**The new firmware integration is experimental and has not been validated on
hardware.** It does not provide rollback protection; interrupted writes or
corrupt storage can expose an older valid value or require a reset. HMAC
peripheral waits have no enforced timeout. Assess these limitations, entropy,
reset behavior and the application threat model before production use.

To erase **all settings**, including names, the API key and Wi-Fi credentials, and reset key
selection, hold the button for ten seconds, release it when `RESET ALL` is
displayed, then hold it for three seconds within ten seconds. The OLED shows
`RESETTING` before erasure, `RESET OK` for two seconds before reboot, or
`RST FAILED` on failure. The first hold also authorizes Wi-Fi setup at three
seconds. An incomplete reset requires another confirmed reset unless all data
and metadata have already been erased. The eFuse key is never erased.

The bottom-right status LED is part of the board's reset/boot circuit, not the
programmable GPIO2 RGB LED in the button. The firmware does not drive either
LED for reset feedback. See the [manufacturer schematic](https://docs.m5stack.com/en/unit/Unit_C6L).

Previous storage layouts are not supported. After flashing the new partition
table, perform a confirmed reset to erase old settings and then re-enter them.

**Provisioning traffic is not encrypted or authenticated.** Physical button
authorization limits when credentials can be submitted, but does not prevent
nearby observers from capturing them or another nearby client from using the
window. Only provision in a trusted environment. Disable verbose logs in the
provisioning client: some clients can log submitted credentials. Application
buffers are cleared on a best-effort basis, but radio/driver copies may remain
in memory. Encryption at rest does not prevent all physical access, rollback
or unauthorized firmware from using HMAC. Secure boot and a
device-appropriate production eFuse and key-management process are separate
requirements. Review Espressif's security documentation before making
irreversible changes.

The custom [partition table](partitions.csv) reserves `0x9000..0xcfff` for
encrypted settings and
`0xd000..0xefff` for key-selection metadata and a separate reset guard.
Changing partition layouts can overwrite existing data. The normal
`cargo run` flashing command is for an unprotected development device; do not
use it on a flash-encrypted or secure-boot device without a separately verified,
compatible encrypted/signed flashing procedure. We have not validated such a
procedure. The secure store uses the `esp-storage` NOR interface, which reads
and writes raw flash even when hardware flash encryption is enabled.

Improv only provisions Wi-Fi and the names; the ESPHome Native API, mDNS and the
Home Assistant entities are separate (see above). Full credential transfer,
recovery, encrypted persistence, and RF/HMI/Wi-Fi/BLE/API coexistence have not
yet been validated on hardware.

The workspace crate [improv-wifi-embedded](crates/improv-wifi-embedded)
contains the `no_std` RPC parser, response encoder, and
authorization state machine. `parse_wifi_settings` and `encode_rpc_response`
can be used independently of the state machine and BLE. It implements the
BLE Wi-Fi settings, identify, device info, scan, hostname and device-name
commands. The serial transport and its Get Network State command are not
implemented. Its optional `ble` feature
adds the `trouble-host` GATT service and advertisement; the core has no
Bluetooth dependency. The application supplies the BLE controller, device
identity, authorization events, Wi-Fi results, names, scanning and status handling through
the crate's `ble::Handler` interface. Wi-Fi connection and configuration
storage remain application responsibilities. The BLE service still does not
enable pairing or link encryption.

The ESP radio stack uses precompiled Espressif wireless libraries, including
source-unavailable object code. Review the licenses and distribution terms of
the resolved dependencies before distributing firmware.

The default is the hardware-tested 868.350 MHz profile. To select a different
firmware-derived carrier, build with exactly one feature:

```sh
cargo build --release --locked --features ws90-433  # 433.925 MHz
cargo build --release --locked --features ws90-915  # 915.000 MHz
cargo build --release --locked --features ws90-920  # 920.900 MHz
```

The alternative bands lack confirmed hardware validation. Use the 433 MHz Unit C6L
variant for 433 MHz and an appropriately matched board and antenna for other
bands; the SX1262's tuning range alone does not establish board compatibility.
The existing GPIO, front-end, TCXO and regulator settings were validated for
the 868 MHz board; verify them on the 433 MHz variant before using it.
Select the sensor's actual region and comply with local regulations. The
selector-4 WS90 profiles use different modem settings and are not implemented.

The allocation-free `rf-sensor` crate provides chip-neutral FSK settings, a
decoder interface and a registry. The firmware selects an `RfProfile`
before configuring the radio; each packet is dispatched to all models
explicitly associated with that profile. Profile IDs are globally unique and
case-sensitive. Model keys are `(vendor, model_id)`; for example, WS90 uses
`("Ecowitt", "ws90")`. Decoded data retains the individual device ID as well
as the model identity. Different models can be composed into an application
registry using the `sensor_registry!` macro, which generates a typed data enum
with one variant per model. `Registry::new` borrows the profile and model declarations,
which are static, and checks them once: it reports duplicate keys, invalid
references and repeated capabilities. It needs no capacities and keeps no
state of its own. Select a profile, then pass its `fsk()` settings to the
receiver and its packets to `decode()`.

The [application registry](src/services/rf/sensors.rs) owns composition: vendor
crates supply profile definitions and decoders, while the application lists the
decoders and vendor profile lists in one `rf_sensor::sensor_registry!`
declaration. The macro generates `SensorData` (one variant per model), `Sample`
forwarding, the model definitions, and the registry constructor. To add a sensor,
implement `rf_sensor::Decoder` for a
marker type (see `rf_ecowitt::Ws90`): it carries the vendor, model ID,
compatible profile IDs, capabilities and the `decode` function.
The macro wraps each decoder's result in the corresponding `SensorData` variant.
For manual composition, `SensorModelDefinition::of::<D>()` creates a registry
definition using a `From` conversion. The registry and
`rf-sensor` own dispatch, length checks and ambiguity handling, so a decoder
only recognises and validates its own packets. Each decoded packet carries its
model's capabilities. Registry decoders return a shared `DecodeError`, so error
enums and conversions are not needed in application composition. A shared
profile is declared once, and models may reference it only when their complete
RF settings and framing are known to be compatible.

The active profile validates packet length and distinguishes unsupported,
invalid and ambiguous packets. A callback reports every recognized invalid
candidate, including when another decoder succeeds. Multiple valid decoders
produce an ambiguity error rather than publishing an arbitrary result.
The common error includes structured integrity, length, field and padding
details; integrity check names are static strings (such as `crc` and
`checksum`), and vendor-specific failures can also carry a static description.
Direct WS90 decoding retains its detailed `ws90::Error`.
This does not provide simultaneous reception on different radio profiles.
`rf-ecowitt` currently decodes WS90 only; WS80 and WS85 are future candidates
whose RF envelopes and profile compatibility still need verification.
A 32-byte WS90 core is validated independently; 39-byte records
and 64-byte RF envelopes require both CRC/checksum layers, and the latter
also require zero padding. Invalid sentinels become `None` in the decoded data,
unknown extension bytes are retained, and pressure remains raw because its scale
is unverified.
The standalone WS90 decoder accepts those three lengths; the active profile
requires the 64-byte length of its configured RF profile.
See [design notes](doc/design.md) for packet provenance and parser alternatives.

`rf-sensor::model` also defines an allocation-free, vendor-neutral `Sample`
projection. A registry model lists its measurement capabilities before any
packet is received. Each available measurement has a stable kind and a canonical
unit (`Unit::None` for no unit). Numeric/binary classification is separate from
the unit, and checked constructors reject mismatched or non-finite values.
A sample is a complete
snapshot: a supported measurement omitted from it is unavailable in that
snapshot. Protocols that send partial updates require state assembly before
providing a sample. The WS90 projection leaves pressure and unknown fields on
the protocol-specific data. Its firmware byte is exposed as a `FirmwareVersion`
text attribute, read as major.minor.patch digits (160 is 1.6.0); that encoding
is confirmed only for that value.
Wind direction is
normalized to [0, 360), with out-of-range readings omitted. Device identity
combines the registry model and transmitted ID; RF IDs can collide or change
after re-pairing.

Receive timestamps can be associated separately through `Received<T>`. The
firmware keeps the latest sample of each sensor, with an optional monotonic
expiry, in one shared store that the HMI and the Home Assistant API read;
rain-counter reset/rollover handling is not implemented (Home Assistant treats
the rain total as a total-increasing sensor). In particular, WS90 `RainTotal`
is the reported counter, not a rate or a corrected lifetime total, and the
rain-active bit is the sensor's own rain detection status.

The receive-only `rf-receiver` crate uses async embedded-hal SPI,
GPIO waits and delays, and follows RadioLib concepts (`init_fsk`,
`start_receive`, `read_packet`). `start_receive` enters continuous receive
mode, so the radio keeps receiving after each packet, as with RadioLib's
`startReceive` and `readData`. Its `receive` method awaits the IRQ pin and
reads one packet. The firmware uses the lower-level `wait_for_irq_pin`,
`read_irq_flags`, `read_packet` and `clear_irq_flags` instead, because only the
pin wait can safely race its heartbeat timer. `read_packet` clears the
packet flags first and reports `PacketOverrun` if the next packet starts
arriving while the buffer is read; error flags are left for the caller to
clear. Use `standby` and `start_receive` to stop and restart receiving. Do not
cancel `receive` during SPI traffic without checking that the radio still
receives.
The OLED and radio share the same async SPI bus.

The `FskSettings` in `rf-sensor` and caller-owned receive buffer are chip-neutral;
`rf-receiver` re-exports the settings types. GPIO wiring,
IRQ flags and errors are chip-specific. An SX1276 driver can use the same
profile and receive concepts with a different constructor and implementation.
It is **not implemented**: SX1276 supports different bandwidth steps (including
125 kHz rather than SX1262's 117.3 kHz), so it requires a suitable profile.
The current SX1262 driver supports the chip's 150-960 MHz range, the GFSK
receive bandwidths of the `sx1262` driver (the WS90 profile uses 117.3 kHz), a 1-8
byte sync word and fixed-length packets. The profile's optional
`crc` (1 or 2 bytes, initial value, polynomial, inversion; `CrcConfig::default()`
is the RadioLib CCITT setting) and `whitening` (9-bit seed; `WhiteningConfig::default()`
is RadioLib's 0x01FF) are off when `None`, as in the WS90 profile. The CRC and
whitening settings are covered by host tests only: they are not validated on
hardware, and it is unchecked whether the radio counts the CRC bytes in the
received payload length that `read_packet` compares with the profile's
`packet_length`. The oscillator and regulator depend on the board, not on the
radio link, so they are set with `Sx1262::with_board(BoardConfig)` and not in
the profile. `BoardConfig::default()` is RadioLib's (1.6 V TCXO, DC-DC); `None`
for `tcxo` selects a crystal. The tested 868 MHz Unit C6L uses
`rf::RADIO_BOARD` (3 V TCXO, LDO only). The preamble detector length follows from the profile: the longest of
8, 16, 24 or 32 bits that fits the shorter of the sync word and the preamble.
Unsupported settings are rejected. The image calibration uses the
datasheet value of the ISM band containing the frequency (430-440, 470-510,
779-787, 863-870 or 902-928 MHz); elsewhere it calibrates 4 MHz around the
frequency as RadioLib does, which Semtech does not specify. Only 868.350 MHz
has a confirmed hardware capture in the separate bring-up project; the board's
matching network and antenna may limit the usable band.
The receiver reuses the local [`sx1262`](../sx1262) async SPI device and FSK
commands, with caller-managed BUSY timing. Driver failures preserve SPI errors
and report the opcode and first byte of invalid responses.

Run host tests for the workspace with:

```sh
cargo test --workspace --target x86_64-pc-windows-msvc --locked
```

VS Code's Rust analyzer checks the embedded firmware without test targets;
the tests require the host target above. In a multi-root VS Code workspace,
set `rust-analyzer.cfg.setTest` and `rust-analyzer.check.allTargets` to `false`
in the workspace settings: folder-level settings for these options are ignored.
These settings also apply to other Rust projects in that workspace.

Review dependencies with `cargo tree --locked` and `cargo deny check licenses`.
