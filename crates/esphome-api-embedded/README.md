# esphome-api-embedded

Allocation-free, sans-IO `no_std` server side of the
[ESPHome Native API](https://esphome.io/components/api), so that a device appears
in Home Assistant's built-in ESPHome integration.

| Provided | Left to the application |
| --- | --- |
| Plaintext and Noise (`Noise_NNpsk0_25519_ChaChaPoly_SHA256`) framing | TCP sockets |
| API 1.19 subset | mDNS (`_esphomelib._tcp`) |
| 14 [entity kinds](#entity-kinds) | Key storage |
| Runtime key provisioning | Randomness |
| Time request, log forwarding, configuration wizard | Clock and timeouts |

Not supported: API passwords, user-defined actions, OTA, Bluetooth proxy.

## Entity kinds

Each `Kind` has its `Value` for the state and its `Command` for what a client
wants.

| Kind | State | Commands |
| --- | --- | --- |
| Sensor, binary sensor, text sensor | Number, on/off, text | – |
| Select, text | Text | Choose or enter a text |
| Button | – | Press |
| Switch | On/off | On/off |
| Number | Number | Set |
| Light | On/off, brightness | On/off, brightness |
| Cover (blind, garage door) | Position, movement | Position, stop |
| Fan | On/off, speed | On/off, speed |
| Lock | Lock state | Lock, unlock, open |
| Event (doorbell, key press) | –, see `event_frame` | – |
| Climate (thermostat) | Mode, target and current temperature, action | Mode, target temperature |

Not supported: light colour, cover tilt, fan direction and oscillation, climate
with two target temperatures, presets or humidity.

## Usage

Implement `Entities` (`count`, `entity`, `reading`, `options` for selects and
events, and `sub_device` for [sub-devices](#sub-devices)), then run one `Session`
per connection: write every frame it hands out, then feed it what you read.

```rust
use std::{
    io::{self, Read, Write},
    net::TcpStream,
};

use esphome_api_embedded::{Entities, Identity, KEY_LEN, Session};

fn serve(
    mut stream: TcpStream,
    identity: &Identity<'_>,
    key: [u8; KEY_LEN],
    ephemeral: [u8; KEY_LEN],
    entities: &dyn Entities,
) -> io::Result<()> {
    let mut session = Session::encrypted(identity, key, ephemeral);
    loop {
        while let Some(frame) = session.poll_transmit(entities) {
            stream.write_all(frame)?;
        }
        if session.is_closed() {
            return Ok(());
        }
        match stream.read(session.receive_buffer())? {
            0 => return Ok(()),
            length => session.received(length),
        }
    }
}
```

`ephemeral` must be fresh random bytes for every session.

A real loop also handles the following. The session reads nothing further until a
command is taken or a key update is answered.

| Call | Purpose |
| --- | --- |
| `request_states` | Send the states again after values changed. Disconnects the client if the entity count or `Entities::layout` changed, so that it lists them again. |
| `take_command` | A client controls an entity: apply it if it is valid (the session does not check it), then `request_states`. |
| `event_frame` | Tell a subscribed client about an event. It is lost if none is connected. |
| `request_time`, `take_time` | Ask the client for the Unix time. |
| `request_ping` | Ping a quiet client. Clients only ping a silent device, so a device that keeps sending states must ask itself. |
| `log_level`, `log_frame` | Forward log lines to a subscribed client. |
| `take_key_update`, `key_stored` | Store a key the client sets. |
| `close_provisioning` | End the provisioning of a device without a key. |

See [`examples/serve.rs`](examples/serve.rs) for all of them.

## Sub-devices

A device that serves others, such as a gateway for radio sensors, lists them with
`sub_device` and sets `Entity::device_id`. Home Assistant shows each as a device
of its own, connected through the serving one. Keys must stay unique across all
of them.

Home Assistant identifies an entity by its sub-device ID, kind and name, not by
its key: renaming an entity or moving it makes a new one. Name entities without
their device, as Home Assistant adds it.

## Key provisioning

`Session::encrypted` is for a device that has a key. `Session::unprovisioned`
follows ESPHome's runtime provisioning:

- It serves no entities and no states: only hello, device info, ping,
  disconnect and an empty entity list.
- Plaintext cannot be refused: Home Assistant reads the name and asks for the
  entity list in plaintext before it provisions a key.
- A key is accepted only over Noise with the well-known all-zeros key. This stops
  passive sniffing, not an active attacker.
- The key is the base64 text of 32 bytes, as ESPHome clients send it. Other forms
  and the all-zeros key are refused.

The application decides *when* provisioning is allowed (for example after a
button press). Once it stored a key, it must end all sessions that were made with
a different one.

## Limits

Frames from the client up to 256 bytes, to the client up to 1024. Entity names and
text values 48 bytes, log lines 240 bytes, wizard `MAX_WIZARD_LEN` bytes.

Selects and events have no fixed number of options, but those of one entity must
fit one frame (about 35 options of 24 bytes), or the session closes. Clients can
only choose options up to 48 bytes. The sub-devices must fit one frame with the
device info (about 30 names of 12 bytes), or the session closes.

## Test

```sh
cargo test -p esphome-api-embedded --target <host-triple>
cargo run -p esphome-api-embedded --example serve --target <host-triple> -- [port] [key-hex]
```

The tests include a client built on `snow`, an independent Noise implementation.
The example server listens on localhost for `aioesphomeapi` or a local Home
Assistant; type `open` or `close` to control its provisioning window.

License: [MIT](../../LICENSE)
